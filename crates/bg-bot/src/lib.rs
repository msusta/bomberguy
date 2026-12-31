//! Bot AI. Pure function of the world, but may keep internal memory and use its own
//! randomness: its outputs are recorded as inputs, so it need not be deterministic.
//! Owned by the bot agent; the public API below is frozen.
#![forbid(unsafe_code)]

pub use bg_proto::BotDifficulty;
use bg_sim::{Input, PlayerId, World};

pub struct Bot {
    _private: (),
}

impl Bot {
    pub fn new(difficulty: BotDifficulty, seed: u64) -> Bot {
        let _ = (difficulty, seed);
        todo!("bot agent")
    }

    /// Input for `me` this tick. Must take well under 1 ms on a 31x23 map with 20 players.
    pub fn decide(&mut self, world: &World, me: PlayerId) -> Input {
        let _ = (world, me);
        todo!("bot agent")
    }
}
