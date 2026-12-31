//! Simulation implementation. bg-sim agent owns this module (split into submodules freely).

use crate::*;

pub(crate) fn validate(config: &MatchConfig) -> Result<(), ConfigError> {
    let _ = config;
    todo!("bg-sim agent")
}

pub(crate) fn new_world(config: MatchConfig) -> Result<World, ConfigError> {
    let _ = config;
    todo!("bg-sim agent")
}

pub(crate) fn step(world: &mut World, input: &TickInput, events: &mut Vec<Event>) {
    let _ = (world, input, events);
    todo!("bg-sim agent")
}
