//! Local input latching and the per-tick history of sent inputs.

use bg_sim::Input;
use std::collections::VecDeque;

const LATCHED: u8 = Input::BOMB | Input::ACTION;

/// Controller state of one local player between two local ticks.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct InputLatch {
    held: Input,
    latched: u8,
}

impl InputLatch {
    pub fn set(&mut self, input: Input) {
        self.held = input;
        self.latched |= input.0 & LATCHED;
    }

    /// Input for the next local tick: held state plus any BOMB/ACTION press seen since
    /// the previous sample. Clears the latch.
    pub fn sample(&mut self) -> Input {
        let v = Input(self.held.0 | self.latched);
        self.latched = 0;
        v
    }

    pub fn clear_latch(&mut self) {
        self.latched = 0;
    }
}

/// Contiguous inputs of all local players, `entries[i]` is tick `base + i`.
#[derive(Clone, Debug, Default)]
pub(crate) struct InputHistory {
    base: u32,
    entries: VecDeque<Vec<Input>>,
}

/// Upper bound on stored ticks (10 s); older entries are dropped even if unacked.
pub(crate) const MAX_HISTORY: usize = 600;

impl InputHistory {
    pub fn clear(&mut self) {
        self.entries.clear();
        self.base = 0;
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(test)]
    pub fn first_tick(&self) -> Option<u32> {
        (!self.entries.is_empty()).then_some(self.base)
    }

    pub fn last_tick(&self) -> Option<u32> {
        (!self.entries.is_empty()).then(|| self.base + self.entries.len() as u32 - 1)
    }

    /// Record inputs for `tick`. Entries at or after `tick` are replaced. Ticks skipped
    /// since the last entry are filled with the last entry's movement-only input.
    pub fn push(&mut self, tick: u32, inputs: Vec<Input>) {
        match self.last_tick() {
            None => self.base = tick,
            Some(_) if tick < self.base => {
                self.entries.clear();
                self.base = tick;
            }
            Some(last) => {
                if tick <= last {
                    self.entries.truncate((tick - self.base) as usize);
                } else if tick > last + 1 {
                    let gap = tick - last - 1;
                    if gap as usize >= MAX_HISTORY {
                        self.entries.clear();
                        self.base = tick;
                    } else {
                        let fill: Vec<Input> = self
                            .entries
                            .back()
                            .map(|v| v.iter().map(|i| i.movement_only()).collect())
                            .unwrap_or_default();
                        for _ in 0..gap {
                            self.entries.push_back(fill.clone());
                        }
                    }
                }
            }
        }
        self.entries.push_back(inputs);
        while self.entries.len() > MAX_HISTORY {
            self.entries.pop_front();
            self.base += 1;
        }
    }

    pub fn get(&self, tick: u32) -> Option<&[Input]> {
        if tick < self.base {
            return None;
        }
        self.entries
            .get((tick - self.base) as usize)
            .map(|v| v.as_slice())
    }

    /// Input of one local player at `tick`.
    pub fn local(&self, tick: u32, local_index: u8) -> Option<Input> {
        self.get(tick)
            .and_then(|v| v.get(local_index as usize).copied())
    }

    /// Drop entries older than `tick`.
    pub fn prune_before(&mut self, tick: u32) {
        while self.base < tick && !self.entries.is_empty() {
            self.entries.pop_front();
            self.base += 1;
        }
    }

    /// Drop entries after `tick` (used when the clock is snapped backwards).
    pub fn truncate_after(&mut self, tick: u32) {
        if tick < self.base {
            self.entries.clear();
        } else {
            self.entries.truncate((tick - self.base + 1) as usize);
        }
    }

    /// Entries for `from..=to` (clamped to what is stored).
    pub fn range(&self, from: u32, to: u32) -> (u32, Vec<Vec<Input>>) {
        let from = from.max(self.base);
        let mut out = Vec::new();
        let mut t = from;
        while t <= to {
            match self.get(t) {
                Some(v) => out.push(v.to_vec()),
                None => break,
            }
            t += 1;
        }
        (from, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_tap_is_latched_until_sampled() {
        let mut l = InputLatch::default();
        l.set(Input(Input::BOMB | Input::LEFT));
        l.set(Input(Input::LEFT));
        assert_eq!(l.sample(), Input(Input::BOMB | Input::LEFT));
        // Consumed: next tick only the held state.
        assert_eq!(l.sample(), Input(Input::LEFT));
        l.set(Input(Input::ACTION));
        l.set(Input::NONE);
        assert_eq!(l.sample(), Input(Input::ACTION));
        assert_eq!(l.sample(), Input::NONE);
    }

    #[test]
    fn held_bomb_stays_set() {
        let mut l = InputLatch::default();
        l.set(Input(Input::BOMB));
        assert!(l.sample().has(Input::BOMB));
        assert!(l.sample().has(Input::BOMB));
    }

    #[test]
    fn history_push_gap_truncate() {
        let mut h = InputHistory::default();
        h.push(5, vec![Input(Input::UP | Input::BOMB)]);
        h.push(6, vec![Input(Input::DOWN)]);
        assert_eq!(h.first_tick(), Some(5));
        // Gap: ticks 7,8 filled with movement-only copy of tick 6.
        h.push(9, vec![Input(Input::LEFT)]);
        assert_eq!(h.local(7, 0), Some(Input(Input::DOWN)));
        assert_eq!(h.local(8, 0), Some(Input(Input::DOWN)));
        assert_eq!(h.local(9, 0), Some(Input(Input::LEFT)));
        // Replace from tick 6.
        h.push(6, vec![Input(Input::RIGHT)]);
        assert_eq!(h.last_tick(), Some(6));
        let (from, r) = h.range(0, 10);
        assert_eq!(from, 5);
        assert_eq!(r.len(), 2);
        h.prune_before(6);
        assert_eq!(h.first_tick(), Some(6));
        h.truncate_after(5);
        assert!(h.is_empty());
    }

    #[test]
    fn history_is_bounded() {
        let mut h = InputHistory::default();
        for t in 1..2000 {
            h.push(t, vec![Input::NONE]);
        }
        assert_eq!(h.last_tick(), Some(1999));
        assert_eq!(h.first_tick(), Some(1999 - MAX_HISTORY as u32 + 1));
    }
}
