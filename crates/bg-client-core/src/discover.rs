//! LAN server discovery over UDP broadcast.

use bg_proto::codec;
use bg_proto::{DiscoveryMsg, PROTOCOL_VERSION, ServerInfo};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

const RESEND: Duration = Duration::from_millis(250);

/// Destinations for a discovery request: limited broadcast, loopback, and the /24
/// broadcast of the primary interface (found without new dependencies by "connecting"
/// a UDP socket to a public address; no packet is sent by that).
fn targets(port: u16) -> Vec<SocketAddr> {
    let mut out: Vec<SocketAddr> = vec![
        (Ipv4Addr::BROADCAST, port).into(),
        (Ipv4Addr::LOCALHOST, port).into(),
    ];
    if let Ok(s) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        && s.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).is_ok()
        && let Ok(SocketAddr::V4(local)) = s.local_addr()
    {
        let o = local.ip().octets();
        if !local.ip().is_loopback() && !local.ip().is_unspecified() {
            let b: SocketAddr = (Ipv4Addr::new(o[0], o[1], o[2], 255), port).into();
            if !out.contains(&b) {
                out.push(b);
            }
        }
    }
    out
}

/// Broadcast a discovery request and collect responses for `timeout`. Results are
/// deduplicated by game address (source IP + advertised game port), newest info wins,
/// in order of first response.
pub(crate) fn discover(timeout: Duration, discovery_port: u16) -> Vec<(SocketAddr, ServerInfo)> {
    let mut found: Vec<(SocketAddr, ServerInfo)> = Vec::new();
    let socket = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) {
        Ok(s) => s,
        Err(e) => {
            log::warn!("discovery bind: {e}");
            return found;
        }
    };
    if let Err(e) = socket.set_broadcast(true) {
        log::warn!("discovery SO_BROADCAST: {e}");
    }
    let request = match codec::encode_udp(&DiscoveryMsg::Request {
        protocol: PROTOCOL_VERSION,
    }) {
        Ok(b) => b,
        Err(e) => {
            log::warn!("discovery encode: {e}");
            return found;
        }
    };
    let dests = targets(discovery_port);
    let start = Instant::now();
    let deadline = start + timeout;
    let mut next_send = start;
    let mut buf = vec![0u8; 4096];
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        if now >= next_send {
            for d in &dests {
                if let Err(e) = socket.send_to(&request, d) {
                    log::debug!("discovery send to {d}: {e}");
                }
            }
            next_send = now + RESEND;
        }
        let wait = deadline.min(next_send).saturating_duration_since(now);
        let _ = socket.set_read_timeout(Some(wait.max(Duration::from_millis(1))));
        let Ok((n, from)) = socket.recv_from(&mut buf) else {
            continue;
        };
        let Ok(DiscoveryMsg::Response(info)) = codec::decode_udp::<DiscoveryMsg>(&buf[..n]) else {
            continue;
        };
        let ip: IpAddr = from.ip();
        let addr = SocketAddr::new(ip, info.game_port);
        match found.iter_mut().find(|(a, _)| *a == addr) {
            Some(slot) => slot.1 = info,
            None => found.push((addr, info)),
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_loopback_responder_and_dedupes() {
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = server.local_addr().unwrap().port();
        let t = std::thread::spawn(move || {
            server
                .set_read_timeout(Some(Duration::from_millis(1500)))
                .unwrap();
            let mut buf = [0u8; 512];
            let mut answered = 0;
            while let Ok((n, from)) = server.recv_from(&mut buf) {
                // Garbage is ignored by the client.
                server.send_to(b"junk", from).unwrap();
                if let Ok(DiscoveryMsg::Request { protocol }) =
                    codec::decode_udp::<DiscoveryMsg>(&buf[..n])
                {
                    let info = ServerInfo {
                        protocol,
                        build: "b".into(),
                        name: "LAN".into(),
                        players: 1,
                        max_players: 20,
                        in_match: false,
                        game_port: 47801,
                        http_port: 47802,
                    };
                    let r = codec::encode_udp(&DiscoveryMsg::Response(info)).unwrap();
                    server.send_to(&r, from).unwrap();
                    server.send_to(&r, from).unwrap();
                    answered += 1;
                }
                if answered >= 2 {
                    break;
                }
            }
        });
        let found = discover(Duration::from_millis(700), port);
        t.join().unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, "127.0.0.1:47801".parse().unwrap());
        assert_eq!(found[0].1.name, "LAN");
    }
}
