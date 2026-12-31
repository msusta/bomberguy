//! I/O threads: one TCP connection (connector/reader thread + writer thread) and the
//! UDP receive thread. Everything is handed to the caller thread over channels.

use bg_proto::codec::{self, CodecError};
use bg_proto::netsim::{ImpairedSender, NetConditions};
use bg_proto::{C2S, S2C, UdpC2S, UdpS2C};
use crossbeam_channel::{Receiver, Sender, TrySendError, unbounded};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// After a graceful close, the reader gives up waiting for the server's EOF this long
/// after its next read starts.
const GRACEFUL_LINGER: Duration = Duration::from_millis(500);
/// Received datagrams buffered for the caller (~4 s of Frames packets).
const UDP_QUEUE: usize = 256;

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
    /// Never receives a value; disconnects when both I/O threads have finished (or the
    /// connection failed).
    done: Receiver<()>,
    /// Set by `close_and_flush`: the writer half-closes instead of resetting both halves.
    graceful: Arc<AtomicBool>,
}

impl TcpConn {
    /// Connect in the background, send `hello` first, then relay messages both ways.
    pub fn spawn(addr: SocketAddr, hello: C2S) -> TcpConn {
        let (tx, wrx) = unbounded::<C2S>();
        let (etx, rx) = unbounded::<TcpEvent>();
        let (done_tx, done) = crossbeam_channel::bounded::<()>(0);
        let graceful = Arc::new(AtomicBool::new(false));
        let g = graceful.clone();
        let spawned = std::thread::Builder::new()
            .name("bg-tcp-read".into())
            .spawn(move || tcp_main(addr, hello, wrx, etx, done_tx, g));
        if let Err(e) = spawned {
            log::error!("spawn tcp thread: {e}");
        }
        TcpConn {
            tx,
            rx,
            done,
            graceful,
        }
    }

    /// Stop accepting messages, let the writer flush what is queued (e.g. `Leave`) and
    /// half-close the socket, then wait until the server closes its side, which it does
    /// after processing everything we sent. Waits at most `timeout` in total; returns
    /// true if the server closed in time.
    ///
    /// Half-closing matters: resetting both halves right after `Leave` makes the server's
    /// next write fail, and it may then treat the client as dropped (holding its slots
    /// for the reconnect grace) before it reads the queued `Leave`.
    pub fn close_and_flush(self, timeout: Duration) -> bool {
        let TcpConn {
            tx,
            rx,
            done,
            graceful,
        } = self;
        graceful.store(true, Ordering::SeqCst);
        drop(tx);
        let flushed = matches!(
            done.recv_timeout(timeout),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected)
        );
        drop(rx);
        flushed
    }
}

fn tcp_main(
    addr: SocketAddr,
    hello: C2S,
    wrx: Receiver<C2S>,
    etx: Sender<TcpEvent>,
    done: Sender<()>,
    graceful: Arc<AtomicBool>,
) {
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
    // The reader holds `done` as well, so `close_and_flush` also waits for the server's EOF.
    let reader_done = done.clone();
    match stream.try_clone() {
        Ok(mut w) => {
            let spawned = std::thread::Builder::new()
                .name("bg-tcp-write".into())
                .spawn(move || {
                    let _done = done;
                    let mut failed = false;
                    while let Ok(msg) = wrx.recv() {
                        if let Err(e) = codec::write_frame(&mut w, &msg) {
                            log::debug!("tcp write: {e}");
                            failed = true;
                            break;
                        }
                    }
                    if graceful.load(Ordering::SeqCst) && !failed {
                        // Send FIN after the queued messages; the reader ends when the
                        // server closes its side (or on its next read after the timeout).
                        let _ = w.shutdown(Shutdown::Write);
                        let _ = w.set_read_timeout(Some(GRACEFUL_LINGER));
                    } else {
                        // Dropped (or write failed): close both halves so the reader
                        // thread ends too.
                        let _ = w.shutdown(Shutdown::Both);
                    }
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
    drop(reader_done);
}

/// UDP game channel: impaired sender plus a receive thread filtering on the server address.
pub(crate) struct UdpLink {
    pub server: SocketAddr,
    sender: ImpairedSender,
    pub rx: Receiver<UdpS2C>,
    pub garbage: Arc<AtomicU32>,
    /// Datagrams dropped because the caller did not drain the queue in time.
    pub dropped: Arc<AtomicU32>,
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
        // Bounded: a stalled caller must not buffer datagrams without limit. Every
        // Frames packet repeats all unacknowledged frames, so dropping is harmless.
        let (tx, rx) = crossbeam_channel::bounded(UDP_QUEUE);
        let garbage = Arc::new(AtomicU32::new(0));
        let dropped = Arc::new(AtomicU32::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (g2, d2, s2) = (garbage.clone(), dropped.clone(), stop.clone());
        std::thread::Builder::new()
            .name("bg-udp-recv".into())
            .spawn(move || udp_recv(socket, server, tx, g2, d2, s2))?;
        Ok(UdpLink {
            server,
            sender,
            rx,
            garbage,
            dropped,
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
    dropped: Arc<AtomicU32>,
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
                    Ok(msg) => match tx.try_send(msg) {
                        Ok(()) => {}
                        Err(TrySendError::Full(_)) => {
                            dropped.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(TrySendError::Disconnected(_)) => return,
                    },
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
