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

#[test]
fn default_toml_lists_every_rule() {
    let text = include_str!("../../../assets/rules/default.toml");
    let file: toml::Table = toml::from_str(text).expect("parses");
    let full: toml::Table = toml::from_str(&bg_sim::Rules::default().to_toml()).expect("parses");
    let keys = |t: &toml::Table| t.keys().cloned().collect::<Vec<_>>();
    assert_eq!(
        keys(&file),
        keys(&full),
        "default.toml is missing rules; regenerate with the dump_rules example"
    );
}
