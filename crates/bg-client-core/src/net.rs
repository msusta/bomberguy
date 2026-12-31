//! I/O threads: one TCP connection (connector/reader thread + writer thread) and the
//! UDP receive thread. Everything is handed to the caller thread over channels.

use bg_proto::codec::{self, CodecError};
use bg_proto::netsim::{ImpairedSender, NetConditions};
use bg_proto::{C2S, S2C, UdpC2S, UdpS2C};
use crossbeam_channel::{Receiver, Sender, unbounded};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug)]
pub(crate) enum TcpEvent {
    Connected,
    Msg(Box<S2C>),
    /// Frame decoded badly but stream framing is intact.
    Garbage,
    Closed(String),
}

/// One TCP connection attempt. Dropping it closes the connection (after queued writes).
pub(crate) struct TcpConn {
    pub tx: Sender<C2S>,
    pub rx: Receiver<TcpEvent>,
}

impl TcpConn {
    /// Connect in the background, send `hello` first, then relay messages both ways.
    pub fn spawn(addr: SocketAddr, hello: C2S) -> TcpConn {
        let (tx, wrx) = unbounded::<C2S>();
        let (etx, rx) = unbounded::<TcpEvent>();
        let spawned = std::thread::Builder::new()
            .name("bg-tcp-read".into())
            .spawn(move || tcp_main(addr, hello, wrx, etx));
        if let Err(e) = spawned {
            log::error!("spawn tcp thread: {e}");
        }
        TcpConn { tx, rx }
    }
}

fn tcp_main(addr: SocketAddr, hello: C2S, wrx: Receiver<C2S>, etx: Sender<TcpEvent>) {
    let mut stream = match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
        Ok(s) => s,
        Err(e) => {
            let _ = etx.send(TcpEvent::Closed(format!("connect to {addr}: {e}")));
            return;
        }
    };
    let _ = stream.set_nodelay(true);
    if let Err(e) = codec::write_frame(&mut stream, &hello) {
        let _ = etx.send(TcpEvent::Closed(format!("send hello: {e}")));
        return;
    }
    let _ = etx.send(TcpEvent::Connected);
    match stream.try_clone() {
        Ok(mut w) => {
            let spawned = std::thread::Builder::new()
                .name("bg-tcp-write".into())
                .spawn(move || {
                    while let Ok(msg) = wrx.recv() {
                        if let Err(e) = codec::write_frame(&mut w, &msg) {
                            log::debug!("tcp write: {e}");
                            break;
                        }
                    }
                    // Caller dropped the connection (or write failed): close both halves
                    // so the reader thread ends too.
                    let _ = w.shutdown(Shutdown::Both);
                });
            if let Err(e) = spawned {
                let _ = etx.send(TcpEvent::Closed(format!("spawn writer: {e}")));
                return;
            }
        }
        Err(e) => {
            let _ = etx.send(TcpEvent::Closed(format!("clone stream: {e}")));
            return;
        }
    }
    loop {
        match codec::read_frame::<_, S2C>(&mut stream) {
            Ok(msg) => {
                if etx.send(TcpEvent::Msg(Box::new(msg))).is_err() {
                    break;
                }
            }
            Err(CodecError::Decode(e)) => {
                log::warn!("bad tcp message from server: {e}");
                let _ = etx.send(TcpEvent::Garbage);
            }
            Err(e) => {
                let _ = etx.send(TcpEvent::Closed(e.to_string()));
                break;
            }
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
}

/// UDP game channel: impaired sender plus a receive thread filtering on the server address.
pub(crate) struct UdpLink {
    pub server: SocketAddr,
    sender: ImpairedSender,
    pub rx: Receiver<UdpS2C>,
    pub garbage: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
}

impl UdpLink {
    pub fn open(server: SocketAddr, netsim: NetConditions) -> std::io::Result<UdpLink> {
        let bind: SocketAddr = if server.is_ipv4() {
            (Ipv4Addr::UNSPECIFIED, 0).into()
        } else {
            (Ipv6Addr::UNSPECIFIED, 0).into()
        };
        let socket = Arc::new(UdpSocket::bind(bind)?);
        socket.set_read_timeout(Some(Duration::from_millis(100)))?;
        let sender = ImpairedSender::new(socket.clone(), netsim);
        let (tx, rx) = unbounded();
        let garbage = Arc::new(AtomicU32::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (g2, s2) = (garbage.clone(), stop.clone());
        std::thread::Builder::new()
            .name("bg-udp-recv".into())
            .spawn(move || udp_recv(socket, server, tx, g2, s2))?;
        Ok(UdpLink {
            server,
            sender,
            rx,
            garbage,
            stop,
        })
    }

    pub fn send(&self, msg: &UdpC2S) {
        match codec::encode_udp(msg) {
            Ok(bytes) => {
                if let Err(e) = self.sender.send_to(&bytes, self.server) {
                    log::debug!("udp send: {e}");
                }
            }
            Err(e) => log::warn!("udp encode: {e}"),
        }
    }
}

impl Drop for UdpLink {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn same_host(a: SocketAddr, b: SocketAddr) -> bool {
    a.port() == b.port() && (a.ip() == b.ip() || b.ip().is_unspecified())
}

fn udp_recv(
    socket: Arc<UdpSocket>,
    server: SocketAddr,
    tx: Sender<UdpS2C>,
    garbage: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
) {
    let mut buf = vec![0u8; 65536];
    while !stop.load(Ordering::Relaxed) {
        match socket.recv_from(&mut buf) {
            Ok((n, from)) => {
                if !same_host(from, server) {
                    garbage.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                match codec::decode_udp::<UdpS2C>(&buf[..n]) {
                    Ok(msg) => {
                        if tx.send(msg).is_err() {
                            return;
                        }
                    }
                    Err(_) => {
                        garbage.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => {
                // e.g. ICMP port unreachable surfaced as ConnectionRefused: keep going.
                log::trace!("udp recv: {e}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}
