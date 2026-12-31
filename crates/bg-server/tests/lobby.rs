//! Handshake, lobby, host, chat and robustness tests. None of these need a working sim.

mod common;

use bg_proto::codec::{decode_udp, encode_udp, write_frame};
use bg_proto::netsim::NetConditions;
use bg_proto::{C2S, DiscoveryMsg, RejectReason, S2C, UdpC2S};
use common::*;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream, UdpSocket};
use std::time::Duration;

#[test]
fn version_mismatch_rejected_with_download_url() {
    let dist = std::env::temp_dir().join(format!("bgdist{}", std::process::id()));
    std::fs::create_dir_all(&dist).unwrap();
    let server = start(bg_server::ServerConfig {
        http_port: Some(0),
        dist_dir: Some(dist.clone()),
        ..test_config()
    });
    let http_port = server.http_addr.unwrap().port();
    for (protocol, build) in [
        (999, bg_proto::BUILD_ID.to_string()),
        (bg_proto::PROTOCOL_VERSION, "other".into()),
    ] {
        let hello = C2S::Hello {
            protocol,
            build,
            players: vec![player("a")],
            reconnect: None,
            admin_password: None,
            spectator: false,
        };
        let err = TestClient::try_connect_with(server.game_addr, hello, NetConditions::default())
            .err()
            .expect("rejected");
        match err {
            Some(S2C::Reject {
                reason,
                server_protocol,
                server_build,
                download_url,
                ..
            }) => {
                assert_eq!(reason, RejectReason::VersionMismatch);
                assert_eq!(server_protocol, bg_proto::PROTOCOL_VERSION);
                assert_eq!(server_build, bg_proto::BUILD_ID);
                assert_eq!(download_url, Some(format!("http://127.0.0.1:{http_port}/")));
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    // Without dist_dir there is no download URL.
    let server2 = start(test_config());
    let hello = C2S::Hello {
        protocol: 0,
        build: String::new(),
        players: vec![player("a")],
        reconnect: None,
        admin_password: None,
        spectator: false,
    };
    let err =
        TestClient::try_connect_with(server2.game_addr, hello, NetConditions::default()).err();
    assert!(matches!(
        err,
        Some(Some(S2C::Reject {
            download_url: None,
            ..
        }))
    ));
    std::fs::remove_dir_all(dist).ok();
}

#[test]
fn handshake_lobby_broadcast_and_names() {
    let server = start(test_config());
    let mut a = TestClient::connect(server.game_addr, "  Bob\u{7}  ");
    assert!(a.is_host);
    let l = lobby(&mut a, |l| l.clients.len() == 1).unwrap();
    assert_eq!(l.clients[0].players[0].info.name, "Bob");
    assert_eq!(l.server_name, "test");

    let mut b = TestClient::connect(server.game_addr, "bob");
    assert!(!b.is_host);
    assert_ne!(a.client_id, b.client_id);
    assert_ne!(a.udp_token, b.udp_token);
    let l = lobby(&mut a, |l| l.clients.len() == 2).unwrap();
    assert_eq!(l.clients[1].players[0].info.name, "bob (2)");
    assert!(l.clients[0].is_host && !l.clients[1].is_host);

    // Ready flag change is broadcast.
    b.send(&C2S::SetReady(true));
    lobby(&mut a, |l| {
        l.clients.iter().any(|c| c.id == b.client_id && c.ready)
    })
    .unwrap();

    // Long names are cut, empty names replaced.
    let c = TestClient::connect_with(
        server.game_addr,
        hello(vec![player(&"x".repeat(100)), player("   ")]),
        NetConditions::default(),
    );
    let l = lobby(&mut a, |l| l.clients.len() == 3).unwrap();
    let names: Vec<&str> = l.clients[2]
        .players
        .iter()
        .map(|p| p.info.name.as_str())
        .collect();
    assert_eq!(names[0].chars().count(), bg_proto::MAX_NAME_LEN);
    assert_eq!(names[1], "Player");
    drop(c);
    lobby(&mut a, |l| l.clients.len() == 2).unwrap();

    // Too many local players.
    let r = TestClient::try_connect_with(
        server.game_addr,
        hello((0..5).map(|i| player(&format!("p{i}"))).collect()),
        NetConditions::default(),
    );
    assert!(matches!(
        r.err(),
        Some(Some(S2C::Reject {
            reason: RejectReason::BadRequest,
            ..
        }))
    ));
}

#[test]
fn server_full() {
    let rules = bg_sim::Rules {
        max_players: 2,
        ..Default::default()
    };
    let server = start(bg_server::ServerConfig {
        rules,
        ..test_config()
    });
    let _a = TestClient::connect(server.game_addr, "a");
    let _b = TestClient::connect(server.game_addr, "b");
    let r = TestClient::try_connect_with(
        server.game_addr,
        hello(vec![player("c")]),
        NetConditions::default(),
    );
    assert!(matches!(
        r.err(),
        Some(Some(S2C::Reject {
            reason: RejectReason::ServerFull,
            ..
        }))
    ));
    // Spectators still fit.
    let mut h = hello(vec![]);
    if let C2S::Hello { spectator, .. } = &mut h {
        *spectator = true;
    }
    TestClient::connect_with(server.game_addr, h, NetConditions::default());
}

#[test]
fn host_rules() {
    let server = start(bg_server::ServerConfig {
        admin_password: Some("secret".into()),
        ..test_config()
    });
    let mut a = TestClient::connect(server.game_addr, "a");
    let mut b = TestClient::connect(server.game_addr, "b");
    assert!(a.is_host && !b.is_host);

    // Non-host actions are refused with a notice.
    b.send(&C2S::StartMatch);
    assert!(
        b.wait_for(
            T,
            |m| matches!(m, S2C::Notice(n) if n.contains("only the host"))
        )
        .is_some()
    );
    b.send(&C2S::AddBot {
        difficulty: bg_proto::BotDifficulty::Easy,
    });
    b.send(&C2S::KickClient { id: a.client_id });
    assert!(
        b.wait_for(
            T,
            |m| matches!(m, S2C::Notice(n) if n.contains("only the host can kick"))
        )
        .is_some()
    );

    // Host can add/remove bots.
    a.send(&C2S::AddBot {
        difficulty: bg_proto::BotDifficulty::Hard,
    });
    lobby(&mut a, |l| l.bots.len() == 1).unwrap();
    a.send(&C2S::RemoveBot { index: 7 });
    assert!(
        a.wait_for(
            T,
            |m| matches!(m, S2C::Notice(n) if n.contains("no such bot"))
        )
        .is_some()
    );
    a.send(&C2S::RemoveBot { index: 0 });
    lobby(&mut a, |l| l.bots.is_empty()).unwrap();

    // Invalid settings rejected.
    let mut s = bg_proto::LobbySettings::default();
    s.rules.max_players = 0;
    a.send(&C2S::UpdateSettings(s));
    assert!(
        a.wait_for(
            T,
            |m| matches!(m, S2C::Notice(n) if n.contains("settings rejected"))
        )
        .is_some()
    );
    let s = bg_proto::LobbySettings {
        map: bg_proto::MapChoice::Named("nope".into()),
        ..Default::default()
    };
    a.send(&C2S::UpdateSettings(s));
    assert!(
        a.wait_for(
            T,
            |m| matches!(m, S2C::Notice(n) if n.contains("unknown map"))
        )
        .is_some()
    );

    // Wrong admin password.
    let mut h = hello(vec![player("c")]);
    if let C2S::Hello { admin_password, .. } = &mut h {
        *admin_password = Some("wrong".into());
    }
    let r = TestClient::try_connect_with(server.game_addr, h.clone(), NetConditions::default());
    assert!(matches!(
        r.err(),
        Some(Some(S2C::Reject {
            reason: RejectReason::WrongPassword,
            ..
        }))
    ));

    // Correct password takes host.
    if let C2S::Hello { admin_password, .. } = &mut h {
        *admin_password = Some("secret".into());
    }
    let mut c = TestClient::connect_with(server.game_addr, h, NetConditions::default());
    assert!(c.is_host);
    lobby(&mut a, |l| {
        l.clients.iter().any(|x| x.id == c.client_id && x.is_host)
    })
    .unwrap();

    // Host kicks b.
    c.send(&C2S::KickClient { id: b.client_id });
    assert!(
        b.wait_for(T, |m| matches!(
            m,
            S2C::Reject {
                reason: RejectReason::Kicked,
                ..
            }
        ))
        .is_some()
    );
    assert!(b.wait_closed(T));
    lobby(&mut a, |l| l.clients.len() == 2).unwrap();

    // Host leaves: host passes to the remaining client.
    c.send(&C2S::Leave);
    assert!(c.wait_closed(T));
    lobby(&mut a, |l| l.clients.len() == 1 && l.clients[0].is_host).unwrap();
}

#[test]
fn host_passes_on_disconnect() {
    let server = start(test_config());
    let a = TestClient::connect(server.game_addr, "a");
    let mut b = TestClient::connect(server.game_addr, "b");
    drop(a);
    lobby(&mut b, |l| l.clients.len() == 1 && l.clients[0].is_host).unwrap();
}

#[test]
fn chat_limits() {
    let server = start(test_config());
    let mut a = TestClient::connect(server.game_addr, "alice");
    let mut b = TestClient::connect(server.game_addr, "bob");
    a.send(&C2S::Chat(format!("hi\u{1b}[31m{}", "y".repeat(500))));
    let Some(S2C::Chat { from, text }) = b.wait_for(T, |m| matches!(m, S2C::Chat { .. })) else {
        panic!("no chat")
    };
    assert_eq!(from, "alice");
    assert!(text.starts_with("hi[31m"));
    assert_eq!(text.chars().count(), bg_proto::MAX_CHAT_LEN);

    // Empty messages are dropped; bursts beyond the limit are refused.
    a.send(&C2S::Chat("   ".into()));
    for i in 0..10 {
        a.send(&C2S::Chat(format!("m{i}")));
    }
    assert!(
        a.wait_for(T, |m| matches!(m, S2C::Notice(n) if n.contains("too fast")))
            .is_some()
    );
    std::thread::sleep(Duration::from_millis(300));
    let mut got = Vec::new();
    while let Some(m) = b.recv(Duration::from_millis(100)) {
        if let S2C::Chat { text, .. } = m {
            got.push(text);
        }
    }
    // Burst of 5 total; one was used by the first message.
    assert_eq!(got, vec!["m0", "m1", "m2", "m3"]);
}

#[test]
fn ping_pong_and_bind() {
    let server = start(test_config());
    let mut a = TestClient::connect(server.game_addr, "a");
    a.send(&C2S::Ping {
        client_time_us: 1234,
    });
    assert!(
        a.wait_for(T, |m| matches!(
            m,
            S2C::Pong {
                client_time_us: 1234
            }
        ))
        .is_some()
    );
    a.bind_udp();
}

#[test]
fn garbage_does_not_crash() {
    let server = start(test_config());
    let mut a = TestClient::connect(server.game_addr, "a");

    // UDP: random junk, wrong magic, bad token, wrong input shapes.
    let u = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mut seed = 0x1234_5678_u64;
    for i in 0..500 {
        let len = (i * 7) % 1500;
        let mut b: Vec<u8> = (0..len)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect();
        if i % 2 == 0 && b.len() >= 2 {
            b[0] = b'B';
            b[1] = b'G';
        }
        u.send_to(&b, server.game_addr).unwrap();
    }
    let bad = [
        UdpC2S::Bind { token: 42 },
        UdpC2S::Input {
            token: a.udp_token,
            frame_ack: u32::MAX,
            first_tick: u32::MAX,
            inputs: vec![vec![bg_sim::Input(255)]; 16],
        },
        UdpC2S::Input {
            token: a.udp_token,
            frame_ack: 0,
            first_tick: 0,
            inputs: vec![vec![bg_sim::Input(1); 4]; 3],
        },
        UdpC2S::Input {
            token: a.udp_token,
            frame_ack: 0,
            first_tick: 0,
            inputs: vec![vec![bg_sim::Input(1)]; 100],
        },
    ];
    for m in &bad {
        u.send_to(&encode_udp(m).unwrap(), server.game_addr)
            .unwrap();
    }

    // TCP: oversized length prefix, junk payload, junk before Hello, half frames.
    for payload in [
        vec![0xff, 0xff, 0xff, 0x7f],
        vec![10, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        vec![3, 0, 0],
        b"GET / HTTP/1.1\r\n\r\n".to_vec(),
    ] {
        let mut s = TcpStream::connect(server.game_addr).unwrap();
        let _ = s.write_all(&payload);
        drop(s);
    }
    // A valid non-Hello first message gets BadRequest.
    let (mut s, rx) = raw_connect(server.game_addr);
    write_frame(&mut s, &C2S::StartMatch).unwrap();
    assert!(matches!(
        rx.recv_timeout(T),
        Ok(S2C::Reject {
            reason: RejectReason::BadRequest,
            ..
        })
    ));
    // Hello sent twice by an existing client is ignored.
    a.send(&hello(vec![player("again")]));
    assert!(
        a.wait_for(T, |m| matches!(m, S2C::Notice(n) if n.contains("already")))
            .is_some()
    );

    // Server is still fine.
    std::thread::sleep(Duration::from_millis(100));
    assert!(server.is_running());
    let mut b = TestClient::connect(server.game_addr, "b");
    lobby(&mut b, |l| l.clients.len() == 2).unwrap();
    a.send(&C2S::Ping { client_time_us: 7 });
    assert!(
        a.wait_for(T, |m| matches!(m, S2C::Pong { client_time_us: 7 }))
            .is_some()
    );
}

#[test]
fn discovery_answers_any_version() {
    let server = start(bg_server::ServerConfig {
        discovery_port: Some(0),
        ..test_config()
    });
    let port = server.discovery_addr.unwrap().port();
    let u = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    u.set_read_timeout(Some(T)).unwrap();
    for protocol in [bg_proto::PROTOCOL_VERSION, 77] {
        u.send_to(
            &encode_udp(&DiscoveryMsg::Request { protocol }).unwrap(),
            (Ipv4Addr::LOCALHOST, port),
        )
        .unwrap();
        let mut buf = [0u8; 1500];
        let (n, _) = u.recv_from(&mut buf).unwrap();
        let DiscoveryMsg::Response(info) = decode_udp(&buf[..n]).unwrap() else {
            panic!()
        };
        assert_eq!(info.name, "test");
        assert_eq!(info.protocol, bg_proto::PROTOCOL_VERSION);
        assert_eq!(info.game_port, server.game_addr.port());
        assert!(!info.in_match);
    }
    // Garbage is ignored.
    u.send_to(b"BG\xff\xff", (Ipv4Addr::LOCALHOST, port))
        .unwrap();
}

fn http_get(addr: std::net::SocketAddr, path: &str) -> (u16, Vec<u8>) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(T)).unwrap();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).unwrap();
    let text = String::from_utf8_lossy(&buf);
    let status: u16 = text.split_whitespace().nth(1).unwrap().parse().unwrap();
    let body_at = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    (status, buf[body_at..].to_vec())
}

#[test]
fn http_routes_and_path_traversal() {
    let root = std::env::temp_dir().join(format!("bghttp{}", std::process::id()));
    let dist = root.join("dist");
    std::fs::create_dir_all(dist.join("sub")).unwrap();
    std::fs::write(dist.join("bomberguy-linux.tar.gz"), b"CLIENT").unwrap();
    std::fs::write(dist.join("my game.zip"), b"ZIP").unwrap();
    std::fs::write(dist.join("sub/inner.txt"), b"INNER").unwrap();
    std::fs::write(root.join("secret.txt"), b"SECRET").unwrap();
    let server = start(bg_server::ServerConfig {
        http_port: Some(0),
        dist_dir: Some(dist.clone()),
        name: "<b>LAN</b>".into(),
        ..test_config()
    });
    let h = server.http_addr.unwrap();

    let (st, body) = http_get(h, "/");
    assert_eq!(st, 200);
    let page = String::from_utf8(body).unwrap();
    assert!(page.contains("&lt;b&gt;LAN&lt;/b&gt;"));
    assert!(page.contains("/download/bomberguy-linux.tar.gz"));
    assert!(page.contains("/download/my%20game.zip"));

    assert_eq!(
        http_get(h, "/download/bomberguy-linux.tar.gz"),
        (200, b"CLIENT".to_vec())
    );
    assert_eq!(
        http_get(h, "/download/my%20game.zip"),
        (200, b"ZIP".to_vec())
    );
    for evil in [
        "/download/../secret.txt",
        "/download/..%2fsecret.txt",
        "/download/%2e%2e%2fsecret.txt",
        "/download/%2E%2E/secret.txt",
        "/download/..%5csecret.txt",
        "/download/sub/inner.txt",
        "/download/sub%2finner.txt",
        "/download/sub",
        "/download/%2fetc%2fpasswd",
        "/download//etc/passwd",
        "/download/",
        "/download/%zz",
        "/../secret.txt",
    ] {
        let (st, body) = http_get(h, evil);
        assert!(st == 404 || st == 400, "{evil}: {st}");
        let body = String::from_utf8_lossy(&body);
        assert!(
            !body.contains("SECRET") && !body.contains("INNER"),
            "{evil}"
        );
    }

    let (st, body) = http_get(h, "/api/info");
    assert_eq!(st, 200);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["name"], "<b>LAN</b>");
    assert_eq!(v["game_port"], server.game_addr.port());
    let (st, body) = http_get(h, "/api/scoreboard");
    assert_eq!(st, 200);
    assert_eq!(
        serde_json::from_slice::<Vec<bg_proto::ScoreEntry>>(&body).unwrap(),
        vec![]
    );
    assert_eq!(http_get(h, "/nope").0, 404);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn many_servers_start_and_stop() {
    for _ in 0..10 {
        let mut s = start(bg_server::ServerConfig {
            http_port: Some(0),
            discovery_port: Some(0),
            ..test_config()
        });
        let addr = s.game_addr;
        let _c = TestClient::connect(addr, "x");
        assert!(s.is_running());
        s.shutdown();
        assert!(!s.is_running());
        s.shutdown();
        assert!(TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_err());
    }
}

#[test]
fn start_needs_two_players() {
    let server = start(test_config());
    let mut a = TestClient::connect(server.game_addr, "a");
    a.send(&C2S::StartMatch);
    assert!(
        a.wait_for(
            T,
            |m| matches!(m, S2C::Notice(n) if n.contains("at least 2"))
        )
        .is_some()
    );
}

/// The server pings every client over TCP; the echoed round trip becomes `ping_ms` in
/// the lobby (no match running, so no UDP measurement exists).
#[test]
fn lobby_ping_measured_with_server_pings() {
    let server = start(test_config());
    let mut a = TestClient::connect(server.game_addr, "alice");
    let mut b = TestClient::connect(server.game_addr, "bob");
    let id = a.client_id;
    let mut pongs = 0;
    let end = std::time::Instant::now() + Duration::from_secs(5);
    let mut seen_ping = None;
    while std::time::Instant::now() < end && seen_ping.is_none() {
        if let Some(S2C::Ping { server_time_us }) = a.wait_for(Duration::from_millis(1500), |m| {
            matches!(m, S2C::Ping { .. })
        }) {
            std::thread::sleep(Duration::from_millis(40));
            a.send(&C2S::Pong { server_time_us });
            pongs += 1;
        }
        // Lobby updates for ping changes are rate-limited to one per second.
        while let Some(m) = b.recv(Duration::from_millis(10)) {
            if let S2C::Lobby(l) = m
                && let Some(c) = l.clients.iter().find(|c| c.id == id)
                && c.ping_ms >= 40
            {
                seen_ping = Some(c.ping_ms);
            }
        }
    }
    let ms = seen_ping.unwrap_or_else(|| panic!("no lobby ping after {pongs} pongs"));
    assert!(ms < 1000, "ping {ms}");
    // Garbage echoes (from the future) are ignored, not panicking or poisoning the value.
    a.send(&C2S::Pong {
        server_time_us: u64::MAX,
    });
    a.send(&C2S::SetReady(true));
    let l = lobby(&mut b, |l| l.clients.iter().any(|c| c.id == id && c.ready)).unwrap();
    let c = l.clients.iter().find(|c| c.id == id).unwrap();
    assert!(c.ping_ms >= 40 && c.ping_ms < 1000, "{}", c.ping_ms);
}

#[test]
fn lan_addrs_follow_bind_address() {
    let lo = start(test_config());
    assert!(
        lo.lan_addrs().is_empty(),
        "loopback-bound server is not reachable"
    );
    let any = start(bg_server::ServerConfig {
        bind: Ipv4Addr::UNSPECIFIED.into(),
        ..test_config()
    });
    let addrs = any.lan_addrs();
    let expect: Vec<_> = bg_proto::lan::lan_ipv4()
        .into_iter()
        .map(|a| std::net::SocketAddr::new(a.ip.into(), any.game_addr.port()))
        .collect();
    assert_eq!(addrs, expect);
    assert!(addrs.iter().all(|a| !a.ip().is_loopback()));
}
