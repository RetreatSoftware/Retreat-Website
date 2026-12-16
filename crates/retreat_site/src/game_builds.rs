//! Static game builds (decision D7): `GET /builds/<path>` serves files from the builds folder, which holds
//! one folder per build (`stub/` is the stub build of the seeded games; step 8 adds the arena shooter's
//! release web build). The folder is `RETREAT_BUILDS_DIR`, or `crates/retreat_site/game_builds` of the
//! source tree the binary was built from.
//!
//! Builds are trusted code: only the owner registers games (decision D6). They are served from the site's
//! own origin with `Referrer-Policy: no-referrer`. When third-party builds arrive (Forge publishing), serve
//! builds from a separate origin instead.

use std::path::{Path, PathBuf};

/// The builds folder of this process.
pub fn default_builds_dir() -> PathBuf {
    match std::env::var_os("RETREAT_BUILDS_DIR") {
        Some(folder) => PathBuf::from(folder),
        None => Path::new(env!("CARGO_MANIFEST_DIR")).join("game_builds"),
    }
}

/// The file under `root` that the request path `relative` (the part after `/builds/`) names, or `None`
/// when it could leave `root` or is not a plain relative path: empty parts, `.`, `..`, backslashes, a
/// drive or a leading slash are refused. Pure (does not touch the disk).
pub fn build_file_path(root: &Path, relative: &str) -> Option<PathBuf> {
    if relative.is_empty() || relative.contains('\\') || relative.contains(':') {
        return None;
    }
    let mut path = root.to_path_buf();
    for part in relative.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        path.push(part);
    }
    Some(path)
}

/// The compressed copies a build may hold beside a file (`<file>.br`, `<file>.gz`, written by the engine's web build),
/// best first: `(Content-Encoding, suffix)`. The site compresses nothing itself.
pub const COMPRESSED_COPIES: [(&str, &str); 2] = [("br", ".br"), ("gzip", ".gz")];

/// Whether an `Accept-Encoding` value allows `coding`: listed (or `*`) and not refused with `q=0`.
pub fn accepts_encoding(accept_encoding: &str, coding: &str) -> bool {
    // The coding named itself decides; `*` only when it is not named.
    let mut any = false;
    for item in accept_encoding.split(',') {
        let mut parts = item.split(';');
        let name = parts.next().unwrap_or_default().trim();
        let refused = parts.any(|parameter| {
            parameter
                .trim()
                .strip_prefix("q=")
                .and_then(|quality| quality.trim().parse::<f32>().ok())
                .is_some_and(|quality| quality <= 0.0)
        });
        if name.eq_ignore_ascii_case(coding) {
            return !refused;
        }
        any = any || (name == "*" && !refused);
    }
    any
}

/// The path of a file's compressed copy.
pub fn compressed_copy(file: &Path, suffix: &str) -> PathBuf {
    let mut name = file.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// The `Content-Type` of a build file by its extension; `None` for types the site does not serve.
pub fn content_type_of(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "webm" => "video/webm",
        "mp4" => "video/mp4",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "bin" => "application/octet-stream",
        _ => return None,
    })
}

/// The name of a game server's offer beside its build (`retreat-server.json`). The Rust server writes its port and
/// certificate hash there at every start (`--server-offer-file`); a C++ server is named by the relay instead
/// (`relay.rs`: `{"server_id"}`).
pub const SERVER_OFFER_FILE_NAME: &str = "retreat-server.json";

/// Whether a build file must never be cached: the server offer changes at every game server start
/// (build step 8), so a cached copy would join with an old certificate hash. Other files may be.
pub fn is_never_cached(path: &Path) -> bool {
    path.file_name().and_then(|name| name.to_str()) == Some(SERVER_OFFER_FILE_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_stay_inside_the_builds_folder() {
        let root = Path::new("/srv/builds");
        assert_eq!(
            build_file_path(root, "stub/index.html"),
            Some(PathBuf::from("/srv/builds/stub/index.html"))
        );
        for bad in [
            "",
            "../etc/passwd",
            "stub/../../x",
            "stub//x",
            "./x",
            "stub\\x",
            "C:/x",
            "stub/",
        ] {
            assert_eq!(build_file_path(root, bad), None, "{bad}");
        }
    }

    #[test]
    fn only_the_server_offer_is_never_cached() {
        assert!(is_never_cached(Path::new(
            "/srv/builds/arena/retreat-server.json"
        )));
        assert!(!is_never_cached(Path::new("/srv/builds/arena/index.html")));
        assert!(!is_never_cached(Path::new("/srv/builds/arena/other.json")));
    }

    #[test]
    fn only_known_types_are_served() {
        assert_eq!(
            content_type_of(Path::new("a/index.html")),
            Some("text/html; charset=utf-8")
        );
        assert_eq!(
            content_type_of(Path::new("a/game.WASM")),
            Some("application/wasm")
        );
        assert_eq!(content_type_of(Path::new("a/secret.toml")), None);
        assert_eq!(content_type_of(Path::new("a/noextension")), None);
    }

    #[test]
    fn the_named_coding_decides_before_the_star() {
        assert!(accepts_encoding("gzip, br", "br"));
        assert!(accepts_encoding("*", "br"));
        assert!(!accepts_encoding("br;q=0, *", "br"));
        assert!(!accepts_encoding("identity", "br"));
    }
}
