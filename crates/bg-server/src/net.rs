//! Socket threads: TCP acceptor, per-connection reader/writer, UDP receiver.
//! They only decode and forward; all decisions happen on the game thread.

use bg_proto::codec::decode_udp;
use bg_proto::{C2S, UdpC2S};
use crossbeam_channel::{Receiver, Sender, TrySendError};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

pub type ConnId = u64;

/// Largest C2S frame accepted. Real messages are a few KiB at most; the protocol-wide
/// 16 MiB limit is meant for server-to-client state syncs.
pub const MAX_C2S_FRAME: usize = 64 * 1024;
/// Open TCP connections beyond this are closed immediately.
pub const MAX_CONNECTIONS: usize = 128;
/// Queued outgoing TCP frames per connection before we give up on a slow client.
pub const OUT_QUEUE: usize = 1024;
/// Time a new connection has to send its `Hello`.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// How often blocking loops check the stop flag.
pub const POLL: Duration = Duration::from_millis(20);

pub type OutFrame = Arc<[u8]>;

pub enum CtrlMsg {
    Connected {
        conn: ConnId,
        out: Sender<OutFrame>,
        stream: TcpStream,
        peer: SocketAddr,
        local: SocketAddr,
    },
    Message {
        conn: ConnId,
        msg: C2S,
    },
    Closed {
        conn: ConnId,
    },
}

pub struct UdpMsg {
    pub from: SocketAddr,
    pub msg: UdpC2S,
}

/// Encode a message as one TCP frame, ready for any number of writers.
pub fn encode_frame<T: serde::Serialize>(msg: &T) -> Option<OutFrame> {
    let mut buf = Vec::new();
    match bg_proto::codec::write_frame(&mut buf, msg) {
        Ok(()) => Some(buf.into()),
        Err(e) => {
            log::error!("failed to encode TCP frame: {e}");
            None
        }
    }
}

pub fn spawn_acceptor(
    listener: TcpListener,
    ctrl: Sender<CtrlMsg>,
    stop: Arc<AtomicBool>,
) -> std::io::Result<JoinHandle<()>> {
    listener.set_nonblocking(true)?;
    std::thread::Builder::new()
        .name("bg-tcp-accept".into())
        .spawn(move || {
            let live = Arc::new(AtomicUsize::new(0));
            let mut next_conn: ConnId = 1;
            while !stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, peer)) => {
                        if live.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
                            log::warn!("too many connections, dropping {peer}");
                            continue;
                        }
                        let conn = next_conn;
                        next_conn += 1;
                        if let Err(e) = setup_conn(conn, stream, peer, &ctrl, &live) {
                            log::warn!("connection from {peer} failed: {e}");
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => std::thread::sleep(POLL / 4),
                    Err(e) => {
                        log::warn!("accept error: {e}");
                        std::thread::sleep(POLL);
                    }
                }
            }
        })
}

fn setup_conn(
    conn: ConnId,
    stream: TcpStream,
    peer: SocketAddr,
    ctrl: &Sender<CtrlMsg>,
    live: &Arc<AtomicUsize>,
) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let local = stream.local_addr()?;
    let reader = stream.try_clone()?;
    let writer = stream.try_clone()?;
    let (out_tx, out_rx) = crossbeam_channel::bounded::<OutFrame>(OUT_QUEUE);
    log::debug!("conn {conn}: accepted {peer}");
    let _ = ctrl.send(CtrlMsg::Connected {
        conn,
        out: out_tx,
        stream,
        peer,
        local,
    });
    live.fetch_add(1, Ordering::Relaxed);
    let ctrl2 = ctrl.clone();
    let live2 = live.clone();
    std::thread::Builder::new()
        .name(format!("bg-tcp-read-{conn}"))
        .spawn(move || {
            reader_loop(conn, reader, &ctrl2);
            live2.fetch_sub(1, Ordering::Relaxed);
        })?;
    std::thread::Builder::new()
        .name(format!("bg-tcp-write-{conn}"))
        .spawn(move || writer_loop(writer, out_rx))?;
    Ok(())
}

/// Read one length-prefixed frame with our own (small) size cap.
fn read_c2s(stream: &mut TcpStream) -> Result<C2S, String> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len).map_err(|e| e.to_string())?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_C2S_FRAME {
        return Err(format!("frame too large ({len} bytes)"));
    }
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf).map_err(|e| e.to_string())?;
    postcard::from_bytes(&buf).map_err(|e| format!("decode: {e}"))
}

fn reader_loop(conn: ConnId, mut stream: TcpStream, ctrl: &Sender<CtrlMsg>) {
    let _ = stream.set_read_timeout(Some(HELLO_TIMEOUT));
    let mut first = true;
    loop {
        match read_c2s(&mut stream) {
            Ok(msg) => {
                if first {
                    first = false;
                    let _ = stream.set_read_timeout(None);
                }
                if ctrl.send(CtrlMsg::Message { conn, msg }).is_err() {
                    break;
                }
            }
            Err(e) => {
                log::debug!("conn {conn}: closed ({e})");
                break;
            }
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
    let _ = ctrl.send(CtrlMsg::Closed { conn });
}

fn writer_loop(mut stream: TcpStream, rx: Receiver<OutFrame>) {
    // Ends when the game thread drops the sender (after queuing e.g. a Reject).
    while let Ok(frame) = rx.recv() {
        if stream.write_all(&frame).is_err() {
            break;
        }
    }
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Both);
}

/// Send a frame without blocking. Returns false if the connection should be dropped.
pub fn try_queue(out: &Sender<OutFrame>, frame: &OutFrame) -> bool {
    match out.try_send(frame.clone()) {
        Ok(()) => true,
        Err(TrySendError::Full(_)) => false,
        Err(TrySendError::Disconnected(_)) => false,
    }
}

pub fn spawn_udp_receiver(
    socket: Arc<UdpSocket>,
    tx: Sender<UdpMsg>,
    stop: Arc<AtomicBool>,
) -> std::io::Result<JoinHandle<()>> {
    socket.set_read_timeout(Some(POLL))?;
    std::thread::Builder::new()
        .name("bg-udp-recv".into())
        .spawn(move || {
            let mut buf = [0u8; 2048];
            let mut dropped: u64 = 0;
            while !stop.load(Ordering::Relaxed) {
                let (n, from) = match socket.recv_from(&mut buf) {
                    Ok(x) => x,
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                        continue;
                    }
                    // e.g. ICMP port unreachable reported as ConnectionReset on Windows.
                    Err(_) => continue,
                };
                if n > bg_proto::MAX_UDP_PAYLOAD {
                    continue;
                }
                let Ok(msg) = decode_udp::<UdpC2S>(&buf[..n]) else {
                    continue;
                };
                match tx.try_send(UdpMsg { from, msg }) {
                    Ok(()) => {}
                    Err(TrySendError::Full(_)) => {
                        dropped += 1;
                        if dropped.is_power_of_two() {
                            log::warn!("UDP queue full, dropped {dropped} packets so far");
                        }
                    }
                    Err(TrySendError::Disconnected(_)) => break,
                }
            }
        })
}
