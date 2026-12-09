use retreat_site::config::SiteConfig;
use retreat_site::design_tokens::{
    SITE_CSS, TOKENS_CSS, contrast_ratio, low_contrast_pairs, parse_hex_color,
    raw_values_in_stylesheet, token_value,
};
use retreat_site::pages::{render_home_page, render_not_found_page};

#[test]
fn tokens_hold_the_identity_colors_and_the_logo_wordmark() {
    assert_eq!(
        token_value(TOKENS_CSS, "--color-background").as_deref(),
        Some("#14101f")
    );
    assert_eq!(
        token_value(TOKENS_CSS, "--color-text").as_deref(),
        Some("#ffffff")
    );
    assert_eq!(
        token_value(TOKENS_CSS, "--logo-wordmark").as_deref(),
        Some("\"RETREAT\"")
    );
}

#[test]
fn text_on_every_surface_meets_wcag_aa() {
    let problems = low_contrast_pairs(TOKENS_CSS).expect("tokens parse");
    assert!(problems.is_empty(), "low contrast: {problems:?}");
}

#[test]
fn contrast_ratio_matches_known_values() {
    let black = parse_hex_color("#000000").unwrap();
    let white = parse_hex_color("#ffffff").unwrap();
    assert!((contrast_ratio(black, white) - 21.0).abs() < 0.01);
    assert!((contrast_ratio(white, white) - 1.0).abs() < 0.01);
    assert!(parse_hex_color("#fff").is_err());
}

#[test]
fn site_css_uses_only_tokens() {
    let findings = raw_values_in_stylesheet(SITE_CSS);
    assert!(
        findings.is_empty(),
        "site.css must use var(--...) tokens: {findings:?}"
    );
}

#[test]
fn raw_value_check_catches_colors_and_sizes() {
    let css = ".a { color: #fff; padding: 12px var(--space-1); margin: 0; width: 100%; font-weight: 700; }";
    let findings = raw_values_in_stylesheet(css);
    assert_eq!(findings.len(), 3, "{findings:?}");
}

#[test]
fn pages_have_no_inline_styles_and_one_logo_slot() {
    let config = SiteConfig::compiled().unwrap();
    for page in [
        render_home_page(&config),
        render_not_found_page(&config, "/x"),
    ] {
        assert!(
            !page.contains("style="),
            "pages style through classes and tokens only"
        );
        assert!(
            !page.contains("<style"),
            "pages style through classes and tokens only"
        );
        assert_eq!(
            page.matches("class=\"site-logo\"").count(),
            1,
            "exactly one logo slot"
        );
        assert!(
            !page.contains("RETREAT"),
            "the wordmark comes only from the --logo-wordmark token"
        );
    }
}
