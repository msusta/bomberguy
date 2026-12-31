//! Bot AI. Pure function of the world, but may keep internal memory and use its own
//! randomness: its outputs are recorded as inputs, so it need not be deterministic.
//! Owned by the bot agent; the public API below is frozen.
//!
//! Design (see also `danger`, `path`, `ghost`):
//! - Every decision builds a danger map (deadly tick intervals per tile, with fuses,
//!   chain reactions, lingering flames and sudden death) and a time-aware BFS of the
//!   tiles reachable without touching flames.
//! - If the current tile will become deadly, run to the nearest tile that stays safe.
//! - Otherwise pick a goal by value / travel time: powerups, bomb spots that destroy
//!   soft blocks or hit enemies, or the tile closest to an enemy. A bomb is placed only
//!   if a second danger map including it still leaves an escape.
//! - Difficulty changes reaction delay, safety margins, mistakes and aggression.
//!   Hard also traps enemies (bombs that leave them no escape), kicks bombs at them,
//!   punches bombs away and times remote detonations.
#![forbid(unsafe_code)]

mod ctx;
mod danger;
mod ghost;
pub mod harness;
mod path;

pub use bg_proto::BotDifficulty;
use bg_sim::{
    BombKind, BombMotion, Curse, Input, LifeState, Phase, Player, PlayerId, PowerupKind, Rng, SUB,
    Tile, World,
};
use ctx::{Ctx, DIRS, bit, delta};
use danger::{Danger, DangerOpts, ExtraBomb, INF};
use path::{Mover, Reach, bfs};

#[derive(Clone, Copy, Debug)]
struct Profile {
    /// Ticks between goal re-evaluations.
    replan: u32,
    /// Ticks between noticing danger and reacting.
    react: u32,
    /// Safety margin in ticks around flame intervals.
    margin: u32,
    /// Value of an enemy inside a bomb's blast.
    hunt: i64,
    /// Per mille chance to place a bomb without checking the escape.
    blunder: u32,
    /// Per mille chance per replan to pick a random goal.
    wander: u32,
    /// Ticks a path tile must stay safe after we pass (non-emergency moves).
    linger: u32,
    avoid_skull: bool,
    /// Treat tiles an enemy could bomb right now as unsafe refuges.
    cautious: bool,
    /// Kick / punch / timed remote.
    tricks: bool,
    /// 0 = never, 1 = bombs that leave an enemy no escape, 2 = also bombs that
    /// squeeze an enemy into a few remaining safe tiles.
    trap: u8,
}

impl Profile {
    fn of(d: BotDifficulty) -> Profile {
        match d {
            BotDifficulty::Easy => Profile {
                replan: 18,
                react: 18,
                margin: 2,
                hunt: 8,
                blunder: 40,
                wander: 200,
                linger: 0,
                avoid_skull: false,
                cautious: false,
                tricks: false,
                trap: 0,
            },
            BotDifficulty::Medium => Profile {
                replan: 6,
                react: 4,
                margin: 4,
                hunt: 45,
                blunder: 0,
                wander: 20,
                linger: 16,
                avoid_skull: true,
                cautious: true,
                tricks: false,
                trap: 0,
            },
            BotDifficulty::Hard => Profile {
                replan: 1,
                react: 0,
                margin: 3,
                hunt: 60,
                blunder: 0,
                wander: 0,
                linger: 12,
                avoid_skull: true,
                cautious: true,
                tricks: true,
                trap: 2,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GoalKind {
    Escape,
    Bomb,
    Collect,
    Approach,
    Wander,
}

#[derive(Clone, Copy, Debug)]
struct Goal {
    tile: usize,
    kind: GoalKind,
    score: i64,
}

pub struct Bot {
    difficulty: BotDifficulty,
    prof: Profile,
    rng: Rng,
    last: Input,
    goal: Option<Goal>,
    next_plan: u32,
    danger_since: Option<u32>,
    /// Tiles where a planned bomb turned out unsafe: `(tile, until tick)`.
    banned: Vec<(usize, u32)>,
    round: u16,
    last_tick: u32,
    last_bomb_tick: u32,
    /// Emergency override of the next tile for this tick (escape with waiting).
    forced_next: Option<usize>,
    /// Tile step in progress `(from, to)`: finish it before re-deciding, so the bot
    /// does not flip-flop on tile boundaries.
    commit: Option<(usize, usize)>,
}

impl Bot {
    pub fn new(difficulty: BotDifficulty, seed: u64) -> Bot {
        Bot {
            difficulty,
            prof: Profile::of(difficulty),
            rng: Rng::new(seed, 0xB07),
            last: Input::NONE,
            goal: None,
            next_plan: 0,
            danger_since: None,
            banned: Vec::new(),
            round: 0,
            last_tick: 0,
            last_bomb_tick: 0,
            forced_next: None,
            commit: None,
        }
    }

    pub fn difficulty(&self) -> BotDifficulty {
        self.difficulty
    }

    /// Input for `me` this tick. Must take well under 1 ms on a 31x23 map with 20 players.
    pub fn decide(&mut self, world: &World, me: PlayerId) -> Input {
        let mut out = if world_ok(world) {
            self.decide_inner(world, me)
        } else {
            Input::NONE
        };
        // BOMB/ACTION act on press edges: release for a tick between presses.
        for b in [Input::BOMB, Input::ACTION] {
            if self.last.has(b) {
                out = out.with(b, false);
            }
        }
        self.last = out;
        out
    }

    /// Debug dump of the bot's view for `me`: per tile, ticks until danger (`0-9a-z` in
    /// 8-tick steps, `.` safe), plus `!` for unreachable walkable tiles.
    #[doc(hidden)]
    pub fn debug_view(&self, w: &World, me: PlayerId) -> String {
        let Some(p) = w.player(me).filter(|p| p.is_alive()) else {
            return String::new();
        };
        if !world_ok(w) {
            return String::new();
        }
        let ctx = Ctx::new(w, me, self.prof.cautious);
        let speed = p.effective_speed(&w.config.rules).max(1);
        let danger = danger::compute(&ctx, &self.opts(w), &[]);
        let reach = bfs(&ctx, &danger, &self.mover(p.x, p.y, speed, w.tick));
        let mut s = format!(
            "p{me} goal {:?}\n",
            self.goal.map(|g| (ctx.xy(g.tile), g.kind))
        );
        for y in 0..ctx.height {
            for x in 0..ctx.width {
                let i = ctx.idx(x, y);
                let c = match ctx.tiles[i] {
                    Tile::Hard => '#',
                    Tile::Soft => '+',
                    _ if !reach.reached(i) => '!',
                    _ => {
                        let f = danger.cells[i].first_at_or_after(reach.arrive[i]);
                        if f == INF {
                            '.'
                        } else {
                            char::from_digit(((f - w.tick) / 8).min(35), 36).unwrap_or('?')
                        }
                    }
                };
                s.push(c);
            }
            s.push('\n');
        }
        s
    }

    fn decide_inner(&mut self, w: &World, me: PlayerId) -> Input {
        if !matches!(w.phase, Phase::Playing | Phase::SuddenDeath { .. }) {
            self.goal = None;
            return Input::NONE;
        }
        if w.round != self.round || w.tick < self.last_tick || w.tick > self.last_tick + 30 {
            self.round = w.round;
            self.goal = None;
            self.next_plan = 0;
            self.danger_since = None;
            self.banned.clear();
            self.commit = None;
        }
        self.last_tick = w.tick;
        let Some(p) = w.player(me) else {
            return Input::NONE;
        };
        match p.life {
            LifeState::Alive => {
                if w.tick < p.stunned_until {
                    return Input::NONE;
                }
                let ctx = Ctx::new(w, me, self.prof.cautious);
                if ctx.idx_of_pos(p.x, p.y) == usize::MAX {
                    return Input::NONE;
                }
                let raw = self.alive(&ctx, p);
                if p.curse_kind() == Some(Curse::Reverse) {
                    reverse(raw)
                } else {
                    raw
                }
            }
            LifeState::Ghost {
                border_pos,
                cooldown,
            } => {
                let ctx = Ctx::new(w, me, false);
                // Easy ghosts dawdle: throw only now and then.
                if self.difficulty == BotDifficulty::Easy && self.rng.below(4) != 0 {
                    return Input::NONE;
                }
                ghost::decide(&ctx, border_pos, cooldown)
            }
            LifeState::Waiting | LifeState::Dead => Input::NONE,
        }
    }

    fn opts(&self, w: &World) -> DangerOpts {
        DangerOpts {
            my_remote: w.tick + 60,
            other_remote: w.tick + if self.prof.cautious { 12 } else { 45 },
        }
    }

    fn mover(&self, x: i32, y: i32, speed: i32, start: u32) -> Mover {
        Mover {
            x,
            y,
            speed,
            start,
            margin: self.prof.margin,
            linger: 0,
            avoid_skull: self.prof.avoid_skull,
        }
    }

    fn alive(&mut self, ctx: &Ctx, p: &Player) -> Input {
        let w = ctx.w;
        let now = w.tick;
        let speed = p.effective_speed(&w.config.rules).max(1);
        let opts = self.opts(w);
        let danger = danger::compute(ctx, &opts, &[]);
        let cur = ctx.idx_of_pos(p.x, p.y);
        self.banned.retain(|&(_, until)| until > now);

        let threatened = !danger.safe_from(cur, now);
        let reach = if threatened {
            let reach = bfs(ctx, &danger, &self.mover(p.x, p.y, speed, now));
            let m = self.prof.margin;
            let any_safe = reach
                .order
                .iter()
                .any(|&i| danger.safe_from(i, reach.arrive[i].saturating_sub(m)));
            if any_safe {
                reach
            } else {
                // Emergency: drop the safety margin.
                bfs(
                    ctx,
                    &danger,
                    &Mover {
                        margin: 0,
                        ..self.mover(p.x, p.y, speed, now)
                    },
                )
            }
        } else {
            bfs(
                ctx,
                &danger,
                &Mover {
                    linger: self.prof.linger,
                    ..self.mover(p.x, p.y, speed, now)
                },
            )
        };
        let mut buttons = 0u8;
        if threatened {
            let since = *self.danger_since.get_or_insert(now);
            if now.saturating_sub(since) >= self.prof.react {
                // A goal whose path and destination are safe is an escape too.
                let m = self.prof.margin;
                let valid = self.goal.is_some_and(|g| {
                    g.kind != GoalKind::Escape
                        && g.tile != cur
                        && reach.reached(g.tile)
                        && danger.safe_from(g.tile, reach.arrive[g.tile].saturating_sub(m))
                });
                if !valid {
                    self.goal = None;
                    self.plan(ctx, p, &danger, &reach, speed);
                    if self.goal.is_some_and(|g| g.tile == cur) {
                        self.goal = None;
                    }
                }
                if self.goal.is_none() {
                    self.escape(ctx, p, &danger, &reach, speed);
                }
                if self.prof.tricks && p.can_punch && self.punch_away(ctx, p, &danger) {
                    buttons |= Input::ACTION;
                }
            }
        } else {
            self.danger_since = None;
            if self.goal.is_some_and(|g| g.kind == GoalKind::Escape) {
                self.goal = None;
            }
            if self.remote_detonate(ctx, p, &opts) {
                // The planning danger map assumes a later detonation: stand still.
                return Input(Input::ACTION);
            }
            if self.want_bomb_here(ctx, p, &reach, &danger, speed) {
                self.last_bomb_tick = now;
                self.goal = None;
                self.next_plan = now + 1;
                // We know about our own bomb: react without delay.
                self.danger_since = Some(now.saturating_sub(self.prof.react + 1));
                // The sim places before moving, so the bomb lands here; stand still this
                // tick anyway so the escape is planned with the bomb in the danger map.
                return Input(Input::BOMB | buttons);
            } else if self.prof.tricks
                && p.can_kick
                && let Some(d) = self.kick_dir(ctx, p)
            {
                return Input(bit(d) | buttons);
            }
            let goal_ok = self.goal.is_some_and(|g| {
                reach.reached(g.tile)
                    && danger.safe_from(g.tile, reach.arrive[g.tile].saturating_sub(2))
            });
            if !goal_ok {
                self.goal = None;
            }
            if self.goal.is_none() || now >= self.next_plan {
                self.plan(ctx, p, &danger, &reach, speed);
                self.next_plan = now + self.prof.replan;
            }
        }
        Input(self.steer(ctx, p, &reach, &danger, speed) | buttons)
    }

    /// Pick the nearest tile that stays safe; failing that, the one whose danger
    /// starts latest.
    fn escape(&mut self, ctx: &Ctx, p: &Player, danger: &Danger, reach: &Reach, speed: i32) {
        let m = 0;
        if let Some(g) = self.goal.filter(|g| g.kind == GoalKind::Escape)
            && reach.reached(g.tile)
            && danger.safe_from(g.tile, reach.arrive[g.tile].saturating_sub(m))
        {
            return;
        }
        let mut best: Option<(u32, usize)> = None;
        for &i in &reach.order {
            let t = reach.arrive[i];
            if !danger.safe_from(i, t.saturating_sub(m)) {
                continue;
            }
            let mut cost = t;
            if ctx.exits(i) <= 1 {
                cost += if self.prof.cautious && self.cornered(ctx, i) {
                    40
                } else {
                    6
                };
            }
            if ctx.is_skull(i) {
                cost += 40;
            }
            if self.prof.cautious && self.exposed(ctx, i) {
                cost += 30;
            }
            if self.prof.cautious && self.fragile(ctx, danger, i, t) {
                cost += 25;
            }
            if self.prof.cautious && ctx.ghost_risk[i] {
                cost += 30;
            }
            if best.is_none_or(|b| cost < b.0) {
                best = Some((cost, i));
            }
        }
        let tile = match best {
            Some((_, i)) => i,
            None => {
                let m = Mover {
                    margin: 0,
                    ..self.mover(p.x, p.y, speed, ctx.w.tick)
                };
                let found = path::escape_with_waiting(ctx, danger, &m).or_else(|| {
                    // Hopeless if enemy remotes go off soon: hope they wait a bit.
                    let has_remote = ctx
                        .w
                        .bombs
                        .iter()
                        .any(|b| b.explode_at == u32::MAX && b.owner != p.id);
                    if !has_remote {
                        return None;
                    }
                    let o = DangerOpts {
                        other_remote: ctx.w.tick + 90,
                        ..self.opts(ctx.w)
                    };
                    let d = danger::compute(ctx, &o, &[]);
                    path::escape_with_waiting(ctx, &d, &m)
                });
                if let Some((goal, next)) = found {
                    log::trace!(
                        "p{} t{} wait-escape to {:?} via {:?}",
                        p.id,
                        ctx.w.tick,
                        ctx.xy(goal),
                        ctx.xy(next)
                    );
                    self.forced_next = Some(next);
                    self.goal = Some(Goal {
                        tile: goal,
                        kind: GoalKind::Escape,
                        score: 0,
                    });
                    return;
                }
                // No safe tile: maximise time until the flames arrive.
                let mut b: Option<(u32, usize)> = None;
                for &i in &reach.order {
                    let first = danger.cells[i].first_at_or_after(reach.arrive[i]);
                    if b.is_none_or(|x| first > x.0) {
                        b = Some((first, i));
                    }
                }
                let t = b.map(|x| x.1).unwrap_or(reach.start);
                log::trace!(
                    "p{} t{} desperate escape to {:?}",
                    p.id,
                    ctx.w.tick,
                    ctx.xy(t)
                );
                t
            }
        };
        self.goal = Some(Goal {
            tile,
            kind: GoalKind::Escape,
            score: 0,
        });
    }

    /// In an enemy's bomb line with few ways out.
    fn exposed(&self, ctx: &Ctx, i: usize) -> bool {
        ctx.threat[i] && ctx.exits(i) <= 2
    }

    /// A dead end an enemy could close: in its bomb line, or near it.
    fn cornered(&self, ctx: &Ctx, i: usize) -> bool {
        if ctx.exits(i) > 1 {
            return false;
        }
        let (x, y) = ctx.xy(i);
        ctx.threat[i]
            || ctx.enemies.iter().any(|e| {
                let (ex, ey) = ctx.xy(e.tile);
                (ex - x).abs() + (ey - y).abs() <= 5
            })
    }

    /// A refuge with fewer than two safe neighbours while an enemy is close enough to
    /// seal it with one bomb.
    fn fragile(&self, ctx: &Ctx, d: &Danger, i: usize, t: u32) -> bool {
        let safe_nb = DIRS
            .iter()
            .filter(|&&dir| {
                ctx.neighbor(i, dir)
                    .is_some_and(|n| ctx.walk[n] && d.safe_from(n, t))
            })
            .count();
        if safe_nb >= 2 {
            return false;
        }
        let (x, y) = ctx.xy(i);
        ctx.enemies.iter().any(|e| {
            let (ex, ey) = ctx.xy(e.tile);
            e.can_bomb && (ex - x).abs() + (ey - y).abs() <= 7
        })
    }

    fn can_place(&self, ctx: &Ctx, p: &Player, at: usize) -> bool {
        p.bombs_active < p.bomb_cap
            && p.carrying.is_none()
            && p.curse_kind() != Some(Curse::NoBomb)
            && !ctx.bomb_on[at]
            && matches!(ctx.tiles[at], Tile::Floor | Tile::Powerup(_))
    }

    fn my_bomb(&self, ctx: &Ctx, p: &Player, tile: usize, place: u32) -> ExtraBomb {
        let r = &ctx.w.config.rules;
        let curse = p.curse_kind();
        let power = if curse == Some(Curse::SmallFire) {
            1
        } else {
            p.fire as i32
        };
        let explode = if p.has_remote {
            place + 60
        } else if curse == Some(Curse::ShortFuse) {
            place + r.short_fuse_ticks
        } else {
            place + r.bomb_fuse_ticks
        };
        ExtraBomb {
            tile,
            power,
            pierce: p.has_pierce && !p.has_remote,
            explode,
        }
    }

    /// Danger map with my hypothetical bomb at `tile` placed at `place`, and whether I
    /// can still reach a safe tile from there.
    fn bomb_escape(
        &self,
        ctx: &Ctx,
        p: &Player,
        tile: usize,
        place: u32,
        speed: i32,
    ) -> (Danger, bool) {
        let extra = self.my_bomb(ctx, p, tile, place);
        let d2 = danger::compute(ctx, &self.opts(ctx.w), &[extra]);
        let (cx, cy) = if tile == ctx.idx_of_pos(p.x, p.y) {
            (p.x, p.y)
        } else {
            ctx.center(tile)
        };
        let m = self.mover(cx, cy, speed, place);
        let r2 = bfs(ctx, &d2, &m);
        let ok = r2.order.iter().any(|&j| {
            j != tile
                && d2.safe_from(j, r2.arrive[j].saturating_sub(self.prof.margin))
                && !(self.prof.cautious
                    && (self.cornered(ctx, j)
                        || ctx.ghost_risk[j]
                        || self.fragile(ctx, &d2, j, r2.arrive[j])))
        });
        if !ok || !self.prof.cautious {
            return (d2, ok);
        }
        // Would the nearest enemy close the trap by dropping a bomb right now?
        let (tx, ty) = ctx.xy(tile);
        let nearest = ctx
            .enemies
            .iter()
            .filter(|e| e.can_bomb && e.tile != tile)
            .map(|e| {
                let (ex, ey) = ctx.xy(e.tile);
                ((ex - tx).abs() + (ey - ty).abs(), e)
            })
            .filter(|(d, _)| *d <= 4)
            .min_by_key(|(d, _)| *d);
        let Some((_, e)) = nearest else {
            return (d2, ok);
        };
        let theirs = ExtraBomb {
            tile: e.tile,
            power: e.fire,
            pierce: false,
            explode: ctx.w.tick + ctx.w.config.rules.bomb_fuse_ticks,
        };
        let d3 = danger::compute(ctx, &self.opts(ctx.w), &[extra, theirs]);
        let r3 = bfs(ctx, &d3, &m);
        let ok3 = r3.order.iter().any(|&j| {
            j != tile
                && j != e.tile
                && d3.safe_from(j, r3.arrive[j].saturating_sub(self.prof.margin))
        });
        (d2, ok3)
    }

    fn want_bomb_here(
        &mut self,
        ctx: &Ctx,
        p: &Player,
        reach: &Reach,
        danger: &Danger,
        speed: i32,
    ) -> bool {
        let cur = reach.start;
        let now = ctx.w.tick;
        if !self.can_place(ctx, p, cur) {
            return false;
        }
        let at_goal = self
            .goal
            .is_some_and(|g| g.kind == GoalKind::Bomb && g.tile == cur);
        let mut trap = false;
        if self.prof.trap > 0 && !at_goal {
            trap = self.trap_possible(ctx, p, cur, speed, danger);
            if !trap {
                return false;
            }
        }
        if !at_goal && !trap {
            return false;
        }
        if self.prof.blunder > 0 && self.rng.below(1000) < self.prof.blunder {
            return true;
        }
        let (_, ok) = self.bomb_escape(ctx, p, cur, now, speed);
        log::trace!(
            "p{} t{now} bomb at {:?} goal={at_goal} trap={trap} escape={ok}",
            p.id,
            ctx.xy(cur)
        );
        if !ok && at_goal {
            self.banned.push((cur, now + 120));
            self.goal = None;
        }
        ok
    }

    /// A bomb here leaves some enemy without (or with very little) escape.
    fn trap_possible(&self, ctx: &Ctx, p: &Player, cur: usize, speed: i32, base: &Danger) -> bool {
        let (cx, cy) = ctx.xy(cur);
        let power = p.fire as i32 + 2;
        let near: Vec<&ctx::Enemy> = ctx
            .enemies
            .iter()
            .filter(|e| {
                let (ex, ey) = ctx.xy(e.tile);
                (ex - cx).abs() + (ey - cy).abs() <= power
            })
            .collect();
        if near.is_empty() {
            return false;
        }
        let now = ctx.w.tick;
        let (d2, ok) = self.bomb_escape(ctx, p, cur, now, speed);
        if !ok {
            return false;
        }
        near.iter().any(|e| {
            let m = Mover {
                x: e.x,
                y: e.y,
                speed: e.speed,
                start: now,
                margin: 0,
                linger: 0,
                avoid_skull: false,
            };
            let r_without = bfs(ctx, base, &m);
            let before = r_without
                .order
                .iter()
                .filter(|&&j| base.safe_from(j, r_without.arrive[j]))
                .count();
            if before == 0 {
                return false; // already doomed, save the bomb
            }
            let r = bfs(ctx, &d2, &m);
            let after = r
                .order
                .iter()
                .filter(|&&j| d2.safe_from(j, r.arrive[j]))
                .count();
            after == 0 || (self.prof.trap >= 2 && after <= 5 && after * 2 <= before)
        })
    }

    /// Remote bombs: detonate when I'm clear of all of them (Hard waits for a victim).
    fn remote_detonate(&self, ctx: &Ctx, p: &Player, opts: &DangerOpts) -> bool {
        let w = ctx.w;
        let mine: Vec<_> = w
            .bombs
            .iter()
            .filter(|b| {
                b.owner == p.id
                    && !b.from_ghost
                    && b.kind == BombKind::Remote
                    && b.explode_at == u32::MAX
                    && b.motion == BombMotion::Still
            })
            .collect();
        if mine.is_empty() {
            return false;
        }
        let now = w.tick;
        let o = DangerOpts {
            my_remote: now + 1,
            ..*opts
        };
        let d = danger::compute(ctx, &o, &[]);
        let cur = ctx.idx_of_pos(p.x, p.y);
        let flame = w.config.rules.flame_ticks as u32;
        if d.cells[cur].hits(now, now + flame + self.prof.margin) {
            return false;
        }
        log::trace!(
            "p{} t{now} remote safe at {:?}: {:?}",
            p.id,
            ctx.xy(cur),
            d.cells[cur]
        );
        if !self.prof.tricks {
            return true;
        }
        let victim = ctx
            .enemies
            .iter()
            .any(|e| d.cells[e.tile].hits(now + 1, now + 2));
        victim || now.saturating_sub(self.last_bomb_tick) > 150
    }

    /// Hard: punch the bomb in front of me if it threatens me.
    fn punch_away(&self, ctx: &Ctx, p: &Player, danger: &Danger) -> bool {
        let cur = ctx.idx_of_pos(p.x, p.y);
        let Some(front) = ctx.neighbor(cur, p.facing) else {
            return false;
        };
        let still = ctx
            .w
            .bombs
            .iter()
            .any(|b| b.motion == BombMotion::Still && ctx.idx_of_pos(b.x, b.y) == front);
        still && !danger.cells[cur].is_empty()
    }

    /// Hard: an adjacent still bomb that would slide toward an enemy in line.
    fn kick_dir(&self, ctx: &Ctx, p: &Player) -> Option<bg_sim::Dir> {
        let cur = ctx.idx_of_pos(p.x, p.y);
        let (cx, cy) = ctx.center(cur);
        if (p.x - cx).abs() > 64 || (p.y - cy).abs() > 64 {
            return None;
        }
        for d in DIRS {
            let Some(n) = ctx.neighbor(cur, d) else {
                continue;
            };
            if !ctx.bomb_on[n] || ctx.walk[n] {
                continue;
            }
            let still = ctx.w.bombs.iter().any(|b| {
                b.motion == BombMotion::Still
                    && ctx.idx_of_pos(b.x, b.y) == n
                    && b.explode_at.saturating_sub(ctx.w.tick) < 100
            });
            if !still {
                continue;
            }
            let mut i = n;
            for k in 0..8 {
                let Some(nx) = ctx.neighbor(i, d) else {
                    break;
                };
                if ctx.enemy_on[nx] {
                    if k >= 1 {
                        return Some(d);
                    }
                    break;
                }
                if !matches!(ctx.tiles[nx], Tile::Floor | Tile::Powerup(_))
                    || ctx.bomb_on[nx]
                    || ctx.player_on[nx]
                {
                    break;
                }
                i = nx;
            }
        }
        None
    }

    fn powerup_value(&self, p: &Player, k: PowerupKind, ctx: &Ctx) -> i64 {
        let r = &ctx.w.config.rules;
        match k {
            PowerupKind::BombUp if p.bomb_cap < r.max_bombs => 80,
            PowerupKind::FireUp if p.fire < r.max_fire => 80,
            PowerupKind::SpeedUp if p.speed < r.max_speed => 70,
            PowerupKind::FullFire if p.fire < r.max_fire => 90,
            PowerupKind::Kick if !p.can_kick => 40,
            PowerupKind::Punch if !p.can_punch => 25,
            PowerupKind::Remote if !p.has_remote => 70,
            PowerupKind::Pierce if !p.has_pierce && !p.has_remote => 30,
            PowerupKind::LineBomb if !p.has_line_bomb => 10,
            PowerupKind::Glove if !p.has_glove => 5,
            PowerupKind::Skull if !self.prof.avoid_skull => 15,
            PowerupKind::Skull => -1000,
            _ => 5,
        }
    }

    /// Value of placing my bomb at `i`: soft blocks destroyed, enemies hit.
    fn bomb_value(
        &self,
        ctx: &Ctx,
        p: &Player,
        danger: &Danger,
        i: usize,
        buf: &mut Vec<usize>,
    ) -> i64 {
        let env = danger::BlastEnv {
            soft_gone: None,
            bomb_here: &ctx.bomb_on,
        };
        let power = if p.curse_kind() == Some(Curse::SmallFire) {
            1
        } else {
            p.fire as i32
        };
        danger::blast(ctx, i, power, p.has_pierce, 0, &env, buf);
        let mut v = 0;
        for &t in buf.iter() {
            match ctx.tiles[t] {
                Tile::Soft if !danger.doomed[t] => v += 30,
                Tile::Powerup(PowerupKind::Skull) => v += 5,
                Tile::Powerup(_) => v -= 25,
                _ => {}
            }
            if ctx.enemy_on[t] {
                v += self.prof.hunt;
            }
        }
        v
    }

    fn plan(&mut self, ctx: &Ctx, p: &Player, danger: &Danger, reach: &Reach, speed: i32) {
        let now = ctx.w.tick;
        let m = self.prof.margin;
        let cur = reach.start;
        let can_bomb = self.can_place(ctx, p, cur)
            || (p.bombs_active < p.bomb_cap && p.curse_kind() != Some(Curse::NoBomb));
        let safe: Vec<usize> = reach
            .order
            .iter()
            .copied()
            .filter(|&i| {
                danger.safe_from(i, reach.arrive[i].saturating_sub(m))
                    && !self.banned.iter().any(|b| b.0 == i)
            })
            .collect();
        if safe.is_empty() {
            self.goal = None;
            return;
        }
        if self.prof.wander > 0 && self.rng.below(1000) < self.prof.wander {
            let i = safe[self.rng.below(safe.len() as u32) as usize];
            self.goal = Some(Goal {
                tile: i,
                kind: GoalKind::Wander,
                score: 0,
            });
            return;
        }
        let mut cands: Vec<Goal> = Vec::new();
        let mut buf = Vec::with_capacity(64);
        for &i in &safe {
            let dt = (reach.arrive[i] - now) as i64;
            let mut div = dt + 24;
            if self.prof.cautious && (self.exposed(ctx, i) || ctx.ghost_risk[i]) {
                div *= 2;
            }
            if let Tile::Powerup(k) = ctx.tiles[i] {
                let v = self.powerup_value(p, k, ctx);
                if v > 0 {
                    cands.push(Goal {
                        tile: i,
                        kind: GoalKind::Collect,
                        score: v * 1000 / div,
                    });
                }
            }
            if can_bomb && !ctx.bomb_on[i] {
                let v = self.bomb_value(ctx, p, danger, i, &mut buf);
                if v > 0 {
                    cands.push(Goal {
                        tile: i,
                        kind: GoalKind::Bomb,
                        score: v * 1000 / div,
                    });
                }
            }
        }
        cands.sort_by_key(|g| std::cmp::Reverse(g.score));
        let mut chosen: Option<Goal> = None;
        let mut checks = 0;
        for g in &cands {
            if g.kind == GoalKind::Bomb {
                if checks >= 3 {
                    continue;
                }
                checks += 1;
                let (_, ok) = self.bomb_escape(ctx, p, g.tile, reach.arrive[g.tile], speed);
                if !ok {
                    continue;
                }
            }
            chosen = Some(*g);
            break;
        }
        // Hysteresis: keep the current goal unless the new one is clearly better.
        let old_valid = self.goal.is_some_and(|g| match g.kind {
            GoalKind::Collect => matches!(ctx.tiles[g.tile], Tile::Powerup(_)),
            GoalKind::Bomb => can_bomb && !ctx.bomb_on[g.tile],
            _ => true,
        });
        if let (true, Some(old), Some(new)) = (old_valid, self.goal, chosen)
            && old.tile != new.tile
            && matches!(old.kind, GoalKind::Bomb | GoalKind::Collect)
            && safe.contains(&old.tile)
            && new.score * 10 < old.score * 13
        {
            return;
        }
        // Keep a still-valid goal rather than dithering when re-checks flip.
        if chosen.is_none()
            && old_valid
            && let Some(old) = self.goal
            && matches!(old.kind, GoalKind::Bomb | GoalKind::Collect)
            && safe.contains(&old.tile)
        {
            return;
        }
        if chosen.is_none() && !can_bomb {
            // Waiting for my bombs: stay near them (powerups appear there).
            self.goal = None;
            return;
        }
        if chosen.is_none() {
            // Approach the nearest enemy (or stay put).
            let mut best: Option<(i64, usize)> = None;
            for &i in &safe {
                let (x, y) = ctx.xy(i);
                let dmin = ctx
                    .enemies
                    .iter()
                    .map(|e| {
                        let (ex, ey) = ctx.xy(e.tile);
                        ((ex - x).abs() + (ey - y).abs()) as i64
                    })
                    .min()
                    .unwrap_or(0);
                let mut cost = (dmin - 2).abs() * 64 + (reach.arrive[i] - now) as i64;
                if self.prof.cautious && self.exposed(ctx, i) {
                    cost += 300;
                }
                if best.is_none_or(|b| cost < b.0) {
                    best = Some((cost, i));
                }
            }
            chosen = best.map(|(_, i)| Goal {
                tile: i,
                kind: GoalKind::Approach,
                score: 0,
            });
        }
        self.goal = chosen;
    }

    /// Direction bits toward the next tile of the path to the goal.
    fn steer(&mut self, ctx: &Ctx, p: &Player, reach: &Reach, danger: &Danger, speed: i32) -> u8 {
        let cur = reach.start;
        let now = ctx.w.tick;
        let forced = self.forced_next.take();
        // Finish a step in progress unless its target turned dangerous.
        if forced.is_none()
            && let Some((from, to)) = self.commit
        {
            let step = (SUB / speed.max(1)) as u32 + 2;
            let ok = (cur == from || cur == to)
                && (ctx.walk[to] || to == cur)
                && !danger.cells[to].hits(now, now + step + self.prof.margin);
            if ok && cur == to {
                let b = center_bits(ctx, p, to, speed);
                if b != 0 {
                    return b;
                }
            } else if ok
                && let Some(d) = DIRS
                    .iter()
                    .copied()
                    .find(|&d| ctx.neighbor(cur, d) == Some(to))
            {
                return self.dir_bits(ctx, p, cur, d);
            }
            self.commit = None;
        }
        let Some(g) = self.goal else {
            return center_bits(ctx, p, cur, speed);
        };
        let Some(next) = forced.or_else(|| reach.next_step(g.tile)) else {
            self.goal = None;
            return 0;
        };
        if next == cur {
            if forced.is_some() {
                return center_bits(ctx, p, cur, speed);
            }
            if matches!(
                g.kind,
                GoalKind::Approach | GoalKind::Wander | GoalKind::Collect
            ) {
                self.goal = None;
            }
            return center_bits(ctx, p, cur, speed);
        }
        let Some(d) = DIRS
            .iter()
            .copied()
            .find(|&d| ctx.neighbor(cur, d) == Some(next))
        else {
            return 0;
        };
        if forced.is_none() {
            self.commit = Some((cur, next));
        }
        self.dir_bits(ctx, p, cur, d)
    }

    /// Bits to move from tile `cur` in direction `d`, handling corner assist limits.
    fn dir_bits(&self, ctx: &Ctx, p: &Player, cur: usize, d: bg_sim::Dir) -> u8 {
        let (cx, cy) = ctx.center(cur);
        let (dx, dy) = delta(d);
        let horiz = dx != 0;
        let off = if horiz { p.y - cy } else { p.x - cx };
        let assist = ctx.w.config.rules.corner_assist;
        if off != 0 && off.abs() > assist {
            // Corner assist may refuse: if the neighbouring lane ahead is blocked,
            // first walk back to the lane center.
            let (tx, ty) = ctx.xy(cur);
            let s = off.signum();
            let (ax, ay) = if horiz {
                (tx + dx, ty + s)
            } else {
                (tx + s, ty + dy)
            };
            let blocked = !ctx.in_bounds(ax, ay) || !ctx.walk[ctx.idx(ax, ay)];
            if blocked {
                let back = match (horiz, s > 0) {
                    (true, true) => bg_sim::Dir::Up,
                    (true, false) => bg_sim::Dir::Down,
                    (false, true) => bg_sim::Dir::Left,
                    (false, false) => bg_sim::Dir::Right,
                };
                return bit(back);
            }
        }
        bit(d)
    }
}

/// Move toward the center of tile `i` without overshooting.
fn center_bits(ctx: &Ctx, p: &Player, i: usize, speed: i32) -> u8 {
    let (cx, cy) = ctx.center(i);
    let (dx, dy) = (cx - p.x, cy - p.y);
    use bg_sim::Dir::*;
    if dx.abs() >= speed.max(SUB / 8) {
        return bit(if dx > 0 { Right } else { Left });
    }
    if dy.abs() >= speed.max(SUB / 8) {
        return bit(if dy > 0 { Down } else { Up });
    }
    0
}

fn reverse(i: Input) -> Input {
    let mut o = Input(i.0 & (Input::BOMB | Input::ACTION));
    for (a, b) in [
        (Input::UP, Input::DOWN),
        (Input::DOWN, Input::UP),
        (Input::LEFT, Input::RIGHT),
        (Input::RIGHT, Input::LEFT),
    ] {
        if i.has(a) {
            o = o.with(b, true);
        }
    }
    o
}

/// Structural sanity so a malformed world can never make the bot index out of bounds.
fn world_ok(w: &World) -> bool {
    let g = &w.grid;
    let n = g.width as usize * g.height as usize;
    n > 0 && g.tiles.len() == n && g.flames.len() == n
}

#[cfg(test)]
mod tests;
