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
