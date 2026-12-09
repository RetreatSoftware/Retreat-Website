use retreat_site::accounts::AccountSummary;
use retreat_site::catalog_rules::{CatalogEntry, CatalogFilter};
use retreat_site::config::SiteConfig;
use retreat_site::design_tokens::{
    SITE_CSS, TOKENS_CSS, contrast_ratio, low_contrast_pairs, parse_hex_color,
    raw_values_in_stylesheet, token_value,
};
use retreat_site::game_pages::{
    CatalogView, render_catalog_page, render_game_page, render_play_page,
};
use retreat_site::games::{GameMedia, PublishedGame};
use retreat_site::html::PageViewer;
use retreat_site::inventory_pages::render_inventory_page;
use retreat_site::item_rules::ItemState;
use retreat_site::items::{InventoryGame, InventoryItem, InventoryView, TradableItemType};
use retreat_site::ledger_rules::{FaucetStatus, REASON_TEST_FAUCET};
use retreat_site::pages::{
    LogInFormState, SignUpFormState, render_home_page, render_login_page, render_not_found_page,
    render_signup_page,
};
use retreat_site::wallet::{WalletEntry, WalletView};
use retreat_site::wallet_pages::render_wallet_page;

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
fn the_stub_game_build_uses_only_tokens() {
    let stub_css = include_str!("../../game_builds/stub/stub.css");
    let findings = raw_values_in_stylesheet(stub_css);
    assert!(
        findings.is_empty(),
        "stub.css must use var(--...) tokens: {findings:?}"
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
    let signed_out = PageViewer::signed_out("token");
    let signed_in = PageViewer {
        csrf_token: "token".to_string(),
        account: Some(AccountSummary {
            display_name: "Ada".to_string(),
            email: "ada@example.com".to_string(),
        }),
    };
    for page in [
        render_home_page(&config, &signed_out),
        render_home_page(&config, &signed_in),
        render_not_found_page(&config, &signed_out, "/x"),
        render_signup_page(&config, &signed_out, &SignUpFormState::default()),
        render_login_page(&config, &signed_out, &LogInFormState::default()),
        render_catalog_page(&config, &signed_out, &catalog_view()),
        render_game_page(&config, &signed_out, &game(), &[]),
        render_game_page(&config, &signed_in, &game(), &item_types()),
        render_inventory_page(&config, &signed_in, &InventoryView { games: Vec::new() }),
        render_inventory_page(&config, &signed_in, &inventory_view()),
        render_play_page(&config, &signed_in, &game(), "rpt1.1.2.aa.bb"),
        render_wallet_page(
            &config,
            &signed_in,
            &wallet_view(FaucetStatus::Available),
            None,
        ),
        render_wallet_page(
            &config,
            &signed_in,
            &wallet_view(FaucetStatus::ClaimedToday {
                seconds_until_next: 60,
            }),
            None,
        ),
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

fn game() -> PublishedGame {
    PublishedGame {
        id: 1,
        slug: "arena".into(),
        title: "Arena".into(),
        description: "First.

Second."
            .into(),
        build_url: "/builds/stub/index.html".into(),
        tags: vec!["shooter".into()],
        media: vec![
            GameMedia {
                kind: "screenshot".into(),
                url: "/builds/stub/media/arena-1.svg".into(),
                alt_text: "A".into(),
            },
            GameMedia {
                kind: "video".into(),
                url: "/builds/stub/media/a.webm".into(),
                alt_text: "B".into(),
            },
        ],
    }
}

fn catalog_view() -> CatalogView {
    CatalogView {
        filter: CatalogFilter::default(),
        shown: vec![CatalogEntry {
            slug: "arena".into(),
            title: "Arena".into(),
            description: "First.".into(),
            tags: vec!["shooter".into()],
            thumbnail: Some(("/builds/stub/media/arena-1.svg".into(), "A".into())),
            created_unix: 1,
        }],
        tags: vec!["shooter".into()],
    }
}

fn item_types() -> Vec<TradableItemType> {
    vec![TradableItemType {
        type_key: "iron_sword".to_string(),
        name: "Iron Sword".to_string(),
    }]
}

fn inventory_view() -> InventoryView {
    InventoryView {
        games: vec![InventoryGame {
            slug: "arena".to_string(),
            title: "Arena".to_string(),
            published: true,
            items: vec![
                InventoryItem {
                    item_id: 1,
                    type_key: "iron_sword".to_string(),
                    type_name: "Iron Sword".to_string(),
                    tradable: true,
                    state: ItemState::Owned,
                    attributes: serde_json::json!({"damage": 12, "<b>": "<i>"}),
                },
                InventoryItem {
                    item_id: 2,
                    type_key: "quest_key".to_string(),
                    type_name: "Quest Key".to_string(),
                    tradable: false,
                    state: ItemState::Listed,
                    attributes: serde_json::json!({}),
                },
            ],
        }],
    }
}

fn wallet_view(faucet: FaucetStatus) -> WalletView {
    WalletView {
        balance: 1000,
        entry_count: 1,
        history: vec![WalletEntry {
            entry_id: 1,
            tx_id: 1,
            delta: 1000,
            reason: REASON_TEST_FAUCET.into(),
            created_utc: "2026-12-09 10:00".into(),
        }],
        faucet,
    }
}
