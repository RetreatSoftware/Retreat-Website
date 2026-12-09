//! PNG snapshots of pages through a headless Chrome or Edge (`--headless --screenshot`), no Node or
//! driver needed. Each capture uses a fresh browser profile in the temp folder and deletes it after,
//! on success, failure and timeout (root CLAUDE.md browser rules). The browser draws with whatever
//! renderer it picks (the PC's GPU when it has one); the run prints which browser it used.
//!
//! Finding the browser: `RETREAT_BROWSER` (path to the executable), else the usual Chrome, Edge and
//! Chromium install paths of Windows and Linux.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Snapshot size in CSS pixels: a common desktop window. A script may ask for a taller window
/// (`snapshot <name> <height>`, at most `SNAPSHOT_MAX_HEIGHT`) to capture a long page whole.
pub const SNAPSHOT_WIDTH: u32 = 1280;
pub const SNAPSHOT_HEIGHT: u32 = 800;
pub const SNAPSHOT_MAX_HEIGHT: u32 = 4000;
/// A capture taking longer than this is killed and fails.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(60);

const BROWSER_CANDIDATES: &[&str] = &[
    "C:/Program Files/Google/Chrome/Application/chrome.exe",
    "C:/Program Files (x86)/Google/Chrome/Application/chrome.exe",
    "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
    "C:/Program Files/Microsoft/Edge/Application/msedge.exe",
    "/usr/bin/google-chrome",
    "/usr/bin/google-chrome-stable",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
];

/// The browser executable to capture with.
pub fn find_browser() -> Result<PathBuf, String> {
    if let Ok(path) = std::env::var("RETREAT_BROWSER") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!(
            "RETREAT_BROWSER is {} but no such file exists",
            path.display()
        ));
    }
    BROWSER_CANDIDATES
        .iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
        .ok_or_else(|| {
            format!(
                "no Chrome or Edge found (looked in: {}). Install Chrome or set RETREAT_BROWSER to its executable.",
                BROWSER_CANDIDATES.join(", ")
            )
        })
}

/// Loads `url` in a headless browser and writes a PNG of the window (`SNAPSHOT_WIDTH` x `height`) to
/// `output_png`.
pub fn capture_page_png(
    browser: &Path,
    url: &str,
    output_png: &Path,
    height: u32,
) -> Result<(), String> {
    if let Some(folder) = output_png.parent() {
        std::fs::create_dir_all(folder)
            .map_err(|error| format!("cannot create {}: {error}", folder.display()))?;
    }
    // Chrome resolves a relative --screenshot path against its own folder, not ours: pass it absolute.
    let output_png = &std::path::absolute(output_png)
        .map_err(|error| format!("cannot make {} absolute: {error}", output_png.display()))?;
    let _ = std::fs::remove_file(output_png);
    let profile_dir = std::env::temp_dir().join(format!(
        "retreat-site-browser-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let result = run_capture(browser, url, output_png, &profile_dir, height);
    delete_profile(&profile_dir);
    result?;
    let size = std::fs::metadata(output_png)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    if size == 0 {
        return Err(format!(
            "the browser exited but wrote no picture at {}",
            output_png.display()
        ));
    }
    Ok(())
}

fn run_capture(
    browser: &Path,
    url: &str,
    output_png: &Path,
    profile_dir: &Path,
    height: u32,
) -> Result<(), String> {
    let mut child = Command::new(browser)
        .arg("--headless=new")
        .arg("--hide-scrollbars")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-extensions")
        .arg(format!("--user-data-dir={}", profile_dir.display()))
        .arg(format!("--window-size={SNAPSHOT_WIDTH},{height}"))
        .arg(format!("--screenshot={}", output_png.display()))
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("cannot start {}: {error}", browser.display()))?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                return Err(format!(
                    "{} exited with {status} while capturing {url}",
                    browser.display()
                ));
            }
            Ok(None) if started.elapsed() > CAPTURE_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "capturing {url} took over {} s; the browser was killed",
                    CAPTURE_TIMEOUT.as_secs()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(error) => return Err(format!("cannot wait for the browser: {error}")),
        }
    }
}

/// Deletes the profile folder; Windows may still hold files for a moment after the browser exits.
fn delete_profile(profile_dir: &Path) {
    for _ in 0..40 {
        if !profile_dir.exists() || std::fs::remove_dir_all(profile_dir).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    eprintln!(
        "browser_snapshot: could not delete the profile {}; delete it by hand",
        profile_dir.display()
    );
}
