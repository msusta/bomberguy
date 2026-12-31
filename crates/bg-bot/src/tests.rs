use super::*;
use bg_sim::{
    Event, MapSpec, MatchConfig, Mode, PlayerSetup, Rules, SUB, TickInput, World, tile_center,
};

fn rules() -> Rules {
    Rules {
        countdown_ticks: 0,
        soft_block_density: 0,
        powerup_drop_chance: 0,
        ghosts: false,
        rounds_to_win: u8::MAX,
        ..Rules::default()
    }
}

fn setup(i: u8) -> PlayerSetup {
    PlayerSetup {
        name: format!("p{i}"),
        skin: 0,
        color: i,
        team: None,
    }
}

/// Playing world on a 15x13 pillar map; player `i` placed at `spots[i]`.
fn world(rules: Rules, spots: &[(i32, i32)]) -> World {
    let n = spots.len() as u8;
    let cfg = MatchConfig {
        rules,
        mode: Mode::FreeForAll,
        map: MapSpec::Generated {
            width: 15,
            height: 13,
        },
        seed: 3,
        slot_count: n,
        players: (0..n).map(|i| (i, setup(i))).collect(),
    };
    let mut w = World::new(cfg).unwrap();
    let mut ev = Vec::new();
    while w.phase != Phase::Playing {
        w.step(&TickInput::default(), &mut ev);
    }
    for (i, &(x, y)) in spots.iter().enumerate() {
        let p = w.players[i].as_mut().unwrap();
        p.x = tile_center(x);
        p.y = tile_center(y);
    }
    w
}

/// Step with `bots` driving the given slots and the rest idle. Returns all events.
fn run(w: &mut World, bots: &mut [(u8, Bot)], ticks: u32) -> Vec<Event> {
    let mut all = Vec::new();
    let mut ev = Vec::new();
    for _ in 0..ticks {
        let mut input = TickInput {
            inputs: vec![Input::NONE; w.slot_count()],
            commands: Vec::new(),
        };
        for (slot, bot) in bots.iter_mut() {
            input.inputs[*slot as usize] = bot.decide(w, *slot);
        }
        ev.clear();
        w.step(&input, &mut ev);
        all.append(&mut ev);
    }
    all
}

#[test]
fn never_panics_and_idles_outside_play() {
    let mut bot = Bot::new(BotDifficulty::Hard, 1);
    let mut w = world(rules(), &[(1, 1), (13, 11)]);
    // Unknown / out-of-range slot.
    assert_eq!(bot.decide(&w, 7), Input::NONE);
    assert_eq!(bot.decide(&w, 255), Input::NONE);
    // Phases other than Playing.
    for phase in [
        Phase::Countdown { until: w.tick + 10 },
        Phase::RoundOver {
            outcome: bg_sim::RoundOutcome::Draw,
            until: w.tick + 10,
        },
        Phase::MatchOver {
            outcome: bg_sim::RoundOutcome::Draw,
        },
    ] {
        let mut x = w.clone();
        x.phase = phase;
        assert_eq!(bot.decide(&x, 0), Input::NONE);
    }
    // Dead and waiting players.
    for life in [LifeState::Dead, LifeState::Waiting] {
        let mut x = w.clone();
        x.players[0].as_mut().unwrap().life = life;
        assert_eq!(bot.decide(&x, 0), Input::NONE);
    }
    // Empty roster.
    let mut x = w.clone();
    x.players.iter_mut().for_each(|p| *p = None);
    assert_eq!(bot.decide(&x, 0), Input::NONE);
    // Malformed grid and out-of-bounds positions.
    let mut x = w.clone();
    x.grid.tiles.truncate(10);
    assert_eq!(bot.decide(&x, 0), Input::NONE);
    let mut x = w.clone();
    x.players[0].as_mut().unwrap().x = -5 * SUB;
    assert_eq!(bot.decide(&x, 0), Input::NONE);
    // Bombs and flames in odd places.
    let mut x = w.clone();
    x.grid.flames.iter_mut().for_each(|f| *f = 1000);
    let _ = bot.decide(&x, 0);
    w.bombs.push(bg_sim::Bomb {
        id: 999,
        owner: 1,
        kind: BombKind::Remote,
        power: 200,
        x: 1_000_000,
        y: -1_000_000,
        explode_at: u32::MAX,
        motion: BombMotion::Flying {
            dir: bg_sim::Dir::Up,
            from_x: 0,
            from_y: 0,
            to_x: -99_999,
            to_y: 99_999,
            start_tick: 0,
            land_tick: u32::MAX,
        },
        passable_for: vec![],
        from_ghost: true,
        kicked_by: None,
    });
    let _ = bot.decide(&w, 0);
    // Ghost on an enemy-less map.
    let mut x = w.clone();
    x.players[0].as_mut().unwrap().life = LifeState::Ghost {
        border_pos: 12345,
        cooldown: 0,
    };
    x.players[1] = None;
    assert_eq!(bot.decide(&x, 0), Input::NONE);
}

#[test]
fn bomb_and_action_are_released_between_presses() {
    let mut bot = Bot::new(BotDifficulty::Hard, 1);
    let mut w = world(rules(), &[(1, 1), (13, 11)]);
    let mut prev = Input::NONE;
    let mut ev = Vec::new();
    for _ in 0..600 {
        let i = bot.decide(&w, 0);
        assert!(!(i.has(Input::BOMB) && prev.has(Input::BOMB)));
        assert!(!(i.has(Input::ACTION) && prev.has(Input::ACTION)));
        prev = i;
        let mut ti = TickInput {
            inputs: vec![Input::NONE; 2],
            commands: vec![],
        };
        ti.inputs[0] = i;
        w.step(&ti, &mut ev);
    }
}

#[test]
fn hunts_a_sitting_duck_without_dying() {
    for d in [BotDifficulty::Medium, BotDifficulty::Hard] {
        let mut w = world(rules(), &[(1, 1), (13, 11)]);
        let mut bots = [(0, Bot::new(d, 5))];
        let ev = run(&mut w, &mut bots, 4000);
        let died: Vec<_> = ev
            .iter()
            .filter_map(|e| match e {
                Event::PlayerDied { player, .. } => Some(*player),
                _ => None,
            })
            .collect();
        assert_eq!(died.first(), Some(&1), "{d:?}: target dies first: {died:?}");
    }
}

#[test]
fn escapes_its_own_bombs_on_an_open_map() {
    // Two bots in an empty arena: nobody may die by their own bomb for 30 s.
    for d in [BotDifficulty::Medium, BotDifficulty::Hard] {
        let mut w = world(rules(), &[(1, 1), (13, 11)]);
        let mut bots = [(0, Bot::new(d, 1)), (1, Bot::new(d, 2))];
        let ev = run(&mut w, &mut bots, 1800);
        let placed = ev
            .iter()
            .filter(|e| matches!(e, Event::BombPlaced { .. }))
            .count();
        assert!(placed >= 4, "{d:?}: bots fight ({placed} bombs)");
        let suicides = ev
            .iter()
            .filter(|e| matches!(e, Event::PlayerDied { player, killer: Some(k) } if k == player))
            .count();
        assert_eq!(suicides, 0, "{d:?}");
    }
}

#[test]
fn walks_to_a_powerup_without_oscillating() {
    let mut w = world(rules(), &[(1, 1), (13, 11)]);
    let target = w.grid.idx(11, 7);
    w.grid.tiles[target] = Tile::Powerup(PowerupKind::FireUp);
    let mut bot = Bot::new(BotDifficulty::Medium, 3);
    let mut ev = Vec::new();
    let mut reversals = 0;
    let mut last = 0u8;
    let mut collected = None;
    for t in 0..400 {
        let i = bot.decide(&w, 0);
        let m = i.movement_only().0;
        let rev = ((m & 0b0101) << 1) | ((m & 0b1010) >> 1);
        if m != 0 && rev == last {
            reversals += 1;
        }
        if m != 0 {
            last = m;
        }
        let mut ti = TickInput {
            inputs: vec![Input::NONE; 2],
            commands: vec![],
        };
        ti.inputs[0] = i.with(Input::BOMB, false);
        ev.clear();
        w.step(&ti, &mut ev);
        if ev
            .iter()
            .any(|e| matches!(e, Event::PowerupCollected { by: 0, .. }))
        {
            collected = Some(t);
            break;
        }
    }
    // 10 + 6 tiles at 16 ticks per tile = 256 ticks plus corners.
    let t = collected.expect("powerup collected");
    assert!(t < 300, "took {t} ticks");
    assert!(reversals <= 1, "{reversals} reversals");
}

#[test]
fn ghost_rides_toward_enemy_and_throws() {
    let r = Rules {
        ghosts: true,
        ..rules()
    };
    let mut w = world(r, &[(1, 1), (7, 2), (7, 6)]);
    // Make player 0 a ghost in the bottom-left corner of the ring.
    let len = w.border_length();
    let start = len - 12 * SUB; // left side, near the bottom
    w.players[0].as_mut().unwrap().life = LifeState::Ghost {
        border_pos: start,
        cooldown: 0,
    };
    let (gx, gy) = w.ghost_position(start);
    {
        let p = w.players[0].as_mut().unwrap();
        p.x = gx;
        p.y = gy;
    }
    let mut bots = [(0, Bot::new(BotDifficulty::Hard, 9))];
    let ev = run(&mut w, &mut bots, 400);
    let thrown = ev.iter().find_map(|e| match e {
        Event::BombThrown { by: 0, dir, .. } => Some(*dir),
        _ => None,
    });
    // The enemy is 2 tiles below the top border: the ghost goes up and throws down.
    assert_eq!(thrown, Some(bg_sim::Dir::Down), "{ev:?}");
}

#[test]
fn same_seed_same_decisions() {
    let w0 = world(rules(), &[(1, 1), (13, 11), (13, 1)]);
    let play = |seed: u64| {
        let mut w = w0.clone();
        let mut bots = [
            (0, Bot::new(BotDifficulty::Easy, seed)),
            (1, Bot::new(BotDifficulty::Medium, seed)),
            (2, Bot::new(BotDifficulty::Hard, seed)),
        ];
        run(&mut w, &mut bots, 900);
        w.checksum()
    };
    assert_eq!(play(42), play(42));
}

#[test]
fn reverse_maps_directions() {
    let i = Input(Input::UP | Input::LEFT | Input::BOMB);
    assert_eq!(reverse(i), Input(Input::DOWN | Input::RIGHT | Input::BOMB));
    assert_eq!(reverse(reverse(i)), i);
}

#[test]
fn debug_view_shows_danger() {
    let mut w = world(rules(), &[(1, 1), (13, 11)]);
    let mut ev = Vec::new();
    let mut ti = TickInput {
        inputs: vec![Input::NONE; 2],
        commands: vec![],
    };
    ti.inputs[0] = Input(Input::BOMB);
    w.step(&ti, &mut ev);
    let bot = Bot::new(BotDifficulty::Medium, 1);
    let v = bot.debug_view(&w, 0);
    let row1 = v.lines().nth(2).unwrap();
    // Bomb at (1,1) with fire 2: tiles (1..=3, 1) show a countdown digit.
    assert!(row1[1..4].chars().all(|c| c.is_ascii_alphanumeric()), "{v}");
}
