//! LAN discovery responder: answers `DiscoveryMsg::Request` (any protocol) with `ServerInfo`.

use crate::Published;
use bg_proto::DiscoveryMsg;
use bg_proto::codec::{decode_udp, encode_udp};
use std::io::ErrorKind;
use std::net::UdpSocket;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Global cap on responses per second (the reply is larger than the request).
const MAX_REPLIES_PER_SEC: u32 = 200;

pub fn spawn(
    socket: UdpSocket,
    published: Arc<Published>,
    stop: Arc<AtomicBool>,
) -> std::io::Result<JoinHandle<()>> {
    socket.set_read_timeout(Some(crate::net::POLL))?;
    std::thread::Builder::new()
        .name("bg-discovery".into())
        .spawn(move || {
            let mut buf = [0u8; 512];
            let mut window = Instant::now();
            let mut replies = 0u32;
            while !stop.load(Ordering::Relaxed) {
                let (n, from) = match socket.recv_from(&mut buf) {
                    Ok(x) => x,
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                        continue;
                    }
                    Err(_) => continue,
                };
                let Ok(DiscoveryMsg::Request { protocol }) = decode_udp::<DiscoveryMsg>(&buf[..n])
                else {
                    continue;
                };
                if window.elapsed() >= Duration::from_secs(1) {
                    window = Instant::now();
                    replies = 0;
                }
                if replies >= MAX_REPLIES_PER_SEC {
                    continue;
                }
                replies += 1;
                let info = published.info();
                log::trace!("discovery request from {from} (protocol {protocol})");
                if let Ok(bytes) = encode_udp(&DiscoveryMsg::Response(info)) {
                    let _ = socket.send_to(&bytes, from);
                }
            }
        })
}
