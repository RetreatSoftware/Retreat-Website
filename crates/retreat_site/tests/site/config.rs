use retreat_site::config::SiteConfig;

#[test]
fn compiled_config_names_the_platform_and_the_currency() {
    let config = SiteConfig::compiled().expect("config/site.toml parses");
    assert_eq!(config.platform_name, "Retreat");
    assert_eq!(config.currency_name, "RET");
}

#[test]
fn unknown_or_empty_values_are_refused_with_a_clear_message() {
    let unknown =
        SiteConfig::from_toml("platform_name = \"A\"\ncurrency_name = \"B\"\ncolor = \"red\"")
            .unwrap_err();
    assert!(unknown.contains("config/site.toml"), "{unknown}");
    let empty = SiteConfig::from_toml("platform_name = \" \"\ncurrency_name = \"B\"").unwrap_err();
    assert!(empty.contains("platform_name is empty"), "{empty}");
}
