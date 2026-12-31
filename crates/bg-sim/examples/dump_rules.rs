//! Print default rules as TOML: `cargo run -p bg-sim --example dump_rules > assets/rules/default.toml`
fn main() {
    println!(
        "# Bomberguy default rules. Ticks are 1/60 s, distances are sub-units (1024 per tile)."
    );
    println!("# Must stay equal to bg_sim::Rules::default() (enforced by a test).\n");
    print!("{}", bg_sim::Rules::default().to_toml());
}
