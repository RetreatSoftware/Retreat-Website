//! Deterministic `.cmds` scripts (root CLAUDE.md "Scripts are deterministic"): one line per step, in
//! order, against the real router, no clocks or randomness. Build step 1 uses no randomness; the step
//! that first needs it adds a `seed` line and a seeded generator here.
//!
//! Script lines (`#` starts a comment, blank lines are skipped):
//! - `<command id> [arguments]`  runs a registered site command through `POST /api/v1/commands`; a
//!   page outcome then loads that page, which becomes the current page.
//! - `expect_status <code>`      the current page answered this HTTP status.
//! - `expect_text <text>`        the current page's HTML contains this text (the rest of the line).
//! - `expect_error <code>`       the previous command failed with this error code (`commands::ERROR_*`).
//!   A failed command not followed by `expect_error` fails the script.
//! - `snapshot <name>`           writes a PNG of the current page to `<snapshot dir>/<name>.png`
//!   (`browser_snapshot`); needs a live server, so only `run_script_live` supports it.

use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use crate::app::{CommandOutcome, CommandRequest};
use crate::browser_snapshot::{capture_page_png, find_browser};

/// One parsed script line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptLine {
    Command(String),
    ExpectStatus(u16),
    ExpectText(String),
    ExpectError(String),
    Snapshot(String),
}

/// A script line with its 1-based line number, for error messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberedLine {
    pub number: usize,
    pub line: ScriptLine,
}

/// Parses a whole script. Pure. The error names the line and what is wrong.
pub fn parse_script(text: &str) -> Result<Vec<NumberedLine>, String> {
    let mut lines = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let number = index + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (word, rest) = match trimmed.split_once(char::is_whitespace) {
            Some((word, rest)) => (word, rest.trim()),
            None => (trimmed, ""),
        };
        let needs_value = |what: &str| -> Result<String, String> {
            if rest.is_empty() {
                Err(format!("line {number}: `{word}` needs {what}"))
            } else {
                Ok(rest.to_string())
            }
        };
        let line = match word {
            "expect_status" => {
                let code = needs_value("an HTTP status code")?;
                ScriptLine::ExpectStatus(
                    code.parse().map_err(|_| {
                        format!("line {number}: `{code}` is not an HTTP status code")
                    })?,
                )
            }
            "expect_text" => ScriptLine::ExpectText(needs_value("the text to find")?),
            "expect_error" => ScriptLine::ExpectError(needs_value("an error code")?),
            "snapshot" => {
                let name = needs_value("a snapshot name")?;
                if !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                {
                    return Err(format!(
                        "line {number}: snapshot name `{name}` may use only letters, digits, _ and -"
                    ));
                }
                ScriptLine::Snapshot(name)
            }
            _ => ScriptLine::Command(trimmed.to_string()),
        };
        lines.push(NumberedLine { number, line });
    }
    Ok(lines)
}

/// Where snapshots go and where the live server is; `None` runs without snapshots.
#[derive(Debug, Clone)]
pub struct SnapshotTarget {
    /// `http://127.0.0.1:<port>`, serving the same router.
    pub base_url: String,
    pub folder: PathBuf,
}

/// The page a script is on.
#[derive(Debug, Clone)]
struct CurrentPage {
    path: String,
    status: StatusCode,
    body: String,
}

/// A failed command waiting for `expect_error`.
#[derive(Debug, Clone)]
struct PendingError {
    line_number: usize,
    code: String,
    message: String,
}

/// Runs a parsed script against `router`. Returns the PNG paths written, or the first failure.
pub async fn run_script(
    router: &Router,
    lines: &[NumberedLine],
    snapshots: Option<&SnapshotTarget>,
) -> Result<Vec<PathBuf>, String> {
    let mut current: Option<CurrentPage> = None;
    let mut pending_error: Option<PendingError> = None;
    let mut written = Vec::new();
    for NumberedLine { number, line } in lines {
        let number = *number;
        if let Some(error) = &pending_error
            && !matches!(line, ScriptLine::ExpectError(_))
        {
            return Err(format!(
                "line {}: command failed with `{}`: {} (add `expect_error {}` if that is intended)",
                error.line_number, error.code, error.message, error.code
            ));
        }
        match line {
            ScriptLine::Command(command_line) => {
                println!("line {number}: {command_line}");
                let (status, body) =
                    send(router, Method::POST, "/api/v1/commands", Some(command_line)).await?;
                if status != StatusCode::OK {
                    let error: serde_json::Value = serde_json::from_str(&body)
                        .map_err(|_| format!("line {number}: command answered {status} with a body that is not JSON: {body}"))?;
                    pending_error = Some(PendingError {
                        line_number: number,
                        code: error["error"]["code"].as_str().unwrap_or("").to_string(),
                        message: error["error"]["message"].as_str().unwrap_or("").to_string(),
                    });
                    continue;
                }
                let outcome: CommandOutcome = serde_json::from_str(&body).map_err(|error| {
                    format!("line {number}: unexpected command answer {body}: {error}")
                })?;
                current = Some(match outcome {
                    CommandOutcome::Page { path } => {
                        let (status, body) = send(router, Method::GET, &path, None).await?;
                        CurrentPage { path, status, body }
                    }
                    CommandOutcome::Health { .. } => CurrentPage {
                        path: "/health".to_string(),
                        status,
                        body,
                    },
                });
            }
            ScriptLine::ExpectError(code) => {
                let Some(error) = pending_error.take() else {
                    return Err(format!(
                        "line {number}: expect_error {code}, but the previous command succeeded"
                    ));
                };
                if &error.code != code {
                    return Err(format!(
                        "line {number}: expected error `{code}`, got `{}`: {}",
                        error.code, error.message
                    ));
                }
                println!(
                    "line {number}: got the expected error `{code}`: {}",
                    error.message
                );
            }
            ScriptLine::ExpectStatus(code) => {
                let page = current_page(&current, number)?;
                if page.status.as_u16() != *code {
                    return Err(format!(
                        "line {number}: {} answered {}, expected {code}",
                        page.path, page.status
                    ));
                }
            }
            ScriptLine::ExpectText(text) => {
                let page = current_page(&current, number)?;
                if !page.body.contains(text.as_str()) {
                    return Err(format!(
                        "line {number}: {} does not contain `{text}`",
                        page.path
                    ));
                }
            }
            ScriptLine::Snapshot(name) => {
                let page = current_page(&current, number)?;
                let Some(target) = snapshots else {
                    return Err(format!(
                        "line {number}: `snapshot` needs a live server; run the script with `retreat_site run-script`"
                    ));
                };
                let output = target.folder.join(format!("{name}.png"));
                let browser = find_browser()?;
                let url = format!("{}{}", target.base_url, page.path);
                println!(
                    "line {number}: snapshot {} of {url} with {}",
                    output.display(),
                    browser.display()
                );
                // The capture blocks on the browser; the server must keep answering meanwhile.
                let output_for_capture = output.clone();
                tokio::task::spawn_blocking(move || {
                    capture_page_png(&browser, &url, &output_for_capture)
                })
                .await
                .map_err(|error| format!("line {number}: snapshot task failed: {error}"))?
                .map_err(|error| format!("line {number}: {error}"))?;
                written.push(output);
            }
        }
    }
    if let Some(error) = pending_error {
        return Err(format!(
            "line {}: command failed with `{}`: {} (add `expect_error {}` if that is intended)",
            error.line_number, error.code, error.message, error.code
        ));
    }
    Ok(written)
}

fn current_page(current: &Option<CurrentPage>, number: usize) -> Result<&CurrentPage, String> {
    current.as_ref().ok_or_else(|| {
        format!(
            "line {number}: no page is open yet; run a page command such as `site.home.open` first"
        )
    })
}

/// Sends one request to the router in-process and returns status and body text.
async fn send(
    router: &Router,
    method: Method,
    path: &str,
    command_line: Option<&str>,
) -> Result<(StatusCode, String), String> {
    let mut request = Request::builder().method(method).uri(path);
    let body = match command_line {
        Some(line) => {
            request = request.header("content-type", "application/json");
            let json = serde_json::to_string(&CommandRequest {
                line: line.to_string(),
            })
            .map_err(|error| format!("cannot encode the command: {error}"))?;
            Body::from(json)
        }
        None => Body::empty(),
    };
    let request = request
        .body(body)
        .map_err(|error| format!("cannot build a request for {path}: {error}"))?;
    let response = router
        .clone()
        .oneshot(request)
        .await
        .map_err(|error| format!("request to {path} failed: {error}"))?;
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .map_err(|error| format!("cannot read the answer of {path}: {error}"))?
        .to_bytes();
    Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
}

/// Reads and parses a script file.
pub fn load_script(path: &Path) -> Result<Vec<NumberedLine>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read script {}: {error}", path.display()))?;
    parse_script(&text).map_err(|error| format!("{}: {error}", path.display()))
}
