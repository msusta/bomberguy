use bg_proto::codec::*;
use bg_proto::*;
use bg_sim::{Command, Input, PlayerSetup};

fn sample_frame(tick: u32, slots: usize) -> Frame {
    Frame {
        tick,
        inputs: (0..slots).map(|i| Input(i as u8 & 0x3f)).collect(),
        commands: vec![Command::Leave { slot: 3 }],
        checksum: 0xdead_beef_1234_5678,
    }
}

#[test]
fn tcp_roundtrip() {
    let msgs = vec![
        C2S::Hello {
            protocol: PROTOCOL_VERSION,
            build: BUILD_ID.into(),
            players: vec![LocalPlayerInfo {
                name: "a".into(),
                skin: 1,
                color: 2,
                team: None,
            }],
            reconnect: Some(ReconnectToken(9)),
            admin_password: None,
            spectator: false,
        },
        C2S::UpdateSettings(LobbySettings::default()),
        C2S::Chat("hi".into()),
        C2S::Pong {
            server_time_us: u64::MAX - 1,
        },
    ];
    let mut buf = Vec::new();
    for m in &msgs {
        write_frame(&mut buf, m).unwrap();
    }
    let mut r = &buf[..];
    for m in &msgs {
        let got: C2S = read_frame(&mut r).unwrap();
        assert_eq!(&got, m);
    }
    let down = vec![
        S2C::Ping {
            server_time_us: 123_456_789,
        },
        S2C::Pong { client_time_us: 7 },
        S2C::Notice("n".into()),
    ];
    let mut buf = Vec::new();
    for m in &down {
        write_frame(&mut buf, m).unwrap();
    }
    let mut r = &buf[..];
    for m in &down {
        let got: S2C = read_frame(&mut r).unwrap();
        assert_eq!(&got, m);
    }
}

#[test]
fn set_connected_command_roundtrips_in_frames() {
    let f = Frame {
        tick: 9,
        inputs: vec![Input::NONE; 4],
        commands: vec![
            Command::SetConnected {
                slot: 2,
                connected: false,
            },
            Command::SetConnected {
                slot: 2,
                connected: true,
            },
        ],
        checksum: 1,
    };
    let pkt = UdpS2C::Frames {
        server_tick: 9,
        input_ack: 0,
        lead: 0,
        frames: vec![f],
    };
    let b = encode_udp(&pkt).unwrap();
    assert_eq!(decode_udp::<UdpS2C>(&b).unwrap(), pkt);
}

#[test]
fn udp_roundtrip_and_size() {
    let pkt = UdpS2C::Frames {
        server_tick: 1000,
        input_ack: 998,
        lead: 2,
        frames: (0..MAX_FRAMES_PER_PACKET as u32)
            .map(|t| sample_frame(t, 20))
            .collect(),
    };
    let bytes = encode_udp(&pkt).unwrap();
    assert_eq!(decode_udp::<UdpS2C>(&bytes).unwrap(), pkt);
    // 32 frames for 20 players must fit one datagram, without commands.
    let lean = UdpS2C::Frames {
        server_tick: 100_000,
        input_ack: 99_998,
        lead: 2,
        frames: (0..MAX_FRAMES_PER_PACKET as u32)
            .map(|t| Frame {
                commands: vec![],
                ..sample_frame(100_000 + t, 20)
            })
            .collect(),
    };
    let n = encode_udp(&lean).unwrap().len();
    assert!(
        fits_udp(&encode_udp(&lean).unwrap()),
        "32 frames x 20 players = {n} bytes"
    );
}

#[test]
fn garbage_never_panics() {
    let mut seed = 12345u64;
    for len in 0..300 {
        let bytes: Vec<u8> = (0..len)
            .map(|_| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                (seed >> 33) as u8
            })
            .collect();
        let _ = decode_udp::<UdpC2S>(&bytes);
        let _ = decode_udp::<UdpS2C>(&bytes);
        let mut with_magic = UDP_MAGIC.to_vec();
        with_magic.extend_from_slice(&bytes);
        let _ = decode_udp::<UdpC2S>(&with_magic);
        let _ = read_frame::<_, C2S>(&mut &bytes[..]);
        let _ = decompress::<bg_sim::Rules>(&bytes);
    }
    // Oversized length prefix is rejected without allocating.
    let huge = (u32::MAX).to_le_bytes();
    assert!(matches!(
        read_frame::<_, C2S>(&mut &huge[..]),
        Err(CodecError::TooLarge(_))
    ));
}

#[test]
fn replay_roundtrip() {
    let config = bg_sim::MatchConfig {
        rules: bg_sim::Rules::default(),
        mode: bg_sim::Mode::FreeForAll,
        map: bg_sim::MapSpec::Auto,
        seed: 7,
        slot_count: 4,
        players: vec![(
            0,
            PlayerSetup {
                name: "x".into(),
                skin: 0,
                color: 0,
                team: None,
            },
        )],
    };
    let mut buf = Vec::new();
    let mut w = replay::ReplayWriter::new(&mut buf, "srv", 1, &config).unwrap();
    for t in 1..=100 {
        w.push(&sample_frame(t, 4)).unwrap();
    }
    w.finish().unwrap();
    // Truncate mid-frame: reader yields all complete frames then None.
    let cut = buf.len() - 3;
    let mut r = replay::ReplayReader::open(&buf[..cut]).unwrap();
    assert_eq!(r.header.config, config);
    let mut n = 0;
    while let Some(f) = r.next_frame().unwrap() {
        n += 1;
        assert_eq!(f.tick, n);
    }
    assert_eq!(n, 99);
}

#[test]
fn compress_roundtrip() {
    let rules = bg_sim::Rules::default();
    let c = compress(&rules).unwrap();
    assert_eq!(decompress::<bg_sim::Rules>(&c).unwrap(), rules);
}
