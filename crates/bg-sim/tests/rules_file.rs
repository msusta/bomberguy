#[test]
fn default_toml_matches_rules_default() {
    let text = include_str!("../../../assets/rules/default.toml");
    let parsed = bg_sim::Rules::from_toml(text).expect("default.toml parses");
    assert_eq!(
        parsed,
        bg_sim::Rules::default(),
        "regenerate with: cargo run -p bg-sim --example dump_rules > assets/rules/default.toml"
    );
}
