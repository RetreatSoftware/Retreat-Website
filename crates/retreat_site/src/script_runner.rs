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
//! - `snapshot <name> [height]`  writes a PNG of the current page to `<snapshot dir>/<name>.png`
//!   (`browser_snapshot`; 1280 wide, `height` pixels tall, default 800, for a page whose part to check is
//!   below the fold); needs a live server (`retreat_site run-script`).
//! - `remember <name> <field>`   keeps a top-level field of the previous command's JSON answer (e.g.
//!   `remember key created.server_key`, dotted for nested fields); later lines use it as `${name}`. This
//!   is how a script uses values the site makes at random (server keys, play tokens) and stays
//!   deterministic in what it checks.
//!
//! Owner commands (`site.owner.*`, `CommandAction::is_owner_only`) run directly against the script's
//! database (`owner_commands`), like the `retreat_site owner` CLI; every other command goes through HTTP.
//!
//! The script acts like one browser: it keeps the cookies the site sets (session and CSRF), sends them on
//! every request, and sends the CSRF token as the `x-retreat-csrf` header with every command, so a
//! signed-in script sees the signed-in pages. It starts with `GET /api/v1/session` to get its CSRF cookie.
//! A snapshot renders exactly the HTML this script's session received: the HTML is written to a temporary
//! file with a `<base href>` pointing at the live server (so stylesheets load from it) and that file is
//! captured. A headless `--screenshot` browser cannot carry the script's session cookie itself.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use crate::app::{AppState, CommandOutcome, CommandRequest, router};
use crate::browser_snapshot::{
    SNAPSHOT_HEIGHT, SNAPSHOT_MAX_HEIGHT, capture_page_png, find_browser,
};
use crate::commands::parse_command_line;
use crate::owner_commands::execute_owner_command;
use crate::session_tokens::{CSRF_COOKIE, CSRF_HEADER};

/// One parsed script line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptLine {
    Command(String),
    ExpectStatus(u16),
    ExpectText(String),
    ExpectError(String),
    /// `snapshot <name> [height]`.
    Snapshot {
        name: String,
        height: u32,
    },
    /// `remember <name> <field>`.
    Remember {
        name: String,
        field: String,
    },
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
                let value = needs_value("a snapshot name")?;
                let (name, height) = match value.split_once(char::is_whitespace) {
                    None => (value.clone(), SNAPSHOT_HEIGHT),
                    Some((name, height)) => {
                        let height: u32 = height.trim().parse().ok().filter(|height| {
                            (SNAPSHOT_HEIGHT..=SNAPSHOT_MAX_HEIGHT).contains(height)
                        }).ok_or_else(|| {
                            format!(
                                "line {number}: snapshot height `{}` must be a number of pixels from                                  {SNAPSHOT_HEIGHT} to {SNAPSHOT_MAX_HEIGHT}",
                                height.trim()
                            )
                        })?;
                        (name.to_string(), height)
                    }
                };
                if !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                {
                    return Err(format!(
                        "line {number}: snapshot name `{name}` may use only letters, digits, _ and -"
                    ));
                }
                ScriptLine::Snapshot { name, height }
            }
            "remember" => {
                let value = needs_value("a name and a field")?;
                let Some((name, field)) = value.split_once(char::is_whitespace) else {
                    return Err(format!(
                        "line {number}: `remember` needs a name and a field, e.g. `remember key created.server_key`"
                    ));
                };
                if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    return Err(format!(
                        "line {number}: remember name `{name}` may use only letters, digits and _"
                    ));
                }
                ScriptLine::Remember {
                    name: name.to_string(),
                    field: field.trim().to_string(),
                }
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

/// Replaces every `${name}` in `line` with a remembered value. Pure. An unknown name is an error.
pub fn substitute_remembered(
    line: &str,
    remembered: &BTreeMap<String, String>,
) -> Result<String, String> {
    let mut result = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(start) = rest.find("${") {
        result.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after
            .find('}')
            .ok_or_else(|| format!("`${{` without a closing `}}` in `{line}`"))?;
        let name = &after[..end];
        let value = remembered.get(name).ok_or_else(|| {
            format!("`${{{name}}}` was not remembered; add `remember {name} <field>` after the command that answers it")
        })?;
        result.push_str(value);
        rest = &after[end + 1..];
    }
    result.push_str(rest);
    Ok(result)
}

/// The text of a (dotted) field of a JSON answer: a string as is, any other value as JSON.
pub fn json_field(answer: &serde_json::Value, field: &str) -> Option<String> {
    let mut value = answer;
    for part in field.split('.') {
        value = value.get(part)?;
    }
    Some(match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    })
}

/// Runs a parsed script against the site of `state`. Returns the PNG paths written, or the first failure.
pub async fn run_script(
    state: &AppState,
    lines: &[NumberedLine],
    snapshots: Option<&SnapshotTarget>,
) -> Result<Vec<PathBuf>, String> {
    let router = &router(state.clone());
    let mut current: Option<CurrentPage> = None;
    let mut pending_error: Option<PendingError> = None;
    let mut written = Vec::new();
    let mut browser = ScriptBrowser::default();
    let mut remembered: BTreeMap<String, String> = BTreeMap::new();
    let mut last_answer: Option<serde_json::Value> = None;
    send(router, &mut browser, Method::GET, "/api/v1/session", None).await?;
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
            ScriptLine::Command(written_line) => {
                let command_line = &substitute_remembered(written_line, &remembered)
                    .map_err(|error| format!("line {number}: {error}"))?;
                // Print the line as written: substituted values may be secrets (keys, tokens).
                println!("line {number}: {written_line}");
                let owner_only = parse_command_line(command_line)
                    .map(|call| call.command.action.is_owner_only())
                    .unwrap_or(false);
                let (status, body) = if owner_only {
                    match execute_owner_command(state, command_line).await {
                        Ok(outcome) => (
                            StatusCode::OK,
                            serde_json::to_string(&outcome).map_err(|error| {
                                format!("line {number}: cannot encode the answer: {error}")
                            })?,
                        ),
                        Err(error) => (
                            crate::app::status_of_error(error.code),
                            serde_json::json!({ "error": error }).to_string(),
                        ),
                    }
                } else {
                    send(
                        router,
                        &mut browser,
                        Method::POST,
                        "/api/v1/commands",
                        Some(command_line),
                    )
                    .await?
                };
                last_answer = serde_json::from_str(&body).ok();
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
                        let (status, body) =
                            send(router, &mut browser, Method::GET, &path, None).await?;
                        CurrentPage { path, status, body }
                    }
                    CommandOutcome::Health { .. } => CurrentPage {
                        path: "/health".to_string(),
                        status,
                        body,
                    },
                    CommandOutcome::PlayPage { path, html, .. } => CurrentPage {
                        path,
                        status,
                        body: html,
                    },
                    CommandOutcome::Account { .. }
                    | CommandOutcome::PlayerVerified { .. }
                    | CommandOutcome::GamesLoaded { .. }
                    | CommandOutcome::ServerKeyCreated { .. }
                    | CommandOutcome::ServerKeysRevoked { .. }
                    | CommandOutcome::LedgerChecked { .. }
                    | CommandOutcome::ItemTypesDeclared { .. }
                    | CommandOutcome::ItemGranted { .. }
                    | CommandOutcome::ItemConsumed { .. }
                    | CommandOutcome::PlayerItems { .. }
                    | CommandOutcome::Listed { .. }
                    | CommandOutcome::ListingCancelled { .. }
                    | CommandOutcome::Purchased { .. }
                    | CommandOutcome::BoardsDeclared { .. }
                    | CommandOutcome::ScoreReported { .. }
                    | CommandOutcome::Rankings { .. } => CurrentPage {
                        path: "/api/v1/commands".to_string(),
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
            ScriptLine::Remember { name, field } => {
                let answer = last_answer.as_ref().ok_or_else(|| {
                    format!("line {number}: `remember` needs a command answer before it; run a command first")
                })?;
                let value = json_field(answer, field).ok_or_else(|| {
                    format!("line {number}: the previous answer has no field `{field}`; the answer was {answer}")
                })?;
                remembered.insert(name.clone(), value);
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
            ScriptLine::Snapshot { name, height } => {
                let page = current_page(&current, number)?;
                let Some(target) = snapshots else {
                    return Err(format!(
                        "line {number}: `snapshot` needs a live server; run the script with `retreat_site run-script`"
                    ));
                };
                let output = target.folder.join(format!("{name}.png"));
                let html = page_html_for_snapshot(&page.body, &target.base_url).ok_or_else(|| {
                    format!(
                        "line {number}: `snapshot` needs an HTML page, but {} is not one; open a page first",
                        page.path
                    )
                })?;
                let html_file = std::env::temp_dir().join(format!(
                    "retreat-site-snapshot-{}-{name}.html",
                    std::process::id()
                ));
                std::fs::write(&html_file, html).map_err(|error| {
                    format!(
                        "line {number}: cannot write {}: {error}",
                        html_file.display()
                    )
                })?;
                let browser_path = find_browser()?;
                let url = file_url(&html_file);
                println!(
                    "line {number}: snapshot {} of {} (as this script's session sees it) with {}",
                    output.display(),
                    page.path,
                    browser_path.display()
                );
                // The capture blocks on the browser; the server must keep answering meanwhile.
                let output_for_capture = output.clone();
                let height = *height;
                let captured = tokio::task::spawn_blocking(move || {
                    capture_page_png(&browser_path, &url, &output_for_capture, height)
                })
                .await;
                let _ = std::fs::remove_file(&html_file);
                captured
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

/// The script's cookies, like one browser's cookie jar.
#[derive(Debug, Default)]
struct ScriptBrowser {
    cookies: BTreeMap<String, String>,
}

impl ScriptBrowser {
    fn cookie_header(&self) -> String {
        self.cookies
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Applies one `Set-Cookie` header: stores the cookie, or removes it when it is empty or `Max-Age=0`.
    fn apply_set_cookie(&mut self, set_cookie: &str) {
        let mut parts = set_cookie.split(';');
        let Some((name, value)) = parts.next().and_then(|pair| pair.split_once('=')) else {
            return;
        };
        let expired = parts.any(|attribute| attribute.trim().eq_ignore_ascii_case("max-age=0"));
        if expired || value.trim().is_empty() {
            self.cookies.remove(name.trim());
        } else {
            self.cookies
                .insert(name.trim().to_string(), value.trim().to_string());
        }
    }
}

/// The page HTML with a `<base href>` to the live server so its stylesheets and links resolve from a
/// file; `None` when the body is not an HTML page.
pub fn page_html_for_snapshot(body: &str, base_url: &str) -> Option<String> {
    let head_end = body.find("<head>")? + "<head>".len();
    Some(format!(
        "{}\n<base href=\"{base_url}/\">{}",
        &body[..head_end],
        &body[head_end..]
    ))
}

/// A `file:` URL for an absolute path (Windows `C:\\...` and Unix `/...`).
fn file_url(path: &Path) -> String {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = absolute.display().to_string().replace('\\', "/");
    if text.starts_with('/') {
        format!("file://{text}")
    } else {
        format!("file:///{text}")
    }
}

/// Sends one request to the router in-process with the script's cookies (and its CSRF token on POSTs),
/// keeps the cookies the answer sets, and returns status and body text.
async fn send(
    router: &Router,
    browser: &mut ScriptBrowser,
    method: Method,
    path: &str,
    command_line: Option<&str>,
) -> Result<(StatusCode, String), String> {
    let mut request = Request::builder().method(method).uri(path);
    if !browser.cookies.is_empty() {
        request = request.header("cookie", browser.cookie_header());
    }
    if let Some(csrf) = browser.cookies.get(CSRF_COOKIE) {
        request = request.header(CSRF_HEADER, csrf.as_str());
    }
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
    for set_cookie in response.headers().get_all("set-cookie") {
        if let Ok(text) = set_cookie.to_str() {
            browser.apply_set_cookie(text);
        }
    }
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
