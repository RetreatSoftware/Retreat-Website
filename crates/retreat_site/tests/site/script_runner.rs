use retreat_site::script_runner::{ScriptLine, parse_script, run_script};

use crate::support::router_without_database;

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
            ScriptLine::Snapshot("home".into()),
        ]
    );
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
        "site.catalog.open\nexpect_error not_implemented\nsite.home.open\nexpect_status 200\nexpect_text Welcome to Retreat\n",
    )
    .unwrap();
    let written = run_script(&router_without_database(), &script, None)
        .await
        .expect("script passes");
    assert!(written.is_empty());
}

#[tokio::test]
async fn failures_name_the_line_and_what_to_do() {
    let router = router_without_database();
    let unexpected_error = parse_script("site.home.open\nsite.wallet.open\n").unwrap();
    let message = run_script(&router, &unexpected_error, None)
        .await
        .unwrap_err();
    assert!(
        message.contains("line 2") && message.contains("expect_error not_implemented"),
        "{message}"
    );

    let missing_text = parse_script("site.home.open\nexpect_text no such text\n").unwrap();
    assert!(
        run_script(&router, &missing_text, None)
            .await
            .unwrap_err()
            .contains("line 2")
    );

    let no_page = parse_script("expect_status 200\n").unwrap();
    assert!(
        run_script(&router, &no_page, None)
            .await
            .unwrap_err()
            .contains("no page is open")
    );

    let snapshot_offline = parse_script("site.home.open\nsnapshot home\n").unwrap();
    assert!(
        run_script(&router, &snapshot_offline, None)
            .await
            .unwrap_err()
            .contains("live server")
    );
}
