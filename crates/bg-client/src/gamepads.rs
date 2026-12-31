//! Thin gilrs layer: turns gilrs state/events into `PadSnapshot`s once per frame.

use crate::input::{EdgeDetector, PadButtons, PadSnapshot};
use gilrs::{Axis, Button, EventType, Gilrs};
use std::collections::BTreeMap;

pub struct Pads {
    gilrs: Option<Gilrs>,
    /// Edge detectors for menu navigation (stick + d-pad as buttons).
    edges: BTreeMap<usize, EdgeDetector>,
}

impl Pads {
    pub fn new() -> Pads {
        let gilrs = match Gilrs::new() {
            Ok(g) => Some(g),
            Err(e) => {
                log::warn!("gamepads unavailable: {e}");
                None
            }
        };
        Pads {
            gilrs,
            edges: BTreeMap::new(),
        }
    }

    /// Drain events and sample all connected pads.
    pub fn poll(&mut self) -> Vec<PadSnapshot> {
        let Some(g) = self.gilrs.as_mut() else {
            return Vec::new();
        };
        // Presses seen in events this frame (so taps shorter than a frame count).
        let mut tapped: BTreeMap<usize, PadButtons> = BTreeMap::new();
        while let Some(ev) = g.next_event() {
            let id: usize = ev.id.into();
            match ev.event {
                EventType::ButtonPressed(b, _) => {
                    let t = tapped.entry(id).or_default();
                    match b {
                        Button::South => t.south = true,
                        Button::East => t.east = true,
                        Button::Start => t.start = true,
                        _ => {}
                    }
                }
                EventType::Connected => log::info!("gamepad {id} connected"),
                EventType::Disconnected => {
                    log::info!("gamepad {id} disconnected");
                    self.edges.remove(&id);
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for (gid, pad) in g.gamepads() {
            let id: usize = gid.into();
            let dpad = PadButtons {
                up: pad.is_pressed(Button::DPadUp),
                down: pad.is_pressed(Button::DPadDown),
                left: pad.is_pressed(Button::DPadLeft),
                right: pad.is_pressed(Button::DPadRight),
                ..Default::default()
            };
            let held = PadButtons {
                south: pad.is_pressed(Button::South),
                east: pad.is_pressed(Button::East),
                start: pad.is_pressed(Button::Start),
                ..dpad
            };
            let mut snap = PadSnapshot {
                id,
                dpad,
                stick: (pad.value(Axis::LeftStickX), pad.value(Axis::LeftStickY)),
                held,
                pressed: PadButtons::default(),
            };
            // Menu edges from d-pad/stick + buttons; button taps from events.
            let (u, d, l, r) = snap.dirs();
            let nav_now = PadButtons {
                up: u,
                down: d,
                left: l,
                right: r,
                ..held
            };
            let mut edges = self.edges.entry(id).or_default().update(nav_now);
            if let Some(t) = tapped.get(&id) {
                edges.south |= t.south;
                edges.east |= t.east;
                edges.start |= t.start;
            }
            snap.pressed = edges;
            out.push(snap);
        }
        out
    }
}
