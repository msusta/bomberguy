//! Unit tests per mechanic. The test world is a generated 15x13 classic map with no
//! soft blocks (pillars on even/even tiles), countdown 0 and ghosts off unless noted.

use super::*;

const U: u8 = Input::UP;
const D: u8 = Input::DOWN;
const L: u8 = Input::LEFT;
const R: u8 = Input::RIGHT;
const B: u8 = Input::BOMB;
const A: u8 = Input::ACTION;

fn test_rules() -> Rules {
    Rules {
        countdown_ticks: 0,
        soft_block_density: 0,
        powerup_drop_chance: 0,
        ghosts: false,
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

fn config(n: u8, rules: Rules) -> MatchConfig {
    MatchConfig {
        rules,
        mode: Mode::FreeForAll,
        map: MapSpec::Generated {
            width: 15,
            height: 13,
        },
        seed: 7,
        slot_count: n,
        players: (0..n).map(|i| (i, setup(i))).collect(),
    }
}

/// World in Playing phase; player i placed at a fixed spot (0 at (1,1), others at
/// the bottom-right area) so tests control positions.
fn world_with(n: u8, rules: Rules) -> World {
    let mut w = World::new(config(n, rules)).unwrap();
    while w.phase != Phase::Playing {
        tick(&mut w, &[]);
    }
    let spots = [(1, 1), (13, 11), (13, 1), (1, 11), (7, 7), (11, 9)];
    for i in 0..n as usize {
        let (x, y) = spots[i % spots.len()];
        put(&mut w, i, x, y);
    }
    w
}

fn world(n: u8) -> World {
    world_with(n, test_rules())
}

fn put(w: &mut World, id: usize, tx: i32, ty: i32) {
    let p = w.players[id].as_mut().unwrap();
    p.x = tile_center(tx);
    p.y = tile_center(ty);
}

fn pl(w: &World, id: usize) -> &Player {
    w.players[id].as_ref().unwrap()
}

fn plm(w: &mut World, id: usize) -> &mut Player {
    w.players[id].as_mut().unwrap()
}

fn tick(w: &mut World, inp: &[(usize, u8)]) -> Vec<Event> {
    let mut ti = TickInput {
        inputs: vec![Input::NONE; w.slot_count()],
        commands: vec![],
    };
    for &(i, b) in inp {
        ti.inputs[i] = Input(b);
    }
    let mut ev = Vec::new();
    w.step(&ti, &mut ev);
    ev
}

fn run(w: &mut World, inp: &[(usize, u8)], n: usize) -> Vec<Event> {
    let mut all = Vec::new();
    for _ in 0..n {
        all.extend(tick(w, inp));
    }
    all
}

fn command(w: &mut World, c: Command) -> Vec<Event> {
    let ti = TickInput {
        inputs: vec![Input::NONE; w.slot_count()],
        commands: vec![c],
    };
    let mut ev = Vec::new();
    w.step(&ti, &mut ev);
    ev
}

fn set_tile(w: &mut World, x: u8, y: u8, t: Tile) {
    let i = w.grid.idx(x, y);
    w.grid.tiles[i] = t;
}

fn add_bomb(w: &mut World, owner: u8, tx: i32, ty: i32, power: u8, explode_at: u32) -> EntityId {
    let id = w.next_entity;
    w.next_entity += 1;
    w.bombs.push(Bomb {
        id,
        owner,
        kind: BombKind::Normal,
        power,
        x: tile_center(tx),
        y: tile_center(ty),
        explode_at,
        motion: BombMotion::Still,
        passable_for: vec![],
        from_ghost: false,
        kicked_by: None,
    });
    if let Some(Some(p)) = w.players.get_mut(owner as usize) {
        p.bombs_active += 1;
    }
    id
}

fn flame(w: &World, x: u8, y: u8) -> FlameShape {
    let i = w.grid.idx(x, y);
    if w.grid.flames[i] > 0 {
        w.grid.flame_shape[i]
    } else {
        FlameShape::None
    }
}

fn c(t: i32) -> i32 {
    tile_center(t)
}

// ---------------------------------------------------------------------------
// Construction / validation
// ---------------------------------------------------------------------------

#[test]
fn new_world_auto_map_and_spawns() {
    let mut cfg = config(2, Rules::default());
    cfg.map = MapSpec::Auto;
    cfg.rules.soft_block_density = 1000;
    let w = World::new(cfg).unwrap();
    assert_eq!((w.grid.width, w.grid.height), (15, 13));
    assert!(matches!(w.phase, Phase::Countdown { until: 180 }));
    let mut tiles: Vec<(i32, i32)> = w.players.iter().flatten().map(|p| p.tile()).collect();
    tiles.sort();
    assert_eq!(
        tiles,
        vec![(1, 1), (13, 11)],
        "two players get opposite corners"
    );
    for (x, y) in tiles {
        let (x, y) = (x as u8, y as u8);
        assert_eq!(w.grid.tile(x, y), Tile::Floor);
        let nx = if x < 7 { x + 1 } else { x - 1 };
        let ny = if y < 6 { y + 1 } else { y - 1 };
        assert_eq!(w.grid.tile(nx, y), Tile::Floor);
        assert_eq!(w.grid.tile(x, ny), Tile::Floor);
    }
    // ring and pillars are hard, rest soft (density 1000)
    assert_eq!(w.grid.tile(0, 5), Tile::Hard);
    assert_eq!(w.grid.tile(4, 4), Tile::Hard);
    assert_eq!(w.grid.tile(7, 5), Tile::Soft);
    assert!(w.players.iter().flatten().all(|p| p.is_alive()));
}

#[test]
fn spawns_for_32_players_are_distinct() {
    let mut cfg = config(32, Rules::default());
    cfg.map = MapSpec::Auto;
    let w = World::new(cfg).unwrap();
    assert_eq!((w.grid.width, w.grid.height), (35, 27));
    let mut tiles: Vec<(i32, i32)> = w.players.iter().flatten().map(|p| p.tile()).collect();
    tiles.sort();
    tiles.dedup();
    assert_eq!(tiles.len(), 32);
}

#[test]
fn fixed_map_with_more_players_than_spawns() {
    let text = "name: t\n---\n#########\n#S.....S#\n#.#.#.#.#\n#.......#\n#.#.#.#.#\n#.......#\n#########\n";
    let map = MapData::parse(text).unwrap();
    let mut cfg = config(5, test_rules());
    cfg.map = MapSpec::Fixed(map);
    let w = World::new(cfg).unwrap();
    let mut tiles: Vec<(i32, i32)> = w.players.iter().flatten().map(|p| p.tile()).collect();
    tiles.sort();
    tiles.dedup();
    assert_eq!(tiles.len(), 5);
    for (x, y) in tiles {
        assert_eq!(w.grid.tile(x as u8, y as u8), Tile::Floor);
    }
}

#[test]
fn validate_rejects_bad_configs() {
    let ok = config(2, Rules::default());
    assert!(World::validate(&ok).is_ok());
    let mut c = ok.clone();
    c.slot_count = 0;
    assert!(matches!(
        World::validate(&c),
        Err(ConfigError::SlotCount(0))
    ));
    let mut c = ok.clone();
    c.slot_count = 33;
    assert!(matches!(
        World::validate(&c),
        Err(ConfigError::SlotCount(33))
    ));
    let mut c = ok.clone();
    c.players.push((1, setup(1)));
    assert!(matches!(
        World::validate(&c),
        Err(ConfigError::Player(1, _))
    ));
    let mut c = ok.clone();
    c.players.push((5, setup(5)));
    assert!(matches!(
        World::validate(&c),
        Err(ConfigError::Player(5, _))
    ));
    let mut c = ok.clone();
    c.mode = Mode::Teams { teams: 2 };
    assert!(matches!(
        World::validate(&c),
        Err(ConfigError::Player(0, _))
    ));
    let mut c = ok.clone();
    c.mode = Mode::Teams { teams: 5 };
    assert!(matches!(World::validate(&c), Err(ConfigError::Mode(_))));
    let mut c = ok.clone();
    c.map = MapSpec::Generated {
        width: 14,
        height: 13,
    };
    assert!(matches!(World::validate(&c), Err(ConfigError::Map(_))));
    let mut c = ok.clone();
    c.rules.max_speed = 5000;
    assert!(matches!(World::validate(&c), Err(ConfigError::Rules(_))));
    let mut c = ok;
    c.map = MapSpec::Fixed(MapData {
        name: String::new(),
        author: String::new(),
        width: 7,
        height: 7,
        tiles: vec![],
        spawns: vec![],
    });
    assert!(matches!(World::validate(&c), Err(ConfigError::Map(_))));
}

#[test]
fn countdown_freezes_players() {
    let mut rules = test_rules();
    rules.countdown_ticks = 10;
    let mut w = World::new(config(2, rules)).unwrap();
    let x0 = pl(&w, 0).x;
    let y0 = pl(&w, 0).y;
    let ev = run(&mut w, &[(0, R | D | B)], 9);
    assert!(ev.is_empty());
    assert_eq!((pl(&w, 0).x, pl(&w, 0).y), (x0, y0));
    assert!(w.bombs.is_empty());
    let ev = tick(&mut w, &[(0, R | D | B)]);
    assert_eq!(ev, vec![Event::RoundStarted { round: 1 }]);
    assert_eq!(w.round_start_tick, 10);
}

// ---------------------------------------------------------------------------
// Movement
// ---------------------------------------------------------------------------

#[test]
fn walks_straight_and_stops_at_walls() {
    let mut w = world(2);
    tick(&mut w, &[(0, R)]);
    assert_eq!(pl(&w, 0).x, c(1) + 64);
    assert!(pl(&w, 0).moving);
    assert_eq!(pl(&w, 0).facing, Dir::Right);
    run(&mut w, &[(0, R)], 300);
    assert_eq!(pl(&w, 0).x, c(13), "stops at the ring");
    assert_eq!(pl(&w, 0).y, c(1));
    // Pillar below (14 is ring; column 12 has a pillar at (12,2)).
    put(&mut w, 0, 12, 1);
    run(&mut w, &[(0, D)], 10);
    assert_eq!((pl(&w, 0).x, pl(&w, 0).y), (c(12), c(1)));
    assert!(!pl(&w, 0).moving);
    assert_eq!(pl(&w, 0).facing, Dir::Down);
}

#[test]
fn corner_assist_nudges_into_gap() {
    let mut w = world(2);
    plm(&mut w, 0).x = c(3) + 200;
    run(&mut w, &[(0, D)], 3);
    assert_eq!(pl(&w, 0).x, c(3) + 8);
    assert_eq!(pl(&w, 0).y, c(1));
    tick(&mut w, &[(0, D)]);
    assert_eq!(pl(&w, 0).x, c(3));
    assert_eq!(pl(&w, 0).y, c(1) + 56, "leftover movement goes forward");
}

#[test]
fn corner_assist_limit() {
    let mut w = world(2);
    plm(&mut w, 0).x = c(3) + 450;
    run(&mut w, &[(0, D)], 10);
    assert_eq!((pl(&w, 0).x, pl(&w, 0).y), (c(3) + 450, c(1)));
    // With a bigger assist the far lane is used too.
    let mut rules = test_rules();
    rules.corner_assist = 600;
    let mut w = world_with(2, rules);
    plm(&mut w, 0).x = c(4) - 450;
    tick(&mut w, &[(0, D)]);
    assert_eq!(pl(&w, 0).x, c(4) - 514, "slides toward column 3");
}

#[test]
fn open_field_aligns_to_nearest_lane() {
    let mut w = world(2);
    // Open 3x3 area around (6,6): remove the pillar.
    set_tile(&mut w, 6, 6, Tile::Floor);
    put(&mut w, 0, 5, 6);
    plm(&mut w, 0).x = c(5) + 480;
    tick(&mut w, &[(0, D)]);
    assert_eq!(
        pl(&w, 0).x,
        c(5) + 416,
        "no obstacle: nudge even beyond assist"
    );
}

#[test]
fn newest_direction_preferred_with_fallback() {
    let mut w = world(2);
    put(&mut w, 0, 2, 1);
    tick(&mut w, &[(0, R)]);
    // Down is newest but blocked by pillar (2,2): keep moving right.
    let ev = run(&mut w, &[(0, R | D)], 40);
    assert!(ev.is_empty());
    assert_eq!(pl(&w, 0).x, c(3), "turned into column 3");
    assert!(pl(&w, 0).y > c(1));
    assert_eq!(pl(&w, 0).last_dir, Some(Dir::Down));
}

#[test]
fn cannot_walk_back_onto_bomb() {
    let mut w = world(2);
    tick(&mut w, &[(0, B)]);
    assert_eq!(w.bombs.len(), 1);
    assert_eq!(w.bombs[0].passable_for, vec![0]);
    run(&mut w, &[(0, R)], 16);
    assert_eq!(pl(&w, 0).x, c(2));
    assert!(w.bombs[0].passable_for.is_empty());
    run(&mut w, &[(0, L)], 10);
    assert_eq!(pl(&w, 0).x, c(2), "bomb blocks");
}

// ---------------------------------------------------------------------------
// Bombs and flames
// ---------------------------------------------------------------------------

#[test]
fn bomb_is_placed_before_movement() {
    for (dir, start, next) in [
        (R, (c(3) + SUB / 2 - 10, c(1)), (4, 1)),
        (L, (c(3) - SUB / 2 + 10, c(1)), (2, 1)),
        (D, (c(1), c(3) + SUB / 2 - 10), (1, 4)),
    ] {
        let mut w = world(2);
        let p = plm(&mut w, 0);
        (p.x, p.y) = start;
        let ev = tick(&mut w, &[(0, dir | B)]);
        assert!(
            ev.iter()
                .any(|e| matches!(e, Event::BombPlaced { owner: 0, .. }))
        );
        assert_eq!(
            w.bombs[0].tile(),
            (to_tile(start.0), to_tile(start.1)),
            "bomb on the start tile"
        );
        assert_eq!(pl(&w, 0).tile(), next, "player still moved this tick");
        assert!(pl(&w, 0).moving);
        // Walking on away from the fresh bomb works.
        run(&mut w, &[(0, dir)], 10);
        assert_ne!(pl(&w, 0).tile(), (to_tile(start.0), to_tile(start.1)));
    }
}

#[test]
fn punch_uses_facing_at_start_of_tick() {
    let mut w = world(2);
    plm(&mut w, 0).can_punch = true;
    put(&mut w, 0, 3, 1);
    let t = w.tick + 500;
    add_bomb(&mut w, 1, 4, 1, 1, t);
    plm(&mut w, 0).facing = Dir::Down;
    // Pressing a new direction and ACTION together acts on the old facing.
    let ev = tick(&mut w, &[(0, R | A)]);
    assert!(!ev.iter().any(|e| matches!(e, Event::BombPunched { .. })));
    assert_eq!(pl(&w, 0).facing, Dir::Right);
    tick(&mut w, &[(0, R)]);
    let ev = tick(&mut w, &[(0, R | A)]);
    assert!(ev.iter().any(|e| matches!(
        e,
        Event::BombPunched {
            by: 0,
            dir: Dir::Right,
            ..
        }
    )));
}

#[test]
fn placement_limits() {
    let mut w = world(2);
    let ev = tick(&mut w, &[(0, B)]);
    assert!(matches!(
        ev[0],
        Event::BombPlaced {
            owner: 0,
            x: 1,
            y: 1,
            ..
        }
    ));
    assert_eq!(pl(&w, 0).bombs_active, 1);
    tick(&mut w, &[]);
    tick(&mut w, &[(0, B)]);
    assert_eq!(w.bombs.len(), 1, "one bomb per tile / cap");
    run(&mut w, &[(0, R)], 16);
    tick(&mut w, &[(0, B)]);
    assert_eq!(w.bombs.len(), 1, "cap 1");
    plm(&mut w, 0).bomb_cap = 2;
    tick(&mut w, &[]);
    tick(&mut w, &[(0, B)]);
    assert_eq!(w.bombs.len(), 2);
    assert_eq!(w.bombs[0].explode_at, 2 + 150);
    assert_eq!(w.bombs[1].power, 2);
}

#[test]
fn bomb_fuse_and_flame_shape() {
    let mut w = world(2);
    let t = w.tick + 1;
    add_bomb(&mut w, 0, 5, 5, 2, t);
    plm(&mut w, 0).bombs_active = 1;
    let ev = tick(&mut w, &[]);
    let Event::BombExploded { tiles, .. } = &ev[0] else {
        panic!("{ev:?}")
    };
    assert_eq!(tiles.len(), 9);
    use FlameShape::*;
    assert_eq!(flame(&w, 5, 5), Center);
    assert_eq!(flame(&w, 5, 4), Vertical);
    assert_eq!(flame(&w, 5, 3), EndUp);
    assert_eq!(flame(&w, 5, 7), EndDown);
    assert_eq!(flame(&w, 4, 5), Horizontal);
    assert_eq!(flame(&w, 3, 5), EndLeft);
    assert_eq!(flame(&w, 7, 5), EndRight);
    assert_eq!(flame(&w, 8, 5), None);
    assert!(w.bombs.is_empty());
    assert_eq!(pl(&w, 0).bombs_active, 0);
    // Flames linger flame_ticks then vanish.
    run(&mut w, &[], 29);
    assert_eq!(flame(&w, 5, 5), Center);
    tick(&mut w, &[]);
    assert_eq!(flame(&w, 5, 5), None);
    assert_eq!(w.grid.flame_owner[w.grid.idx(5, 5)], Option::None);
}

#[test]
fn hard_blocks_stop_flames() {
    let mut w = world(2);
    let t = w.tick + 1;
    add_bomb(&mut w, 0, 4, 5, 3, t);
    tick(&mut w, &[]);
    assert_eq!(flame(&w, 4, 4), FlameShape::None);
    assert_eq!(flame(&w, 4, 6), FlameShape::None);
    assert_eq!(flame(&w, 7, 5), FlameShape::EndRight);
    assert_eq!(flame(&w, 1, 5), FlameShape::EndLeft);
    assert_eq!(flame(&w, 0, 5), FlameShape::None);
}

#[test]
fn soft_block_is_destroyed_and_stops_flame() {
    let mut w = world(2);
    set_tile(&mut w, 7, 5, Tile::Soft);
    set_tile(&mut w, 9, 5, Tile::Soft);
    let t = w.tick + 1;
    add_bomb(&mut w, 0, 5, 5, 6, t);
    let ev = tick(&mut w, &[]);
    assert!(ev.contains(&Event::SoftBlockDestroyed { x: 7, y: 5 }));
    assert_eq!(w.grid.tile(7, 5), Tile::Floor);
    assert_eq!(w.grid.tile(9, 5), Tile::Soft);
    assert_eq!(flame(&w, 7, 5), FlameShape::EndRight);
    assert_eq!(flame(&w, 8, 5), FlameShape::None);
}

#[test]
fn chain_reaction_same_tick() {
    let mut w = world(2);
    let t = w.tick + 1;
    add_bomb(&mut w, 0, 5, 5, 2, t);
    add_bomb(&mut w, 1, 7, 5, 2, t + 100);
    add_bomb(&mut w, 1, 9, 5, 1, t + 100);
    let ev = tick(&mut w, &[]);
    let n = ev
        .iter()
        .filter(|e| matches!(e, Event::BombExploded { .. }))
        .count();
    assert_eq!(n, 3);
    assert!(w.bombs.is_empty());
    assert_eq!(flame(&w, 10, 5), FlameShape::EndRight);
    assert_eq!(flame(&w, 7, 5), FlameShape::Center);
    assert_eq!(flame(&w, 6, 5), FlameShape::Horizontal);
    assert_eq!(pl(&w, 1).bombs_active, 0);
}

#[test]
fn soft_block_hit_twice_in_one_tick_still_stops_both() {
    let mut w = world(2);
    set_tile(&mut w, 7, 5, Tile::Soft);
    let t = w.tick + 1;
    add_bomb(&mut w, 0, 5, 5, 4, t);
    add_bomb(&mut w, 0, 7, 3, 3, t);
    tick(&mut w, &[]);
    assert_eq!(flame(&w, 8, 5), FlameShape::None);
    assert_eq!(flame(&w, 7, 6), FlameShape::None);
    assert_eq!(flame(&w, 7, 4), FlameShape::Vertical);
}

#[test]
fn bomb_detonates_when_entering_lingering_flame() {
    let mut w = world(2);
    let t = w.tick + 1;
    add_bomb(&mut w, 1, 9, 5, 1, t);
    tick(&mut w, &[]);
    assert_eq!(flame(&w, 9, 5), FlameShape::Center);
    let t = w.tick + 500;
    add_bomb(&mut w, 1, 9, 5, 1, t);
    let ev = tick(&mut w, &[]);
    assert!(ev.iter().any(|e| matches!(e, Event::BombExploded { .. })));
}

#[test]
fn deaths_credit_and_round_end() {
    let mut w = world(2);
    put(&mut w, 1, 5, 5);
    let t = w.tick + 1;
    add_bomb(&mut w, 0, 5, 6, 1, t);
    let ev = tick(&mut w, &[]);
    assert!(ev.contains(&Event::PlayerDied {
        player: 1,
        killer: Some(0)
    }));
    assert!(ev.contains(&Event::RoundEnded {
        round: 1,
        outcome: RoundOutcome::Winner(0)
    }));
    assert_eq!(w.stats[0].kills, 1);
    assert_eq!(w.stats[1].deaths, 1);
    assert_eq!(w.stats[0].round_wins, 1);
    assert_eq!(w.scores, vec![1, 0]);
    assert_eq!(pl(&w, 1).life, LifeState::Dead);
    assert!(matches!(w.phase, Phase::RoundOver { .. }));
}

#[test]
fn suicide_and_draw() {
    let mut w = world(2);
    put(&mut w, 1, 3, 1);
    let t = w.tick + 1;
    add_bomb(&mut w, 0, 2, 1, 1, t);
    let ev = tick(&mut w, &[]);
    assert!(ev.contains(&Event::PlayerDied {
        player: 0,
        killer: Some(0)
    }));
    assert_eq!(w.stats[0].suicides, 1);
    assert_eq!(w.stats[0].kills, 1);
    assert_eq!(w.stats[1].kills, 0);
    assert!(ev.contains(&Event::RoundEnded {
        round: 1,
        outcome: RoundOutcome::Draw
    }));
    assert_eq!(w.scores, vec![0, 0]);
}

fn owner_at(w: &World, x: u8, y: u8) -> Option<PlayerId> {
    w.grid.flame_owner[w.grid.idx(x, y)].map(|o| o.player)
}

#[test]
fn chained_bomb_kills_its_owner_credited_to_trigger() {
    let mut w = world(3);
    put(&mut w, 0, 1, 11);
    put(&mut w, 1, 7, 3); // only in reach of B's own bomb
    let t = w.tick + 1;
    add_bomb(&mut w, 0, 5, 5, 2, t);
    add_bomb(&mut w, 1, 7, 5, 2, t + 100);
    let ev = tick(&mut w, &[]);
    assert!(ev.contains(&Event::PlayerDied {
        player: 1,
        killer: Some(0)
    }));
    assert_eq!(w.stats[0].kills, 1);
    assert_eq!(w.stats[1].suicides, 0);
    assert_eq!(owner_at(&w, 9, 5), Some(0), "chained flames credited to A");
    assert_eq!(owner_at(&w, 7, 3), Some(0));
    // The event still names the bomb's real owner.
    assert!(ev.iter().any(|e| matches!(
        e,
        Event::BombExploded {
            owner: 1,
            x: 7,
            y: 5,
            ..
        }
    )));
}

#[test]
fn own_chain_is_suicide() {
    let mut w = world(3);
    put(&mut w, 0, 9, 5); // only in reach of B's chained bomb
    let t = w.tick + 1;
    add_bomb(&mut w, 0, 5, 5, 2, t);
    add_bomb(&mut w, 1, 7, 5, 2, t + 100);
    let ev = tick(&mut w, &[]);
    assert!(ev.contains(&Event::PlayerDied {
        player: 0,
        killer: Some(0)
    }));
    assert_eq!(w.stats[0].suicides, 1);
    assert_eq!(w.stats[1].kills, 0);
}

#[test]
fn independent_same_tick_explosions_first_flame_keeps_credit() {
    for first in [0u8, 1] {
        let mut w = world(3);
        put(&mut w, 0, 1, 11);
        put(&mut w, 1, 13, 11);
        put(&mut w, 2, 7, 5); // where both blasts overlap
        let t = w.tick + 1;
        let (a, b) = if first == 0 { (5, 9) } else { (9, 5) };
        add_bomb(&mut w, first, a, 5, 2, t);
        add_bomb(&mut w, 1 - first, b, 5, 2, t);
        let ev = tick(&mut w, &[]);
        assert!(ev.contains(&Event::PlayerDied {
            player: 2,
            killer: Some(first)
        }));
        assert_eq!(w.stats[first as usize].kills, 1);
        assert_eq!(w.stats[1 - first as usize].kills, 0);
    }
}

#[test]
fn later_flame_overwrites_and_lingering_flame_trigger_gets_credit() {
    let mut w = world(3);
    put(&mut w, 0, 1, 11);
    put(&mut w, 1, 13, 11);
    let t = w.tick + 1;
    add_bomb(&mut w, 0, 5, 5, 1, t);
    tick(&mut w, &[]);
    assert_eq!(owner_at(&w, 6, 5), Some(0));
    // B's fresh flame over A's lingering one takes credit.
    let t = w.tick + 1;
    add_bomb(&mut w, 1, 7, 5, 1, t);
    tick(&mut w, &[]);
    assert_eq!(owner_at(&w, 6, 5), Some(1));
    assert_eq!(owner_at(&w, 5, 5), Some(0));
    // A bomb dropped into A's lingering flame is credited to A, wherever it reaches.
    put(&mut w, 2, 5, 3);
    let t = w.tick + 500;
    add_bomb(&mut w, 1, 5, 5, 2, t);
    let ev = tick(&mut w, &[]);
    assert!(ev.contains(&Event::PlayerDied {
        player: 2,
        killer: Some(0)
    }));
}

#[test]
fn remote_detonation_chain_credits_remote_owner() {
    let mut w = world(3);
    put(&mut w, 0, 1, 11);
    put(&mut w, 2, 9, 5);
    plm(&mut w, 0).has_remote = true;
    let rb = add_bomb(&mut w, 0, 5, 5, 2, u32::MAX);
    w.bombs.iter_mut().find(|b| b.id == rb).unwrap().kind = BombKind::Remote;
    let t = w.tick + 500;
    add_bomb(&mut w, 1, 7, 5, 2, t);
    let ev = tick(&mut w, &[(0, A)]);
    assert!(ev.contains(&Event::PlayerDied {
        player: 2,
        killer: Some(0)
    }));
}

#[test]
fn ghost_chain_keeps_ghost_credit() {
    let mut w = world_with(3, ghost_rules());
    plm(&mut w, 2).life = LifeState::Ghost {
        border_pos: 0,
        cooldown: 100,
    };
    put(&mut w, 0, 1, 11);
    put(&mut w, 1, 9, 5); // reached only by the chained bomb of player 0
    let t = w.tick + 1;
    add_bomb(&mut w, 2, 5, 5, 2, t);
    w.bombs[0].from_ghost = true;
    add_bomb(&mut w, 0, 7, 5, 2, t + 100);
    let ev = tick(&mut w, &[]);
    assert!(ev.contains(&Event::PlayerDied {
        player: 1,
        killer: Some(2)
    }));
    assert!(ev.contains(&Event::GhostRevived { player: 2 }));
}

#[test]
fn round_and_match_flow() {
    let mut rules = test_rules();
    rules.rounds_to_win = 2;
    rules.round_over_ticks = 10;
    rules.countdown_ticks = 5;
    let mut w = world_with(2, rules);
    for round in 1..=2u16 {
        put(&mut w, 1, 5, 5);
        let t = w.tick + 1;
        add_bomb(&mut w, 0, 5, 6, 1, t);
        put(&mut w, 0, 1, 1);
        let ev = tick(&mut w, &[]);
        assert!(ev.contains(&Event::RoundEnded {
            round,
            outcome: RoundOutcome::Winner(0)
        }));
        let ev = run(&mut w, &[], 9);
        assert!(ev.is_empty());
        let ev = tick(&mut w, &[]);
        if round == 1 {
            let until = w.tick + 5;
            assert_eq!(ev, vec![Event::CountdownStarted { round: 2, until }]);
            assert!(pl(&w, 1).is_alive());
            assert!(w.grid.flames.iter().all(|&f| f == 0));
            let ev = run(&mut w, &[], 5);
            assert_eq!(ev, vec![Event::RoundStarted { round: 2 }]);
        } else {
            assert_eq!(
                ev,
                vec![Event::MatchEnded {
                    outcome: RoundOutcome::Winner(0)
                }]
            );
            assert!(w.is_match_over());
            assert!(run(&mut w, &[(0, B)], 10).is_empty());
        }
    }
}

#[test]
fn time_limit_without_sudden_death_is_draw() {
    let mut rules = test_rules();
    rules.round_time_ticks = 20;
    rules.sudden_death = false;
    let mut w = world_with(2, rules);
    let ev = run(&mut w, &[], 20);
    assert!(ev.contains(&Event::RoundEnded {
        round: 1,
        outcome: RoundOutcome::Draw
    }));
}

// ---------------------------------------------------------------------------
// Powerups
// ---------------------------------------------------------------------------

#[test]
fn soft_block_drops_weighted_powerup_and_flames_burn_it() {
    let mut rules = test_rules();
    rules.powerup_drop_chance = 1000;
    rules.powerups = PowerupWeights {
        bomb_up: 0,
        fire_up: 1,
        speed_up: 0,
        kick: 0,
        punch: 0,
        glove: 0,
        remote: 0,
        line_bomb: 0,
        pierce: 0,
        full_fire: 0,
        skull: 0,
    };
    let mut w = world_with(2, rules);
    set_tile(&mut w, 7, 5, Tile::Soft);
    let t = w.tick + 1;
    add_bomb(&mut w, 0, 5, 5, 2, t);
    let ev = tick(&mut w, &[]);
    assert!(ev.contains(&Event::PowerupRevealed {
        kind: PowerupKind::FireUp,
        x: 7,
        y: 5
    }));
    // The revealing flame does not burn it.
    run(&mut w, &[], 40);
    assert_eq!(w.grid.tile(7, 5), Tile::Powerup(PowerupKind::FireUp));
    let t = w.tick + 1;
    add_bomb(&mut w, 0, 5, 5, 4, t);
    let ev = tick(&mut w, &[]);
    assert!(ev.contains(&Event::PowerupBurned {
        kind: PowerupKind::FireUp,
        x: 7,
        y: 5
    }));
    assert_eq!(w.grid.tile(7, 5), Tile::Floor);
    assert_eq!(flame(&w, 8, 5), FlameShape::None, "powerup stops the flame");
}

#[test]
fn all_drops_disabled_gives_nothing() {
    let mut rules = test_rules();
    rules.powerup_drop_chance = 1000;
    rules.powerups = PowerupWeights {
        bomb_up: 0,
        fire_up: 0,
        speed_up: 0,
        kick: 0,
        punch: 0,
        glove: 0,
        remote: 0,
        line_bomb: 0,
        pierce: 0,
        full_fire: 0,
        skull: 0,
    };
    let mut w = world_with(2, rules);
    set_tile(&mut w, 7, 5, Tile::Soft);
    let t = w.tick + 1;
    add_bomb(&mut w, 0, 5, 5, 2, t);
    tick(&mut w, &[]);
    assert_eq!(w.grid.tile(7, 5), Tile::Floor);
}

#[test]
fn each_powerup_effect() {
    use PowerupKind::*;
    for kind in [
        BombUp, FireUp, SpeedUp, Kick, Punch, Glove, Remote, LineBomb, Pierce, FullFire, Skull,
    ] {
        let mut w = world(2);
        set_tile(&mut w, 2, 1, Tile::Powerup(kind));
        let mut ev = Vec::new();
        for _ in 0..12 {
            ev.extend(tick(&mut w, &[(0, R)]));
        }
        assert!(
            ev.contains(&Event::PowerupCollected { kind, by: 0 }),
            "{kind:?}"
        );
        assert_eq!(w.grid.tile(2, 1), Tile::Floor);
        let p = pl(&w, 0);
        let r = Rules::default();
        match kind {
            BombUp => assert_eq!(p.bomb_cap, 2),
            FireUp => assert_eq!(p.fire, 3),
            SpeedUp => assert_eq!(p.speed, r.base_speed + r.speed_step),
            Kick => assert!(p.can_kick),
            Punch => assert!(p.can_punch),
            Glove => assert!(p.has_glove),
            Remote => assert!(p.has_remote),
            LineBomb => assert!(p.has_line_bomb),
            Pierce => assert!(p.has_pierce),
            FullFire => assert_eq!(p.fire, r.max_fire),
            Skull => {
                assert!(p.curse.is_some());
                assert!(
                    ev.iter()
                        .any(|e| matches!(e, Event::CurseApplied { player: 0, .. }))
                );
            }
        }
    }
}

#[test]
fn powerup_caps() {
    let mut w = world(2);
    for _ in 0..20 {
        players::apply_powerup(&mut w, 0, PowerupKind::BombUp, &mut vec![]);
        players::apply_powerup(&mut w, 0, PowerupKind::FireUp, &mut vec![]);
        players::apply_powerup(&mut w, 0, PowerupKind::SpeedUp, &mut vec![]);
    }
    let r = Rules::default();
    let p = pl(&w, 0);
    assert_eq!(
        (p.bomb_cap, p.fire, p.speed),
        (r.max_bombs, r.max_fire, r.max_speed)
    );
    players::apply_powerup(&mut w, 0, PowerupKind::Remote, &mut vec![]);
    players::apply_powerup(&mut w, 0, PowerupKind::Pierce, &mut vec![]);
    assert!(pl(&w, 0).has_pierce && !pl(&w, 0).has_remote, "exclusive");
}

#[test]
fn kick_slides_until_blocked() {
    let mut w = world(2);
    plm(&mut w, 0).can_kick = true;
    let t = w.tick + 1000;
    add_bomb(&mut w, 1, 3, 1, 2, t);
    let ev = run(&mut w, &[(0, R)], 17);
    assert!(ev.contains(&Event::BombKicked {
        bomb: w.bombs[0].id,
        by: 0,
        dir: Dir::Right
    }));
    assert_eq!(pl(&w, 0).x, c(2));
    let ev = run(&mut w, &[], 100);
    assert!(ev.iter().any(|e| matches!(e, Event::BombStopped { .. })));
    assert_eq!(w.bombs[0].motion, BombMotion::Still);
    assert_eq!((w.bombs[0].x, w.bombs[0].y), (c(13), c(1)));
}

#[test]
fn kicked_bomb_stops_at_player_and_on_action() {
    let mut w = world(2);
    plm(&mut w, 0).can_kick = true;
    put(&mut w, 1, 9, 1);
    let t = w.tick + 1000;
    add_bomb(&mut w, 0, 3, 1, 2, t);
    run(&mut w, &[(0, R)], 17);
    run(&mut w, &[], 60);
    assert_eq!(w.bombs[0].tile(), (8, 1));
    assert_eq!(w.bombs[0].motion, BombMotion::Still);
    // Kick it back left, then stop it with ACTION.
    put(&mut w, 1, 13, 11);
    put(&mut w, 0, 9, 1);
    let ev = run(&mut w, &[(0, L)], 2);
    assert!(ev.iter().any(|e| matches!(e, Event::BombKicked { .. })));
    run(&mut w, &[], 3);
    let ev = tick(&mut w, &[(0, A)]);
    assert!(ev.iter().any(|e| matches!(e, Event::BombStopped { .. })));
    let b = &w.bombs[0];
    assert_eq!(b.motion, BombMotion::Still);
    assert_eq!(b.x, c(b.tile().0));
    assert!(b.tile().0 < 8);
}

#[test]
fn kick_needs_power() {
    let mut w = world(2);
    let t = w.tick + 1000;
    add_bomb(&mut w, 1, 3, 1, 2, t);
    run(&mut w, &[(0, R)], 30);
    assert_eq!(w.bombs[0].motion, BombMotion::Still);
    assert_eq!(pl(&w, 0).x, c(2));
}

#[test]
fn punch_flies_and_lands() {
    let mut w = world(2);
    plm(&mut w, 0).can_punch = true;
    plm(&mut w, 0).facing = Dir::Right;
    let t = w.tick + 1000;
    let id = add_bomb(&mut w, 1, 2, 1, 2, t);
    let ev = tick(&mut w, &[(0, A)]);
    assert!(ev.contains(&Event::BombPunched {
        bomb: id,
        by: 0,
        dir: Dir::Right
    }));
    assert!(matches!(w.bombs[0].motion, BombMotion::Flying { .. }));
    assert!(!w.bombs[0].on_ground());
    let ev = run(&mut w, &[], 24);
    assert!(ev.contains(&Event::BombLanded {
        bomb: id,
        x: 5,
        y: 1
    }));
    assert_eq!(w.bombs[0].motion, BombMotion::Still);
}

#[test]
fn punch_wraps_around_edges() {
    let mut w = world(2);
    put(&mut w, 0, 11, 1);
    plm(&mut w, 0).can_punch = true;
    plm(&mut w, 0).facing = Dir::Right;
    let t = w.tick + 1000;
    let id = add_bomb(&mut w, 1, 12, 1, 2, t);
    tick(&mut w, &[(0, A)]);
    let ev = run(&mut w, &[], 60);
    assert!(ev.contains(&Event::BombBounced {
        bomb: id,
        x: 0,
        y: 1
    }));
    assert!(ev.contains(&Event::BombLanded {
        bomb: id,
        x: 1,
        y: 1
    }));
    let b = &w.bombs[0];
    assert!(b.x >= 0 && b.x < 15 * SUB);
}

#[test]
fn thrown_bomb_bounces_on_blocks_and_stuns_players() {
    let mut w = world(2);
    plm(&mut w, 0).can_punch = true;
    plm(&mut w, 0).facing = Dir::Down;
    set_tile(&mut w, 1, 5, Tile::Soft);
    let t = w.tick + 1000;
    let id = add_bomb(&mut w, 1, 1, 2, 2, t);
    tick(&mut w, &[(0, A)]);
    let ev = run(&mut w, &[], 60);
    assert!(ev.contains(&Event::BombBounced {
        bomb: id,
        x: 1,
        y: 5
    }));
    assert!(ev.contains(&Event::BombLanded {
        bomb: id,
        x: 1,
        y: 6
    }));

    let mut w = world(2);
    plm(&mut w, 0).can_punch = true;
    plm(&mut w, 0).facing = Dir::Right;
    put(&mut w, 1, 5, 1);
    let t = w.tick + 1000;
    let id = add_bomb(&mut w, 0, 2, 1, 2, t);
    tick(&mut w, &[(0, A)]);
    let ev = run(&mut w, &[], 24);
    assert!(ev.contains(&Event::PlayerStunned { player: 1 }));
    let x1 = pl(&w, 1).x;
    let ev = run(&mut w, &[(1, L)], 30);
    assert_eq!(pl(&w, 1).x, x1, "stunned players can't move");
    assert!(ev.contains(&Event::BombLanded {
        bomb: id,
        x: 6,
        y: 1
    }));
    run(&mut w, &[(1, L)], 40);
    assert!(pl(&w, 1).x < x1, "stun wears off");
}

#[test]
fn glove_pick_up_and_throw() {
    let mut w = world(2);
    plm(&mut w, 0).has_glove = true;
    tick(&mut w, &[(0, B)]);
    tick(&mut w, &[]);
    let ev = tick(&mut w, &[(0, B)]);
    let id = w.bombs[0].id;
    assert!(ev.contains(&Event::BombPickedUp { bomb: id, by: 0 }));
    assert_eq!(pl(&w, 0).carrying, Some(id));
    assert!(matches!(w.bombs[0].motion, BombMotion::Carried { by: 0 }));
    tick(&mut w, &[(0, B | R)]);
    assert_eq!(w.bombs[0].x, pl(&w, 0).x, "carried bomb follows");
    let ev = tick(&mut w, &[]);
    assert!(ev.contains(&Event::BombThrown {
        bomb: id,
        by: 0,
        dir: Dir::Right
    }));
    assert_eq!(pl(&w, 0).carrying, None);
    let ev = run(&mut w, &[], 30);
    assert!(ev.contains(&Event::BombLanded {
        bomb: id,
        x: 4,
        y: 1
    }));
    assert_eq!(pl(&w, 0).bombs_active, 1);
}

#[test]
fn glove_hold_picks_up() {
    let mut w = world(2);
    plm(&mut w, 0).has_glove = true;
    plm(&mut w, 0).has_line_bomb = true;
    run(&mut w, &[(0, B)], 14);
    assert_eq!(pl(&w, 0).carrying, None);
    tick(&mut w, &[(0, B)]);
    assert!(pl(&w, 0).carrying.is_some());
}

#[test]
fn carried_bomb_fuse_is_paused() {
    let mut w = world(2);
    plm(&mut w, 0).has_glove = true;
    tick(&mut w, &[(0, B)]);
    tick(&mut w, &[]);
    tick(&mut w, &[(0, B)]);
    let at = w.bombs[0].explode_at;
    run(&mut w, &[(0, B)], 300);
    assert_eq!(w.bombs[0].explode_at, at + 300);
}

#[test]
fn remote_bombs_wait_for_action() {
    let mut w = world(2);
    plm(&mut w, 0).has_remote = true;
    tick(&mut w, &[(0, B)]);
    assert_eq!(w.bombs[0].kind, BombKind::Remote);
    run(&mut w, &[(0, R)], 16);
    run(&mut w, &[], 300);
    assert_eq!(w.bombs.len(), 1);
    let ev = tick(&mut w, &[(0, A)]);
    assert!(ev.iter().any(|e| matches!(e, Event::BombExploded { .. })));
    assert!(w.bombs.is_empty());
}

#[test]
fn line_bomb_places_remaining_bombs() {
    let mut w = world(2);
    plm(&mut w, 0).has_line_bomb = true;
    plm(&mut w, 0).bomb_cap = 4;
    plm(&mut w, 0).facing = Dir::Right;
    tick(&mut w, &[(0, B)]);
    tick(&mut w, &[]);
    tick(&mut w, &[(0, B)]);
    let mut tiles: Vec<(i32, i32)> = w.bombs.iter().map(|b| b.tile()).collect();
    tiles.sort();
    assert_eq!(tiles, vec![(1, 1), (2, 1), (3, 1), (4, 1)]);
    assert_eq!(pl(&w, 0).bombs_active, 4);
}

#[test]
fn line_bomb_stops_at_obstacles() {
    let mut w = world(2);
    plm(&mut w, 0).has_line_bomb = true;
    plm(&mut w, 0).bomb_cap = 8;
    plm(&mut w, 0).facing = Dir::Right;
    set_tile(&mut w, 4, 1, Tile::Soft);
    tick(&mut w, &[(0, B)]);
    tick(&mut w, &[]);
    tick(&mut w, &[(0, B)]);
    assert_eq!(w.bombs.len(), 3);
}

#[test]
fn pierce_bomb_passes_soft_blocks() {
    let mut w = world(2);
    plm(&mut w, 0).has_pierce = true;
    plm(&mut w, 0).fire = 3;
    put(&mut w, 0, 5, 5);
    set_tile(&mut w, 6, 5, Tile::Soft);
    set_tile(&mut w, 7, 5, Tile::Soft);
    tick(&mut w, &[(0, B)]);
    assert_eq!(w.bombs[0].kind, BombKind::Pierce);
    run(&mut w, &[(0, U)], 40);
    run(&mut w, &[], 110);
    assert_eq!(w.grid.tile(6, 5), Tile::Floor);
    assert_eq!(w.grid.tile(7, 5), Tile::Floor);
    assert_eq!(flame(&w, 8, 5), FlameShape::EndRight);
}

// ---------------------------------------------------------------------------
// Curses
// ---------------------------------------------------------------------------

fn curse(w: &mut World, id: usize, c: Curse) {
    let until = w.tick + 600;
    plm(w, id).curse = Some((c, until));
}

#[test]
fn curse_reverse_slow_fast() {
    let mut w = world(2);
    put(&mut w, 0, 5, 1);
    curse(&mut w, 0, Curse::Reverse);
    tick(&mut w, &[(0, R)]);
    assert_eq!(pl(&w, 0).x, c(5) - 64);
    curse(&mut w, 0, Curse::Slow);
    tick(&mut w, &[(0, R)]);
    assert_eq!(pl(&w, 0).x, c(5) - 32);
    curse(&mut w, 0, Curse::Fast);
    tick(&mut w, &[(0, R)]);
    assert_eq!(pl(&w, 0).x, c(5) + 168);
}

#[test]
fn curse_bomb_effects() {
    let mut w = world(2);
    curse(&mut w, 0, Curse::NoBomb);
    tick(&mut w, &[(0, B)]);
    assert!(w.bombs.is_empty());
    curse(&mut w, 0, Curse::Diarrhea);
    tick(&mut w, &[]);
    assert_eq!(w.bombs.len(), 1, "diarrhea drops without input");
    w.bombs.clear();
    plm(&mut w, 0).bombs_active = 0;
    curse(&mut w, 0, Curse::ShortFuse);
    tick(&mut w, &[(0, B)]);
    assert_eq!(w.bombs[0].explode_at, w.tick + 60);
    w.bombs.clear();
    plm(&mut w, 0).bombs_active = 0;
    plm(&mut w, 0).fire = 5;
    curse(&mut w, 0, Curse::SmallFire);
    tick(&mut w, &[]);
    tick(&mut w, &[(0, B)]);
    assert_eq!(w.bombs[0].power, 1);
}

#[test]
fn curse_expires() {
    let mut w = world(2);
    let until = w.tick + 3;
    plm(&mut w, 0).curse = Some((Curse::Slow, until));
    assert!(run(&mut w, &[], 2).is_empty());
    let ev = tick(&mut w, &[]);
    assert_eq!(ev, vec![Event::CurseEnded { player: 0 }]);
    assert_eq!(pl(&w, 0).curse, None);
}

#[test]
fn curse_spreads_on_contact() {
    let mut w = world(2);
    put(&mut w, 1, 1, 1);
    plm(&mut w, 1).x += 500;
    curse(&mut w, 0, Curse::Slow);
    let ev = tick(&mut w, &[]);
    assert_eq!(
        ev,
        vec![Event::CurseTransferred {
            from: 0,
            to: 1,
            curse: Curse::Slow
        }]
    );
    assert_eq!(pl(&w, 1).curse_kind(), Some(Curse::Slow));
    assert_eq!(pl(&w, 0).curse_kind(), Some(Curse::Slow), "both have it");
    assert!(tick(&mut w, &[]).is_empty());
}

#[test]
fn swap_curse_swaps_positions_once() {
    let mut w = world(2);
    put(&mut w, 0, 3, 1);
    put(&mut w, 1, 3, 1);
    plm(&mut w, 1).x += 600;
    curse(&mut w, 0, Curse::Swap);
    let ev = tick(&mut w, &[]);
    assert!(ev.contains(&Event::PlayersSwapped { a: 0, b: 1 }));
    assert_eq!(pl(&w, 0).x, c(3) + 600);
    assert_eq!(pl(&w, 1).x, c(3));
    assert_eq!(pl(&w, 0).curse, None);
    assert!(tick(&mut w, &[]).is_empty());
}

// ---------------------------------------------------------------------------
// Teams, commands
// ---------------------------------------------------------------------------

fn team_world(ff: bool) -> World {
    let mut rules = test_rules();
    rules.friendly_fire = ff;
    let mut cfg = config(4, rules);
    cfg.mode = Mode::Teams { teams: 2 };
    for (i, (_, s)) in cfg.players.iter_mut().enumerate() {
        s.team = Some(i as u8 / 2);
    }
    let mut w = World::new(cfg).unwrap();
    tick(&mut w, &[]);
    for (i, (x, y)) in [(1, 1), (13, 1), (1, 11), (13, 11)].into_iter().enumerate() {
        put(&mut w, i, x, y);
    }
    w
}

#[test]
fn team_round_win() {
    let mut w = team_world(true);
    put(&mut w, 2, 5, 5);
    put(&mut w, 3, 7, 5);
    let t = w.tick + 1;
    add_bomb(&mut w, 0, 6, 5, 1, t);
    let ev = tick(&mut w, &[]);
    assert!(ev.contains(&Event::RoundEnded {
        round: 1,
        outcome: RoundOutcome::TeamWinner(0)
    }));
    assert_eq!(w.team_scores, vec![1, 0]);
    assert_eq!(w.stats[0].round_wins, 1);
    assert_eq!(w.stats[1].round_wins, 1);
    assert_eq!(w.stats[0].kills, 2);
}

#[test]
fn friendly_fire_off_protects_teammates_not_self() {
    let mut w = team_world(false);
    put(&mut w, 1, 5, 5);
    put(&mut w, 0, 5, 7);
    put(&mut w, 2, 7, 5);
    let t = w.tick + 1;
    add_bomb(&mut w, 0, 5, 6, 1, t);
    tick(&mut w, &[]);
    assert!(pl(&w, 1).is_alive(), "teammate survives");
    assert!(!pl(&w, 0).is_alive(), "own bomb still kills");
    let mut w = team_world(true);
    put(&mut w, 1, 5, 5);
    let t = w.tick + 1;
    add_bomb(&mut w, 0, 5, 6, 1, t);
    tick(&mut w, &[]);
    assert!(!pl(&w, 1).is_alive());
    assert_eq!(w.stats[0].kills, 0, "team kills are not credited");
}

#[test]
fn join_in_first_countdown_is_immediate() {
    let mut rules = test_rules();
    rules.countdown_ticks = 100;
    let mut cfg = config(4, rules);
    cfg.players.truncate(2);
    cfg.map = MapSpec::Auto;
    let mut w = World::new(cfg).unwrap();
    let ev = command(
        &mut w,
        Command::Join {
            slot: 2,
            setup: setup(2),
        },
    );
    assert_eq!(ev, vec![Event::PlayerJoined { player: 2 }]);
    assert!(pl(&w, 2).is_alive());
    assert!(w.pending_joins.is_empty());
    assert!(matches!(w.phase, Phase::Countdown { until: 100 }));
    assert_eq!(w.round_sides, 3);
    // Invalid joins are ignored.
    assert!(
        command(
            &mut w,
            Command::Join {
                slot: 2,
                setup: setup(2)
            }
        )
        .is_empty()
    );
    assert!(
        command(
            &mut w,
            Command::Join {
                slot: 9,
                setup: setup(9)
            }
        )
        .is_empty()
    );
}

#[test]
fn join_mid_round_waits_for_next_round() {
    let mut rules = test_rules();
    rules.round_over_ticks = 5;
    let mut cfg = config(3, rules);
    cfg.players.truncate(2);
    let mut w = World::new(cfg).unwrap();
    tick(&mut w, &[]);
    let ev = command(
        &mut w,
        Command::Join {
            slot: 2,
            setup: setup(2),
        },
    );
    assert_eq!(ev, vec![Event::PlayerJoined { player: 2 }]);
    assert_eq!(pl(&w, 2).life, LifeState::Waiting);
    assert_eq!(w.pending_joins.len(), 1);
    command(&mut w, Command::AbortRound);
    assert!(matches!(
        w.phase,
        Phase::RoundOver {
            outcome: RoundOutcome::Draw,
            ..
        }
    ));
    run(&mut w, &[], 5);
    assert!(pl(&w, 2).is_alive());
    assert!(w.pending_joins.is_empty());
    assert_eq!(w.round, 2);
}

#[test]
fn leave_mid_round_kills_and_frees_slot() {
    let mut w = world(2);
    let ev = command(&mut w, Command::Leave { slot: 1 });
    assert!(ev.contains(&Event::PlayerDied {
        player: 1,
        killer: None
    }));
    assert!(ev.contains(&Event::PlayerLeft { player: 1 }));
    assert!(ev.contains(&Event::RoundEnded {
        round: 1,
        outcome: RoundOutcome::Winner(0)
    }));
    assert!(w.players[1].is_none());
    assert_eq!(w.stats[1].deaths, 0);
}

#[test]
fn set_connected_is_informational() {
    let mut w = world(2);
    assert!(pl(&w, 1).connected);
    let mut reference = w.clone();
    let ev = command(
        &mut w,
        Command::SetConnected {
            slot: 1,
            connected: false,
        },
    );
    assert!(ev.is_empty());
    assert!(!pl(&w, 1).connected);
    tick(&mut reference, &[]);
    plm(&mut reference, 1).connected = false;
    assert_eq!(w, reference, "no other state changes");
    // Out-of-range and empty slots are ignored.
    command(
        &mut w,
        Command::SetConnected {
            slot: 31,
            connected: true,
        },
    );
    command(&mut w, Command::Leave { slot: 1 });
    command(
        &mut w,
        Command::SetConnected {
            slot: 1,
            connected: true,
        },
    );
    assert!(w.players[1].is_none());
    command(
        &mut w,
        Command::SetConnected {
            slot: 0,
            connected: true,
        },
    );
    assert!(pl(&w, 0).connected);
}

#[test]
fn end_match_uses_scores() {
    let mut w = world(2);
    w.scores = vec![0, 2];
    let ev = command(&mut w, Command::EndMatch);
    assert_eq!(
        ev,
        vec![Event::MatchEnded {
            outcome: RoundOutcome::Winner(1)
        }]
    );
    let mut w = world(2);
    w.scores = vec![1, 1];
    command(&mut w, Command::EndMatch);
    assert_eq!(
        w.phase,
        Phase::MatchOver {
            outcome: RoundOutcome::Draw
        }
    );
}

#[test]
fn lone_player_round_continues() {
    let mut w = world(1);
    assert_eq!(w.round_sides, 1);
    run(&mut w, &[(0, R)], 100);
    assert_eq!(w.phase, Phase::Playing);
}

// ---------------------------------------------------------------------------
// Ghosts
// ---------------------------------------------------------------------------

fn ghost_rules() -> Rules {
    Rules {
        ghosts: true,
        ..test_rules()
    }
}

#[test]
fn dead_player_becomes_ghost_and_moves_on_border() {
    let mut w = world_with(3, ghost_rules());
    put(&mut w, 1, 5, 1);
    let t = w.tick + 1;
    add_bomb(&mut w, 0, 5, 2, 1, t);
    put(&mut w, 0, 9, 9);
    let ev = tick(&mut w, &[]);
    assert!(ev.contains(&Event::GhostSpawned { player: 1 }));
    let LifeState::Ghost { border_pos, .. } = pl(&w, 1).life else {
        panic!()
    };
    assert_eq!(w.ghost_position(border_pos), (c(5), c(0)));
    assert_eq!((pl(&w, 1).x, pl(&w, 1).y), (c(5), c(0)));
    tick(&mut w, &[(1, R)]);
    assert_eq!(pl(&w, 1).x, c(5) + 96);
    tick(&mut w, &[(1, U)]);
    assert_eq!(pl(&w, 1).x, c(5) + 96, "perpendicular input ignored");
}

#[test]
fn ghost_throws_bomb_inward_with_cooldown() {
    let mut w = world_with(3, ghost_rules());
    plm(&mut w, 2).life = LifeState::Ghost {
        border_pos: 5 * SUB,
        cooldown: 0,
    };
    let ev = tick(&mut w, &[(2, B)]);
    let thrown = ev
        .iter()
        .find_map(|e| match e {
            Event::BombThrown { bomb, by: 2, dir } => Some((*bomb, *dir)),
            _ => None,
        })
        .expect("thrown");
    assert_eq!(thrown.1, Dir::Down);
    assert!(w.bombs[0].from_ghost);
    assert_eq!(pl(&w, 2).bombs_active, 0);
    tick(&mut w, &[]);
    let ev = tick(&mut w, &[(2, B)]);
    assert!(
        !ev.iter().any(|e| matches!(e, Event::BombThrown { .. })),
        "cooldown"
    );
    let ev = run(&mut w, &[], 60);
    let landed = ev
        .iter()
        .find_map(|e| match e {
            Event::BombLanded { x, y, .. } => Some((*x, *y)),
            _ => None,
        })
        .expect("landed");
    assert_eq!(landed.0, 5);
    assert!((1..=3).contains(&landed.1), "{landed:?}");
}

#[test]
fn ghost_kill_revives_ghost() {
    let mut w = world_with(3, ghost_rules());
    plm(&mut w, 2).life = LifeState::Ghost {
        border_pos: 0,
        cooldown: 100,
    };
    put(&mut w, 1, 5, 5);
    let t = w.tick + 1;
    add_bomb(&mut w, 2, 5, 6, 1, t);
    w.bombs[0].from_ghost = true;
    let ev = tick(&mut w, &[]);
    assert!(ev.contains(&Event::PlayerDied {
        player: 1,
        killer: Some(2)
    }));
    assert!(ev.contains(&Event::GhostRevived { player: 2 }));
    let p = pl(&w, 2);
    assert!(p.is_alive());
    assert_eq!((p.x, p.y), (c(5), c(5)));
    assert_eq!(p.bomb_cap, 1);
    assert!(p.invulnerable_until > w.tick + 30);
    assert_eq!(w.stats[2].kills, 1);
    assert!(matches!(pl(&w, 1).life, LifeState::Ghost { .. }));
    // Survives the lingering flame.
    run(&mut w, &[], 31);
    assert!(pl(&w, 2).is_alive());
    assert_eq!(w.phase, Phase::Playing);
}

fn ghost_throw(w: &mut World, id: usize) -> bool {
    let ev = tick(w, &[]);
    let _ = ev;
    let ev = tick(w, &[(id, B)]);
    ev.iter()
        .any(|e| matches!(e, Event::BombThrown { by, .. } if *by as usize == id))
}

fn make_ghost(w: &mut World, id: usize, border_pos: i32) {
    let (x, y) = w.ghost_position(border_pos);
    let p = plm(w, id);
    p.life = LifeState::Ghost {
        border_pos,
        cooldown: 0,
    };
    (p.x, p.y) = (x, y);
}

#[test]
fn ghost_bomb_does_not_stun_by_default() {
    for stuns in [false, true] {
        let mut rules = ghost_rules();
        rules.ghost_bomb_stuns = stuns;
        let mut w = world_with(3, rules);
        make_ghost(&mut w, 2, 5 * SUB);
        put(&mut w, 1, 5, 2);
        let t = w.tick;
        let bi = w.bombs.len();
        w.bombs.push(Bomb {
            id: 99,
            owner: 2,
            kind: BombKind::Normal,
            power: 1,
            x: c(5),
            y: c(1),
            explode_at: t + 500,
            motion: BombMotion::Still,
            passable_for: vec![],
            from_ghost: true,
            kicked_by: None,
        });
        bombs::launch(&mut w, bi, (5, 1), Dir::Down, 1, 2);
        let ev = run(&mut w, &[], 3);
        assert!(
            ev.iter().any(|e| matches!(e, Event::BombBounced { .. })),
            "bounces off the player either way"
        );
        assert_eq!(
            ev.contains(&Event::PlayerStunned { player: 1 }),
            stuns,
            "stuns={stuns}"
        );
        assert_eq!(pl(&w, 1).stunned_until > w.tick, stuns);
    }
}

#[test]
fn one_ghost_bomb_per_ghost() {
    let mut rules = ghost_rules();
    rules.ghost_bomb_cooldown = 1;
    let mut w = world_with(3, rules);
    make_ghost(&mut w, 2, 5 * SUB);
    assert!(w.ghost_can_throw(2));
    assert!(ghost_throw(&mut w, 2));
    assert!(!w.ghost_can_throw(2));
    assert!(!ghost_throw(&mut w, 2), "own bomb still on the field");
    // Once it has exploded, the ghost may throw again.
    let fuse = w.config.rules.bomb_fuse_ticks as usize;
    run(&mut w, &[], fuse + 30);
    assert!(w.bombs.is_empty());
    assert!(w.ghost_can_throw(2));
    assert!(ghost_throw(&mut w, 2));
}

#[test]
fn global_ghost_bomb_limit() {
    let mut w = world_with(5, ghost_rules());
    assert_eq!(w.config.rules.max_ghost_bombs, 2);
    make_ghost(&mut w, 2, 3 * SUB);
    make_ghost(&mut w, 3, 7 * SUB);
    make_ghost(&mut w, 4, 11 * SUB);
    // All press on the same tick: lowest ids win.
    tick(&mut w, &[]);
    let ev = tick(&mut w, &[(2, B), (3, B), (4, B)]);
    let by: Vec<PlayerId> = ev
        .iter()
        .filter_map(|e| match e {
            Event::BombThrown { by, .. } => Some(*by),
            _ => None,
        })
        .collect();
    assert_eq!(by, vec![2, 3]);
    assert!(!w.ghost_can_throw(4));
    assert!(
        matches!(pl(&w, 4).life, LifeState::Ghost { cooldown: 0, .. }),
        "a refused throw keeps the cooldown at 0"
    );
    let mut w2 = w.clone();
    w2.config.rules.max_ghost_bombs = 0;
    w2.bombs.clear();
    assert!(!w2.ghost_can_throw(4));
}

// ---------------------------------------------------------------------------
// Sudden death
// ---------------------------------------------------------------------------

#[test]
fn sudden_death_spiral_crushes() {
    let mut rules = test_rules();
    rules.round_time_ticks = 10;
    rules.sudden_death_interval = 2;
    let mut w = world_with(2, rules);
    put(&mut w, 0, 3, 1);
    let t = w.tick + 1000;
    add_bomb(&mut w, 1, 2, 1, 2, t);
    let ev = run(&mut w, &[], 10);
    assert!(ev.contains(&Event::SuddenDeathStarted));
    assert!(matches!(w.phase, Phase::SuddenDeath { .. }));
    let ev = run(&mut w, &[], 10);
    let fell: Vec<(u8, u8)> = ev
        .iter()
        .filter_map(|e| match e {
            Event::BlockFell { x, y } => Some((*x, *y)),
            _ => None,
        })
        .collect();
    assert_eq!(&fell[..3], &[(1, 1), (2, 1), (3, 1)]);
    assert!(w.bombs.is_empty(), "bomb crushed without exploding");
    assert!(!ev.iter().any(|e| matches!(e, Event::BombExploded { .. })));
    assert!(ev.contains(&Event::PlayerDied {
        player: 0,
        killer: None
    }));
    assert!(ev.contains(&Event::RoundEnded {
        round: 1,
        outcome: RoundOutcome::Winner(1)
    }));
    assert_eq!(w.grid.tile(2, 1), Tile::Hard);
}

/// The last `n` non-hard spiral tiles (where the spiral stops), in spiral order.
fn spiral_tail(w: &World, n: usize) -> Vec<(u8, u8)> {
    let mut all = Vec::new();
    let mut s = 0;
    while let Some((x, y)) = w.grid.sudden_death_tile(s) {
        if w.grid.tile(x, y) != Tile::Hard {
            all.push((x, y));
        }
        s += 1;
    }
    all.split_off(all.len() - n)
}

#[test]
fn sudden_death_keeps_central_area_then_caps_as_draw() {
    let mut rules = test_rules();
    rules.round_time_ticks = 1;
    rules.sudden_death_interval = 1;
    rules.sudden_death_max_ticks = 300;
    rules.sudden_death_keep_tiles = 9;
    let mut w = world_with(2, rules);
    let keep = spiral_tail(&w, 9);
    put(&mut w, 0, keep[0].0 as i32, keep[0].1 as i32);
    put(&mut w, 1, keep[8].0 as i32, keep[8].1 as i32);
    let ev = run(&mut w, &[], 200);
    let fell = ev
        .iter()
        .filter(|e| matches!(e, Event::BlockFell { .. }))
        .count();
    let free_inner = (1..12u8)
        .flat_map(|y| (1..14u8).map(move |x| (x, y)))
        .filter(|&(x, y)| w.grid.tile(x, y) != Tile::Hard)
        .collect::<Vec<_>>();
    assert_eq!(free_inner.len(), 9);
    assert!(free_inner.iter().all(|t| keep.contains(t)));
    assert_eq!(fell, 13 * 11 - 6 * 5 - 9);
    assert!(pl(&w, 0).is_alive() && pl(&w, 1).is_alive());
    assert!(matches!(
        w.phase,
        Phase::SuddenDeath {
            next_drop: u32::MAX,
            ..
        }
    ));
    assert!(w.upcoming_block_drops(u32::MAX - 1).is_empty());
    // Sudden death started at round_start + 1; the cap ends the round at +300.
    let cap = w.round_start_tick + 1 + 300;
    let n = (cap - w.tick - 1) as usize;
    let ev = run(&mut w, &[], n);
    assert!(!ev.iter().any(|e| matches!(e, Event::RoundEnded { .. })));
    let ev = tick(&mut w, &[]);
    assert_eq!(w.tick, cap);
    assert!(ev.contains(&Event::RoundEnded {
        round: 1,
        outcome: RoundOutcome::Draw
    }));
}

#[test]
fn sudden_death_cap_does_not_override_a_winner_on_the_same_tick() {
    let mut rules = test_rules();
    rules.round_time_ticks = 1;
    rules.sudden_death_interval = 1000;
    rules.sudden_death_max_ticks = 50;
    let mut w = world_with(2, rules);
    put(&mut w, 0, 9, 9);
    put(&mut w, 1, 5, 5);
    let t = w.round_start_tick + 1 + 50;
    add_bomb(&mut w, 0, 5, 6, 1, t);
    let n = (t - w.tick) as usize;
    let ev = run(&mut w, &[], n);
    assert!(ev.contains(&Event::RoundEnded {
        round: 1,
        outcome: RoundOutcome::Winner(0)
    }));
}

#[test]
fn upcoming_block_drops_match_the_sim() {
    let mut rules = test_rules();
    rules.round_time_ticks = 20;
    rules.sudden_death_interval = 3;
    rules.sudden_death_keep_tiles = 9;
    let mut w = world_with(2, rules);
    let keep = spiral_tail(&w, 9);
    put(&mut w, 0, keep[0].0 as i32, keep[0].1 as i32);
    put(&mut w, 1, keep[8].0 as i32, keep[8].1 as i32);
    let mut predicted = w.upcoming_block_drops(u32::MAX - 1);
    assert_eq!(predicted.len(), 13 * 11 - 6 * 5 - 9);
    let mut actual = Vec::new();
    for _ in 0..500 {
        if w.tick == 200 {
            // Re-predicting mid-way gives the same remaining schedule.
            let rest = w.upcoming_block_drops(u32::MAX - 1);
            assert_eq!(&predicted[predicted.len() - rest.len()..], &rest[..]);
        }
        for e in tick(&mut w, &[]) {
            if let Event::BlockFell { x, y } = e {
                actual.push((x, y, w.tick));
            }
        }
    }
    assert_eq!(actual, predicted);
    predicted.truncate(3);
    let first = predicted[0].2;
    assert_eq!(predicted[1].2, first + 3);
}

#[test]
fn debug_ascii_shows_map() {
    let mut w = world(2);
    tick(&mut w, &[(0, B)]);
    let s = w.debug_ascii();
    let lines: Vec<&str> = s.lines().collect();
    assert_eq!(lines.len(), 14);
    assert!(lines[0].starts_with("tick"));
    assert_eq!(lines[1], "###############");
    assert_eq!(&lines[2][..3], "#0.", "player drawn over bomb");
    assert_eq!(&lines[12][13..], "1#");
}
