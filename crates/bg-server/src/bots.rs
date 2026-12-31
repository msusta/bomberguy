//! Panic-isolated wrapper around `bg_bot::Bot`. A misbehaving bot only loses its input.

use bg_proto::BotDifficulty;
use bg_sim::{Input, PlayerId, World};
use std::panic::{AssertUnwindSafe, catch_unwind};

pub struct SafeBot {
    inner: Option<bg_bot::Bot>,
}

impl SafeBot {
    pub fn new(difficulty: BotDifficulty, seed: u64) -> SafeBot {
        let inner = catch_unwind(|| bg_bot::Bot::new(difficulty, seed)).ok();
        if inner.is_none() {
            log::error!("bot construction panicked; bot will stand still");
        }
        SafeBot { inner }
    }

    pub fn decide(&mut self, world: &World, me: PlayerId) -> Input {
        let Some(bot) = self.inner.as_mut() else {
            return Input::NONE;
        };
        match catch_unwind(AssertUnwindSafe(|| bot.decide(world, me))) {
            Ok(i) => i,
            Err(_) => {
                log::error!("bot in slot {me} panicked; disabling it");
                self.inner = None;
                Input::NONE
            }
        }
    }
}
