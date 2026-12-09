use retreat_site::script_runner::{ScriptLine, parse_script, run_script};

use crate::support::state_without_database;

#[test]
fn parse_reads_commands_and_directives_and_skips_comments() {
    let lines = parse_script("# c\n\nsite.home.open\nexpect_status 200\nexpect_text a b\nexpect_error x\nsnapshot home\n").unwrap();
    let kinds: Vec<ScriptLine> = lines.into_iter().map(|numbered| numbered.line).collect();
    assert_eq!(
        kinds,
        vec![
            ScriptLine::Command("site.home.open".into()),
            ScriptLine::ExpectStatus(200),
            ScriptLine::ExpectText("a b".into()),
            ScriptLine::ExpectError("x".into()),
            ScriptLine::Snapshot {
                name: "home".into(),
                height: 800
            },
        ]
    );
    let tall = parse_script("snapshot game_page 1400").unwrap();
    assert_eq!(
        tall[0].line,
        ScriptLine::Snapshot {
            name: "game_page".into(),
            height: 1400
        }
    );
    for bad in ["snapshot x 10", "snapshot x 5000", "snapshot x tall"] {
        assert!(
            parse_script(bad).unwrap_err().contains("snapshot height"),
            "{bad}"
        );
    }
}

#[test]
fn parse_errors_name_the_line() {
    assert!(
        parse_script("expect_status abc")
            .unwrap_err()
            .contains("line 1")
    );
    assert!(
        parse_script("site.home.open\nsnapshot ../x")
            .unwrap_err()
            .contains("line 2")
    );
    assert!(parse_script("expect_text").unwrap_err().contains("needs"));
}

#[tokio::test]
async fn a_passing_script_runs_every_line() {
    let script = parse_script(
        "site.game.scores_report key {}\nexpect_error not_implemented\nsite.home.open\nexpect_status 200\nexpect_text Welcome to Retreat\n",
    )
    .unwrap();
    let written = run_script(&state_without_database(), &script, None)
        .await
        .expect("script passes");
    assert!(written.is_empty());
}

#[tokio::test]
async fn failures_name_the_line_and_what_to_do() {
    let state = state_without_database();
    let unexpected_error =
        parse_script("site.home.open\nsite.game.scores_report key {}\n").unwrap();
    let message = run_script(&state, &unexpected_error, None)
        .await
        .unwrap_err();
    assert!(
        message.contains("line 2") && message.contains("expect_error not_implemented"),
        "{message}"
    );

    let missing_text = parse_script("site.home.open\nexpect_text no such text\n").unwrap();
    assert!(
        run_script(&state, &missing_text, None)
            .await
            .unwrap_err()
            .contains("line 2")
    );

    let no_page = parse_script("expect_status 200\n").unwrap();
    assert!(
        run_script(&state, &no_page, None)
            .await
            .unwrap_err()
            .contains("no page is open")
    );

    let snapshot_offline = parse_script("site.home.open\nsnapshot home\n").unwrap();
    assert!(
        run_script(&state, &snapshot_offline, None)
            .await
            .unwrap_err()
            .contains("live server")
    );
}

#[test]
fn remember_lines_parse_and_values_substitute() {
    use retreat_site::script_runner::{json_field, substitute_remembered};
    use std::collections::BTreeMap;
    let lines = parse_script("remember key created.server_key\n").unwrap();
    assert_eq!(
        lines[0].line,
        ScriptLine::Remember {
            name: "key".into(),
            field: "created.server_key".into()
        }
    );
    assert!(parse_script("remember key").unwrap_err().contains("line 1"));
    assert!(
        parse_script("remember b-d x")
            .unwrap_err()
            .contains("line 1")
    );

    let answer = serde_json::json!({ "created": { "server_key": "rsk_1", "n": 2 } });
    assert_eq!(
        json_field(&answer, "created.server_key").as_deref(),
        Some("rsk_1")
    );
    assert_eq!(json_field(&answer, "created.n").as_deref(), Some("2"));
    assert_eq!(json_field(&answer, "missing"), None);

    let mut remembered = BTreeMap::new();
    remembered.insert("key".to_string(), "rsk_1".to_string());
    remembered.insert("token".to_string(), "rpt1.x".to_string());
    assert_eq!(
        substitute_remembered("site.game.verify_token ${key} ${token}", &remembered).unwrap(),
        "site.game.verify_token rsk_1 rpt1.x"
    );
    assert!(
        substitute_remembered("a ${nope}", &remembered)
            .unwrap_err()
            .contains("remember nope")
    );
    assert!(substitute_remembered("a ${key", &remembered).is_err());
}
