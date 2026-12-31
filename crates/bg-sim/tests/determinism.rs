//! Determinism, invariants (proptest) and step performance.

use bg_sim::*;
use proptest::prelude::*;

fn setup(i: u8) -> PlayerSetup {
    PlayerSetup {
        name: format!("bot{i}"),
        skin: i as u16,
        color: i,
        team: None,
    }
}

fn config(players: u8, seed: u64, rules: Rules) -> MatchConfig {
    MatchConfig {
        rules,
        mode: Mode::FreeForAll,
        map: MapSpec::Auto,
        seed,
        slot_count: players,
        players: (0..players).map(|i| (i, setup(i))).collect(),
    }
}

/// Busy rules: short rounds, lots of powerups, all abilities, so that every
/// mechanic gets exercised by random input.
fn busy_rules() -> Rules {
    Rules {
        countdown_ticks: 10,
        round_over_ticks: 20,
        round_time_ticks: 900,
        sudden_death_interval: 3,
        rounds_to_win: 50,
        powerup_drop_chance: 800,
        start_kick: true,
        start_punch: true,
        start_glove: true,
        start_bombs: 3,
        powerups: PowerupWeights {
            skull: 20,
            line_bomb: 10,
            remote: 6,
            ..PowerupWeights::default()
        },
        ..Rules::default()
    }
}

/// Deterministic "bot-like" input: holds a random state for a few ticks.
struct InputGen {
    state: u64,
    held: Vec<(Input, u32)>,
}

impl InputGen {
    fn new(seed: u64, n: usize) -> Self {
        InputGen {
            state: seed | 1,
            held: vec![(Input::NONE, 0); n],
        }
    }
    fn next(&mut self) -> u32 {
        self.state = self
            .state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.state >> 33) as u32
    }
    fn tick(&mut self) -> Vec<Input> {
        for i in 0..self.held.len() {
            if self.held[i].1 == 0 {
                let r = self.next();
                let dir = [Input::UP, Input::DOWN, Input::LEFT, Input::RIGHT, 0][(r % 5) as usize];
                let mut bits = dir;
                if r & 0x30 == 0x30 {
                    bits |= Input::BOMB;
                }
                if r & 0x1c0 == 0x1c0 {
                    bits |= Input::ACTION;
                }
                if r & 0x200 != 0 {
                    // occasional diagonal
                    bits |= [Input::UP, Input::LEFT][((r >> 10) & 1) as usize];
                }
                self.held[i] = (Input(bits), 2 + (r >> 12) % 20);
            }
            self.held[i].1 -= 1;
        }
        self.held.iter().map(|h| h.0).collect()
    }
}

fn run(
    world: &mut World,
    inputs_gen: &mut InputGen,
    ticks: u32,
    sums: &mut Vec<u64>,
    events: &mut Vec<Event>,
) {
    for _ in 0..ticks {
        let input = TickInput {
            inputs: inputs_gen.tick(),
            commands: vec![],
        };
        world.step(&input, events);
        sums.push(world.checksum());
    }
}

#[test]
fn determinism_20_players_with_roundtrip() {
    let cfg = config(20, 0xDEAD_BEEF, busy_rules());
    let mut a = World::new(cfg.clone()).unwrap();
    let mut b = World::new(cfg).unwrap();
    assert_eq!(a.checksum(), b.checksum());
    let (mut ga, mut gb) = (InputGen::new(99, 20), InputGen::new(99, 20));
    let (mut sa, mut sb) = (Vec::new(), Vec::new());
    let (mut ea, mut eb) = (Vec::new(), Vec::new());
    run(&mut a, &mut ga, 2500, &mut sa, &mut ea);
    run(&mut b, &mut gb, 2500, &mut sb, &mut eb);
    assert_eq!(sa, sb);
    assert_eq!(ea, eb);

    // Serialize -> deserialize mid-run (as a StateSync would) and continue.
    let bytes = postcard::to_stdvec(&b).unwrap();
    let mut c: World = postcard::from_bytes(&bytes).unwrap();
    assert_eq!(c, b);
    assert_eq!(c.checksum(), a.checksum());
    let mut gc = InputGen {
        state: gb.state,
        held: gb.held.clone(),
    };
    let (mut sa2, mut sc) = (Vec::new(), Vec::new());
    let (mut ea2, mut ec) = (Vec::new(), Vec::new());
    run(&mut a, &mut ga, 2500, &mut sa2, &mut ea2);
    run(&mut c, &mut gc, 2500, &mut sc, &mut ec);
    assert_eq!(sa2, sc);
    assert_eq!(ea2, ec);

    // The run must actually exercise the game.
    let all: Vec<&Event> = ea.iter().chain(&ea2).collect();
    let has = |f: fn(&Event) -> bool| all.iter().any(|e| f(e));
    assert!(has(|e| matches!(e, Event::BombExploded { .. })));
    assert!(has(|e| matches!(e, Event::PlayerDied { .. })));
    assert!(has(|e| matches!(e, Event::RoundEnded { .. })));
    assert!(has(|e| matches!(e, Event::PowerupCollected { .. })));
    assert!(has(|e| matches!(e, Event::BombKicked { .. })));
    assert!(has(|e| matches!(e, Event::GhostSpawned { .. })));
    // A different seed gives a different game.
    let mut d = World::new(config(20, 1, busy_rules())).unwrap();
    let mut gd = InputGen::new(99, 20);
    let (mut sd, mut ed) = (Vec::new(), Vec::new());
    run(&mut d, &mut gd, 100, &mut sd, &mut ed);
    assert_ne!(sd[99], sa[99]);
}

fn check_invariants(w: &World) -> Result<(), String> {
    let g = &w.grid;
    for p in w.players.iter().flatten() {
        if p.bombs_active > p.bomb_cap && p.is_alive() {
            return Err(format!(
                "p{} bombs_active {} > cap {}",
                p.id, p.bombs_active, p.bomb_cap
            ));
        }
        if !p.is_alive() {
            continue;
        }
        let (tx, ty) = p.tile();
        if !g.in_bounds(tx, ty) {
            return Err(format!("p{} out of bounds", p.id));
        }
        match g.tile(tx as u8, ty as u8) {
            Tile::Hard | Tile::Soft => return Err(format!("p{} inside block at {tx},{ty}", p.id)),
            _ => {}
        }
        if p.x != tile_center(tx) && p.y != tile_center(ty) {
            return Err(format!("p{} off both lanes", p.id));
        }
        if p.invulnerable_until == 0 {
            let own = w
                .bombs
                .iter()
                .filter(|b| b.owner == p.id && !b.from_ghost)
                .count();
            if own != p.bombs_active as usize {
                return Err(format!(
                    "p{} bombs_active {} but owns {own}",
                    p.id, p.bombs_active
                ));
            }
        }
        if let Some(bid) = p.carrying
            && !w
                .bombs
                .iter()
                .any(|b| b.id == bid && b.motion == BombMotion::Carried { by: p.id })
        {
            return Err(format!("p{} carries missing bomb", p.id));
        }
    }
    let mut still: Vec<(i32, i32)> = Vec::new();
    for b in &w.bombs {
        let (tx, ty) = b.tile();
        if !g.in_bounds(tx, ty) {
            return Err(format!("bomb {} out of bounds", b.id));
        }
        if b.on_ground()
            && let Tile::Hard | Tile::Soft = g.tile(tx as u8, ty as u8)
        {
            return Err(format!("bomb {} inside block", b.id));
        }
        if b.motion == BombMotion::Still {
            if still.contains(&(tx, ty)) {
                return Err(format!("two still bombs on {tx},{ty}"));
            }
            still.push((tx, ty));
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

    #[test]
    fn random_play_keeps_invariants(
        seed in any::<u64>(),
        players in 2u8..9,
        input_seed in any::<u64>(),
        ghosts in any::<bool>(),
        remote in any::<bool>(),
        fuse_moving in any::<bool>(),
        round_time in 60u32..600,
        joins in proptest::collection::vec((0u32..1500, 0u8..10, any::<bool>()), 0..6),
    ) {
        let rules = Rules {
            ghosts,
            start_remote: remote,
            fuse_runs_while_moving: fuse_moving,
            round_time_ticks: round_time,
            sudden_death_interval: 1,
            ..busy_rules()
        };
        let mut cfg = config(10, seed, rules);
        cfg.players.truncate(players as usize);
        let mut w = World::new(cfg).unwrap();
        let mut inputs_gen = InputGen::new(input_seed, 10);
        let mut events = Vec::new();
        for t in 0..1500u32 {
            let mut commands = Vec::new();
            for &(at, slot, join) in &joins {
                if at == t {
                    commands.push(if join {
                        Command::Join { slot, setup: setup(slot) }
                    } else {
                        Command::Leave { slot }
                    });
                }
            }
            if t == 1400 {
                commands.push(Command::AbortRound);
            }
            let input = TickInput { inputs: inputs_gen.tick(), commands };
            events.clear();
            w.step(&input, &mut events);
            if let Err(e) = check_invariants(&w) {
                return Err(TestCaseError::fail(format!("tick {}: {e}\n{}", w.tick, w.debug_ascii())));
            }
        }
    }

    #[test]
    fn short_input_vectors_and_garbage_commands_do_not_panic(
        seed in any::<u64>(),
        lens in proptest::collection::vec(0usize..40, 50),
        slots in proptest::collection::vec(any::<u8>(), 10),
    ) {
        let mut w = World::new(config(4, seed, busy_rules())).unwrap();
        let mut events = Vec::new();
        for (i, &len) in lens.iter().enumerate() {
            let commands = if i < slots.len() {
                vec![
                    Command::Leave { slot: slots[i] },
                    Command::Join { slot: slots[i], setup: setup(slots[i]) },
                ]
            } else {
                vec![]
            };
            let input = TickInput { inputs: vec![Input(0xff); len], commands };
            w.step(&input, &mut events);
        }
    }
}

/// Perf: 20 players. Run with `cargo test -p bg-sim --test determinism -- --ignored --nocapture`.
#[test]
#[ignore]
fn perf_20_players() {
    let mut w = World::new(config(20, 5, busy_rules())).unwrap();
    let mut inputs_gen = InputGen::new(3, 20);
    let mut events = Vec::new();
    let ticks = 6000;
    let start = std::time::Instant::now();
    for _ in 0..ticks {
        let input = TickInput {
            inputs: inputs_gen.tick(),
            commands: vec![],
        };
        events.clear();
        w.step(&input, &mut events);
    }
    let per = start.elapsed() / ticks;
    println!("average step: {per:?}");
    assert!(per < std::time::Duration::from_micros(500), "{per:?}");
}
