//! Replay playback with keyframe-accelerated seeking.

use crate::sim::SimState;
use anyhow::Context;
use bg_proto::replay::{ReplayHeader, ReplayReader};
use bg_proto::{BUILD_ID, Frame, PROTOCOL_VERSION};
use bg_sim::{Event, TICK_HZ, TickInput};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

/// A keyframe (cloned world) is kept every this many ticks (10 s).
pub const KEYFRAME_INTERVAL: u32 = 10 * TICK_HZ;

/// Replay player over any [`SimState`]. `crate::ReplayPlayer` wraps this for `World`.
pub struct GenericReplayPlayer<S: SimState> {
    header: ReplayHeader,
    frames: Vec<Frame>,
    initial: S,
    world: S,
    /// Built lazily while stepping (linear play or seeking forward).
    keyframes: BTreeMap<u32, S>,
}

impl<S: SimState> GenericReplayPlayer<S> {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let file = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
        Self::from_reader(file)
    }

    /// Read a whole replay. A corrupt or non-contiguous tail is dropped with a warning.
    pub fn from_reader<R: Read>(r: R) -> anyhow::Result<Self> {
        let mut reader = ReplayReader::open(r).context("read replay header")?;
        let header = reader.header.clone();
        if header.protocol != PROTOCOL_VERSION {
            anyhow::bail!(
                "replay protocol {} != ours {}",
                header.protocol,
                PROTOCOL_VERSION
            );
        }
        if header.build != BUILD_ID {
            log::warn!(
                "replay build {} differs from ours {}; playback may diverge",
                header.build,
                BUILD_ID
            );
        }
        let initial = S::from_config(header.config.clone()).context("replay config")?;
        let mut frames = Vec::new();
        let mut expected = initial.tick() + 1;
        loop {
            match reader.next_frame() {
                Ok(Some(f)) => {
                    if f.tick != expected || f.inputs.len() != initial.slot_count() {
                        log::warn!(
                            "replay frame tick {} (expected {expected}); ignoring the rest",
                            f.tick
                        );
                        break;
                    }
                    expected += 1;
                    frames.push(f);
                }
                Ok(None) => break,
                Err(e) => {
                    log::warn!("replay truncated at tick {expected}: {e}");
                    break;
                }
            }
        }
        Ok(GenericReplayPlayer {
            header,
            frames,
            world: initial.clone(),
            initial,
            keyframes: BTreeMap::new(),
        })
    }

    pub fn header(&self) -> &ReplayHeader {
        &self.header
    }

    pub fn last_tick(&self) -> u32 {
        self.initial.tick() + self.frames.len() as u32
    }

    pub fn world(&self) -> &S {
        &self.world
    }

    pub fn step(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        self.step_into(&mut events);
        events
    }

    fn step_into(&mut self, events: &mut Vec<Event>) -> bool {
        let idx = (self.world.tick() - self.initial.tick()) as usize;
        let Some(f) = self.frames.get(idx) else {
            return false;
        };
        let input = TickInput {
            inputs: f.inputs.clone(),
            commands: f.commands.clone(),
        };
        self.world.step(&input, events);
        let t = self.world.tick();
        if t.is_multiple_of(KEYFRAME_INTERVAL) && !self.keyframes.contains_key(&t) {
            self.keyframes.insert(t, self.world.clone());
        }
        true
    }

    /// Jump to `tick` (clamped to the replay). Events of skipped ticks are discarded.
    pub fn seek(&mut self, tick: u32) {
        let tick = tick.clamp(self.initial.tick(), self.last_tick());
        let cur = self.world.tick();
        if tick == cur {
            return;
        }
        let key = self.keyframes.range(..=tick).next_back();
        let restart = tick < cur || key.is_some_and(|(&k, _)| k > cur);
        if restart {
            self.world = match key {
                Some((_, w)) => w.clone(),
                None => self.initial.clone(),
            };
        }
        let mut sink = Vec::new();
        while self.world.tick() < tick {
            sink.clear();
            if !self.step_into(&mut sink) {
                break;
            }
        }
    }
}
