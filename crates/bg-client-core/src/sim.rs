//! The simulation interface the client engine needs. `World` implements it; tests can
//! plug in a tiny fake sim so the netcode can be tested independently of bg-sim.

use bg_sim::{Event, MatchConfig, TickInput, World};
use serde::de::DeserializeOwned;

/// Minimal deterministic-simulation interface used by [`crate::engine::GenericClient`]
/// and [`crate::engine::GenericReplayPlayer`].
pub trait SimState: Clone + DeserializeOwned + 'static {
    /// Initial state (tick 0) for a match.
    fn from_config(config: MatchConfig) -> anyhow::Result<Self>;
    /// Tick of the last applied step (0 = initial state).
    fn tick(&self) -> u32;
    fn slot_count(&self) -> usize;
    fn step(&mut self, input: &TickInput, events: &mut Vec<Event>);
    fn checksum(&self) -> u64;
}

impl SimState for World {
    fn from_config(config: MatchConfig) -> anyhow::Result<Self> {
        Ok(World::new(config)?)
    }
    fn tick(&self) -> u32 {
        self.tick
    }
    fn slot_count(&self) -> usize {
        World::slot_count(self)
    }
    fn step(&mut self, input: &TickInput, events: &mut Vec<Event>) {
        World::step(self, input, events)
    }
    fn checksum(&self) -> u64 {
        World::checksum(self)
    }
}
