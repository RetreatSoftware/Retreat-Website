use std::collections::HashSet;

use axum::http::StatusCode;
use retreat_site::commands::{
    CommandAction, ERROR_EMPTY_LINE, ERROR_NOT_IMPLEMENTED, ERROR_UNKNOWN_COMMAND,
    ERROR_WRONG_ARGUMENTS, SITE_COMMANDS, parse_command_line,
};

use crate::support::{router_without_database, run_command};

/// WEBSITE_SPEC.md section 4: every page command id must be registered.
const SPEC_COMMAND_IDS: &[&str] = &[
    "site.catalog.open",
    "site.game.open",
    "site.game.play",
    "site.account.signup",
    "site.account.login",
    "site.wallet.open",
    "site.wallet.faucet",
    "site.inventory.open",
    "site.market.open",
    "site.market.buy",
    "site.trades.open",
];

#[test]
fn registry_has_unique_ids_and_every_spec_command() {
    let ids: HashSet<&str> = SITE_COMMANDS.iter().map(|command| command.id).collect();
    assert_eq!(ids.len(), SITE_COMMANDS.len(), "duplicate command id");
    for id in SPEC_COMMAND_IDS {
        assert!(ids.contains(id), "{id} is missing from SITE_COMMANDS");
    }
    for command in SITE_COMMANDS {
        assert!(
            command.id.starts_with("site."),
            "{} must start with site.",
            command.id
        );
    }
}

#[test]
fn parse_checks_ids_and_argument_counts() {
    let call = parse_command_line("site.game.open arena").unwrap();
    assert_eq!(call.command.id, "site.game.open");
    assert_eq!(call.arguments, vec!["arena".to_string()]);
    assert_eq!(parse_command_line("  ").unwrap_err().code, ERROR_EMPTY_LINE);
    assert_eq!(
        parse_command_line("site.nope").unwrap_err().code,
        ERROR_UNKNOWN_COMMAND
    );
    let wrong = parse_command_line("site.game.open").unwrap_err();
    assert_eq!(wrong.code, ERROR_WRONG_ARGUMENTS);
    assert!(
        wrong.message.contains("site.game.open <slug>"),
        "{}",
        wrong.message
    );
}

#[tokio::test]
async fn home_command_opens_the_home_page() {
    let router = router_without_database();
    let (status, outcome) = run_command(&router, "site.home.open").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(outcome, serde_json::json!({ "kind": "page", "path": "/" }));
}

#[tokio::test]
async fn later_step_commands_fail_with_not_implemented_and_name_their_step() {
    let router = router_without_database();
    for command in SITE_COMMANDS {
        let CommandAction::NotImplemented { build_step } = command.action else {
            continue;
        };
        let line = std::iter::once(command.id.to_string())
            .chain(command.arguments.iter().map(|_| "x".to_string()))
            .collect::<Vec<_>>()
            .join(" ");
        let (status, body) = run_command(&router, &line).await;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{line}");
        assert_eq!(body["error"]["code"], ERROR_NOT_IMPLEMENTED);
        let message = body["error"]["message"].as_str().unwrap();
        assert!(
            message.contains(&format!("build step {build_step}")),
            "{message}"
        );
    }
}

#[tokio::test]
async fn unknown_command_is_a_bad_request() {
    let (status, body) = run_command(&router_without_database(), "site.nope").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], ERROR_UNKNOWN_COMMAND);
}

#[test]
fn account_commands_are_real_and_state_changing_ones_need_csrf() {
    use retreat_site::commands::{CURRENT_BUILD_STEP, find_command};
    for (id, changes_state) in [
        ("site.account.signup", true),
        ("site.account.login", true),
        ("site.account.logout", true),
        ("site.account.whoami", false),
        ("site.signup_page.open", false),
        ("site.login_page.open", false),
    ] {
        let command = find_command(id).unwrap_or_else(|| panic!("{id} is registered"));
        assert!(
            !matches!(command.action, CommandAction::NotImplemented { .. }),
            "{id} is implemented in step 2"
        );
        assert_eq!(command.action.changes_state(), changes_state, "{id}");
    }
    for command in SITE_COMMANDS {
        if let CommandAction::NotImplemented { build_step } = command.action {
            assert!(
                build_step > CURRENT_BUILD_STEP,
                "{} is a stub of a done step",
                command.id
            );
        }
    }
}

#[test]
fn game_commands_are_real_from_step_3_and_owner_commands_are_owner_only() {
    use retreat_site::commands::find_command;
    for (id, changes_state, owner_only) in [
        ("site.catalog.open", false, false),
        ("site.catalog.filter", false, false),
        ("site.game.open", false, false),
        ("site.game.play", true, false),
        ("site.game.verify_token", true, false),
        ("site.owner.games_seed", true, true),
        ("site.owner.games_load", true, true),
        ("site.owner.server_key_create", true, true),
        ("site.owner.server_key_revoke", true, true),
    ] {
        let command = find_command(id).unwrap_or_else(|| panic!("{id} is registered"));
        assert!(
            !matches!(command.action, CommandAction::NotImplemented { .. }),
            "{id} is implemented in step 3"
        );
        assert_eq!(command.action.changes_state(), changes_state, "{id}");
        assert_eq!(command.action.is_owner_only(), owner_only, "{id}");
    }
}

#[tokio::test]
async fn owner_commands_are_refused_over_http() {
    use retreat_site::game_rules::ERROR_OPERATOR_ONLY;
    let router = router_without_database();
    for line in [
        "site.owner.games_seed",
        "site.owner.games_load x.toml",
        "site.owner.server_key_create arena",
        "site.owner.server_key_revoke arena",
        "site.owner.ledger_check",
    ] {
        let (status, body) = run_command(&router, line).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{line}");
        assert_eq!(body["error"]["code"], ERROR_OPERATOR_ONLY, "{line}");
    }
}

#[test]
fn wallet_commands_are_real_from_step_4_and_the_ledger_check_is_owner_only() {
    use retreat_site::commands::{find_command, form_path_of, page_path_of};
    for (id, changes_state, owner_only) in [
        ("site.wallet.open", false, false),
        ("site.wallet.faucet", true, false),
        ("site.owner.ledger_check", false, true),
    ] {
        let command = find_command(id).unwrap_or_else(|| panic!("{id} is registered"));
        assert!(
            !matches!(command.action, CommandAction::NotImplemented { .. }),
            "{id} is implemented in step 4"
        );
        assert_eq!(command.action.changes_state(), changes_state, "{id}");
        assert_eq!(command.action.is_owner_only(), owner_only, "{id}");
    }
    assert_eq!(page_path_of("site.wallet.open"), "/wallet");
    assert_eq!(form_path_of("site.wallet.faucet"), "/wallet/faucet");
}

#[test]
fn item_commands_are_real_from_step_5_and_game_writes_need_csrf() {
    use retreat_site::commands::{CURRENT_BUILD_STEP, find_command, page_path_of};
    const { assert!(CURRENT_BUILD_STEP >= 5) };
    for (id, changes_state) in [
        ("site.inventory.open", false),
        ("site.game.item_types_declare", true),
        ("site.game.items_grant", true),
        ("site.game.items_consume", true),
        ("site.game.items_list", false),
    ] {
        let command = find_command(id).unwrap_or_else(|| panic!("{id} is registered"));
        assert!(
            !matches!(command.action, CommandAction::NotImplemented { .. }),
            "{id} is implemented in step 5"
        );
        assert_eq!(command.action.changes_state(), changes_state, "{id}");
        assert!(!command.action.is_owner_only(), "{id}");
    }
    assert_eq!(page_path_of("site.inventory.open"), "/inventory");
}

#[test]
fn a_rest_argument_takes_the_rest_of_the_line_with_spaces() {
    let call = parse_command_line(
        "site.game.items_grant rsk_1   {\"player_id\": \"p_1\", \"type_key\": \"iron_sword\"}  ",
    )
    .unwrap();
    assert_eq!(
        call.arguments,
        vec![
            "rsk_1".to_string(),
            "{\"player_id\": \"p_1\", \"type_key\": \"iron_sword\"}".to_string()
        ]
    );
    let missing = parse_command_line("site.game.items_grant rsk_1").unwrap_err();
    assert_eq!(missing.code, ERROR_WRONG_ARGUMENTS);
    assert!(
        missing.message.contains("<request...>"),
        "{}",
        missing.message
    );
    // Commands without a rest argument still refuse extra words.
    assert_eq!(
        parse_command_line("site.game.items_list rsk_1 p_1 extra")
            .unwrap_err()
            .code,
        ERROR_WRONG_ARGUMENTS
    );
}

#[test]
fn market_commands_are_real_from_step_6_and_their_writes_need_csrf() {
    use retreat_site::commands::{CURRENT_BUILD_STEP, find_command, page_path_of};
    const { assert!(CURRENT_BUILD_STEP >= 6) };
    for (id, changes_state) in [
        ("site.market.open", false),
        ("site.market.filter", false),
        ("site.market.list", true),
        ("site.market.cancel", true),
        ("site.market.buy", true),
        ("site.trades.open", false),
    ] {
        let command = find_command(id).unwrap_or_else(|| panic!("{id} is registered"));
        assert!(
            !matches!(command.action, CommandAction::NotImplemented { .. }),
            "{id} is implemented in step 6"
        );
        assert_eq!(command.action.changes_state(), changes_state, "{id}");
        assert!(!command.action.is_owner_only(), "{id}");
    }
    assert_eq!(page_path_of("site.market.open"), "/market");
    assert_eq!(page_path_of("site.trades.open"), "/trades");
}

#[test]
fn ranking_commands_are_real_from_step_7_and_no_stub_is_left() {
    use retreat_site::commands::{CURRENT_BUILD_STEP, find_command};
    assert_eq!(CURRENT_BUILD_STEP, 7);
    for (id, changes_state) in [
        ("site.game.boards_declare", true),
        ("site.game.scores_report", true),
        ("site.game.rankings", false),
    ] {
        let command = find_command(id).unwrap_or_else(|| panic!("{id} is registered"));
        assert!(
            !matches!(command.action, CommandAction::NotImplemented { .. }),
            "{id} is implemented in step 7"
        );
        assert_eq!(command.action.changes_state(), changes_state, "{id}");
        assert!(!command.action.is_owner_only(), "{id}");
    }
    // Step 8 (the arena shooter end to end) adds no site command, so no later-step stub remains.
    assert!(
        !SITE_COMMANDS
            .iter()
            .any(|command| matches!(command.action, CommandAction::NotImplemented { .. })),
        "no stub is left after step 7"
    );
}
