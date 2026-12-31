//! Headless bot-only matches (no network). See `bg_bot::harness`.

use bg_bot::BotDifficulty::{Easy, Hard, Medium};
use bg_bot::harness::{OfflineMatch, Summary, run_offline_match};

fn show(name: &str, s: &Summary) {
    eprintln!(
        "{name}: rounds {} wins {:?} draws {} sudden deaths {} deaths {} suicides {} \
         (pure {}) crushed {} mean round {} ticks, decide p50/p99/max {}/{}/{} us",
        s.rounds,
        s.wins,
        s.draws,
        s.sudden_deaths,
        s.deaths,
        s.suicides,
        s.pure_suicides,
        s.crushed,
        s.mean_round_ticks,
        s.decide_p50_us,
        s.decide_p99_us,
        s.decide_max_us
    );
}

#[test]
fn medium_bots_rarely_suicide_and_rounds_have_winners() {
    let mut total = Summary::default();
    for seed in [1, 2] {
        let s = run_offline_match(&OfflineMatch::new(vec![Medium; 4], 15, 13, 20, seed)).unwrap();
        show(&format!("4 medium seed {seed}"), &s);
        assert_eq!(s.rounds, 20);
        let won: u32 = s.wins.iter().sum();
        assert!(won >= 12, "most rounds have a winner: {won}/20");
        assert!(
            s.sudden_deaths <= 10,
            "{} rounds reached sudden death",
            s.sudden_deaths
        );
        total.deaths += s.deaths;
        total.suicides += s.suicides;
        total.pure_suicides += s.pure_suicides;
    }
    let rate = total.suicide_rate();
    // Chain deaths you started count as suicides (kill-credit rule, ARCHITECTURE §4),
    // so this rate includes bot chain mistakes; `pure` below tracks true self-kills.
    assert!(rate < 0.30, "suicide rate {rate:.2}");
    let pure = total.pure_suicides as f64 / total.deaths as f64;
    assert!(pure < 0.15, "self-inflicted suicide rate {pure:.2}");
}

#[test]
fn hard_beats_easy() {
    let (mut hard, mut easy, mut rounds) = (0, 0, 0);
    // Both spawn orders, 30 rounds each.
    for (bots, h) in [(vec![Hard, Easy], 0), (vec![Easy, Hard], 1)] {
        let s = run_offline_match(&OfflineMatch::new(bots, 15, 13, 30, 1)).unwrap();
        show(&format!("hard is slot {h}"), &s);
        hard += s.wins[h];
        easy += s.wins[1 - h];
        rounds += s.rounds;
    }
    assert!(hard > easy * 3 / 2, "hard {hard} vs easy {easy}");
    assert!(hard * 2 > rounds, "hard wins most rounds: {hard}/{rounds}");
}

/// 20 Hard bots on the 31x23 map: full rounds with decide() p99 < 1 ms.
/// Timing depends on machine load, so it is opt-in:
/// `cargo test -p bg-bot --test offline -- --ignored --nocapture`.
#[test]
#[ignore]
fn twenty_hard_bots_fit_the_time_budget() {
    let mut m = OfflineMatch::new(vec![Hard; 20], 31, 23, 2, 7);
    m.time_decisions = true;
    let s = run_offline_match(&m).unwrap();
    show("20 hard 31x23", &s);
    assert_eq!(s.rounds, 2);
    assert!(s.decide_p99_us < 1000, "p99 {} us", s.decide_p99_us);
}
