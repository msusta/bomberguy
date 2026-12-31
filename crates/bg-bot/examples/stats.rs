//! Offline bot match statistics:
//! `cargo run -p bg-bot --example stats -- <diffs e.g. mmmm or he> [w h] [rounds] [seed] [soft_density]`.
use bg_bot::BotDifficulty;
use bg_bot::harness::{OfflineMatch, run_offline_match};

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let bots: Vec<BotDifficulty> = a
        .get(1)
        .map(|s| s.as_str())
        .unwrap_or("mmmm")
        .chars()
        .map(|c| match c {
            'e' => BotDifficulty::Easy,
            'h' => BotDifficulty::Hard,
            _ => BotDifficulty::Medium,
        })
        .collect();
    let num = |i: usize, d: u64| a.get(i).and_then(|s| s.parse().ok()).unwrap_or(d);
    let (w, h) = (num(2, 15) as u8, num(3, 13) as u8);
    let mut m = OfflineMatch::new(bots, w, h, num(4, 10) as u32, num(5, 1));
    if let Some(d) = a.get(6).and_then(|s| s.parse().ok()) {
        m.rules.soft_block_density = d;
    }
    if std::env::var("NOGHOSTS").is_ok() {
        m.rules.ghosts = false;
    }
    m.time_decisions = true;
    let t0 = std::time::Instant::now();
    let s = run_offline_match(&m)?;
    println!(
        "{s:#?}\nsuicide rate {:.2}, wall {:?}",
        s.suicide_rate(),
        t0.elapsed()
    );
    Ok(())
}
