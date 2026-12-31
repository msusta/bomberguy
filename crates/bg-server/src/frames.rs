//! Frame history and `UdpS2C::Frames` packet assembly.
//!
//! Frames are postcard-encoded once when recorded. A packet is assembled by
//! concatenating those encodings behind a hand-built header, which is byte-identical to
//! `encode_udp(&UdpS2C::Frames { .. })` (checked by a test) and lets us respect
//! `MAX_UDP_PAYLOAD` exactly without re-encoding.

use bg_proto::{Frame, MAX_FRAMES_PER_PACKET, MAX_UDP_PAYLOAD, UDP_MAGIC};
use std::collections::VecDeque;
use std::time::Instant;

/// 10 s of history at 60 Hz.
pub const HISTORY: usize = 600;

pub struct StoredFrame {
    pub frame: Frame,
    pub bytes: Vec<u8>,
    /// When this frame was first sent (for RTT estimates).
    pub sent_at: Instant,
}

#[derive(Default)]
pub struct FrameHistory {
    frames: VecDeque<StoredFrame>,
}

impl FrameHistory {
    pub fn push(&mut self, frame: Frame) {
        let bytes = postcard::to_stdvec(&frame).unwrap_or_default();
        self.frames.push_back(StoredFrame {
            frame,
            bytes,
            sent_at: Instant::now(),
        });
        while self.frames.len() > HISTORY {
            self.frames.pop_front();
        }
    }

    pub fn newest_tick(&self) -> Option<u32> {
        self.frames.back().map(|f| f.frame.tick)
    }

    pub fn get(&self, tick: u32) -> Option<&StoredFrame> {
        let first = self.frames.front()?.frame.tick;
        let i = tick.checked_sub(first)? as usize;
        self.frames.get(i).filter(|f| f.frame.tick == tick)
    }

    /// Build the packet for a client that has acknowledged `frame_ack`.
    ///
    /// Normally sends `frame_ack+1 ..` oldest first, as many as fit. If the client is
    /// more than `MAX_FRAMES_PER_PACKET` behind, it cannot catch up from UDP alone, so
    /// we send the newest frames that fit (it will request a state sync).
    pub fn packet(&self, server_tick: u32, frame_ack: u32, input_ack: u32, lead: i16) -> Vec<u8> {
        let header = header(server_tick, input_ack, lead, MAX_FRAMES_PER_PACKET);
        let budget = MAX_UDP_PAYLOAD - header.len();
        let mut chosen: Vec<&StoredFrame> = Vec::new();
        let mut used = 0;
        let behind = server_tick.saturating_sub(frame_ack) as usize;
        if behind > MAX_FRAMES_PER_PACKET {
            for f in self.frames.iter().rev() {
                if chosen.len() == MAX_FRAMES_PER_PACKET || used + f.bytes.len() > budget {
                    break;
                }
                used += f.bytes.len();
                chosen.push(f);
            }
            chosen.reverse();
        } else {
            let mut t = frame_ack.wrapping_add(1);
            while t <= server_tick && chosen.len() < MAX_FRAMES_PER_PACKET {
                let Some(f) = self.get(t) else { break };
                if used + f.bytes.len() > budget {
                    break;
                }
                used += f.bytes.len();
                chosen.push(f);
                t += 1;
            }
        }
        let mut out = header_with_magic(server_tick, input_ack, lead, chosen.len());
        for f in chosen {
            out.extend_from_slice(&f.bytes);
        }
        out
    }
}

/// postcard: variant index (varint) then fields; `Vec` = varint length + elements.
fn header(server_tick: u32, input_ack: u32, lead: i16, n: usize) -> Vec<u8> {
    let mut v = vec![0u8]; // UdpS2C::Frames is variant 0
    v.extend_from_slice(
        &postcard::to_stdvec(&(server_tick, input_ack, lead, n)).unwrap_or_default(),
    );
    v
}

fn header_with_magic(server_tick: u32, input_ack: u32, lead: i16, n: usize) -> Vec<u8> {
    let mut out = UDP_MAGIC.to_vec();
    out.extend_from_slice(&header(server_tick, input_ack, lead, n));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use bg_proto::UdpS2C;
    use bg_proto::codec::{decode_udp, encode_udp};
    use bg_sim::{Command, Input};

    fn frame(tick: u32, n: usize) -> Frame {
        Frame {
            tick,
            inputs: (0..n).map(|i| Input(i as u8)).collect(),
            commands: if tick % 7 == 0 {
                vec![Command::AbortRound]
            } else {
                vec![]
            },
            checksum: u64::MAX - tick as u64,
        }
    }

    #[test]
    fn matches_postcard_encoding() {
        let mut h = FrameHistory::default();
        for t in 1..=10 {
            h.push(frame(t, 20));
        }
        let p = h.packet(10, 4, 70_000, -3);
        let expect = encode_udp(&UdpS2C::Frames {
            server_tick: 10,
            input_ack: 70_000,
            lead: -3,
            frames: (5..=10).map(|t| frame(t, 20)).collect(),
        })
        .unwrap();
        assert_eq!(p, expect);
    }

    #[test]
    fn caps_and_behind() {
        let mut h = FrameHistory::default();
        for t in 1..=700 {
            h.push(frame(t, 32));
        }
        assert!(h.get(50).is_none());
        assert_eq!(h.get(200).unwrap().frame.tick, 200);
        // Normal: starts right after the ack.
        let p = h.packet(700, 690, 0, 0);
        let UdpS2C::Frames { frames, .. } = decode_udp(&p).unwrap() else {
            panic!()
        };
        assert_eq!(frames.first().unwrap().tick, 691);
        assert_eq!(frames.last().unwrap().tick, 700);
        // Up to date: empty frame list still carries acks.
        let p = h.packet(700, 700, 5, 2);
        let UdpS2C::Frames {
            frames,
            input_ack,
            lead,
            ..
        } = decode_udp(&p).unwrap()
        else {
            panic!()
        };
        assert!(frames.is_empty());
        assert_eq!((input_ack, lead), (5, 2));
        // Far behind: newest frames, within size limits.
        let p = h.packet(700, 10, 0, 0);
        assert!(p.len() <= MAX_UDP_PAYLOAD);
        let UdpS2C::Frames { frames, .. } = decode_udp(&p).unwrap() else {
            panic!()
        };
        assert_eq!(frames.last().unwrap().tick, 700);
        assert!(frames.len() <= MAX_FRAMES_PER_PACKET);
        // Exactly 32 behind is still served from the ack.
        let p = h.packet(700, 668, 0, 0);
        let UdpS2C::Frames { frames, .. } = decode_udp(&p).unwrap() else {
            panic!()
        };
        assert_eq!(frames.first().unwrap().tick, 669);
        assert!(p.len() <= MAX_UDP_PAYLOAD);
    }
}
