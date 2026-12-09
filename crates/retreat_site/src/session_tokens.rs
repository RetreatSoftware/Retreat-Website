//! Session and CSRF tokens, the session lifetime rule, and the cookies that carry them. Pure except for
//! `new_random_token` (operating-system randomness).
//!
//! - A session token is 32 random bytes, sent to the browser as 64 hex characters in the HTTP-only cookie
//!   `SESSION_COOKIE`. The database stores only its SHA-256 (`account_session.token_sha256`), so a leaked
//!   database cannot sign anyone in.
//! - Sessions last `SESSION_LIFETIME_SECS` from sign-in (absolute, not sliding); sign-out deletes the row.
//! - The CSRF token is another 32 random bytes in the HTTP-only, SameSite=Strict cookie `CSRF_COOKIE`
//!   (double-submit: forms carry it in the hidden field `CSRF_FORM_FIELD`, the command API in the header
//!   `CSRF_HEADER`, and both must equal the cookie). See `csrf.rs`.

use sha2::{Digest, Sha256};

use crate::password_hashing::constant_time_eq;

pub const SESSION_COOKIE: &str = "retreat_session";
pub const CSRF_COOKIE: &str = "retreat_csrf";
pub const CSRF_FORM_FIELD: &str = "csrf_token";
pub const CSRF_HEADER: &str = "x-retreat-csrf";
/// 30 days.
pub const SESSION_LIFETIME_SECS: i64 = 30 * 24 * 60 * 60;
/// Random bytes in a session or CSRF token.
pub const TOKEN_BYTES: usize = 32;

/// A new random token as lowercase hex (`2 * TOKEN_BYTES` characters).
pub fn new_random_token() -> Result<String, String> {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes)
        .map_err(|error| format!("the operating system gave no random token: {error}"))?;
    Ok(to_hex(&bytes))
}

/// True when `token` has the shape `new_random_token` makes (64 lowercase hex characters).
pub fn is_well_formed_token(token: &str) -> bool {
    token.len() == 2 * TOKEN_BYTES
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The SHA-256 of a session token, the only form the database stores.
pub fn token_sha256(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

/// True while a session whose `expires_at` (Unix seconds) has not passed at `now` (Unix seconds).
pub fn session_is_active(expires_at_unix: i64, now_unix: i64) -> bool {
    now_unix < expires_at_unix
}

/// True when two tokens are equal, compared in constant time.
pub fn tokens_match(first: &str, second: &str) -> bool {
    constant_time_eq(first.as_bytes(), second.as_bytes())
}

/// Lowercase hex of bytes.
pub fn to_hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

/// The value of cookie `name` in a `Cookie` request header (`a=1; b=2`), if present.
pub fn cookie_value(cookie_header: &str, name: &str) -> Option<String> {
    cookie_header.split(';').find_map(|pair| {
        let (key, value) = pair.trim().split_once('=')?;
        (key.trim() == name).then(|| value.trim().to_string())
    })
}

/// `Set-Cookie` for the session cookie: HTTP-only, SameSite=Lax (sent on top-level navigation from
/// other sites, so a link to the site keeps the visitor signed in), lifetime `SESSION_LIFETIME_SECS`.
/// No `Secure` yet: the site is served over plain HTTP on localhost until the first managed host;
/// adding `Secure` there is recorded in Retreat-Website/CLAUDE.md.
pub fn session_set_cookie(token: &str) -> String {
    format!(
        "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={SESSION_LIFETIME_SECS}"
    )
}

/// `Set-Cookie` that deletes the session cookie (sign-out).
pub fn session_clear_cookie() -> String {
    format!("{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0")
}

/// `Set-Cookie` for the CSRF cookie: HTTP-only (pages render the token into forms; agents read it from
/// `GET /api/v1/session`), SameSite=Strict, same lifetime as a session.
pub fn csrf_set_cookie(token: &str) -> String {
    format!(
        "{CSRF_COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={SESSION_LIFETIME_SECS}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_tokens_are_well_formed_and_differ() {
        let first = new_random_token().unwrap();
        let second = new_random_token().unwrap();
        assert!(is_well_formed_token(&first), "{first}");
        assert_ne!(first, second);
        assert!(!is_well_formed_token("abc"));
        assert!(!is_well_formed_token(&"G".repeat(64)));
        assert!(!is_well_formed_token(&"A".repeat(64)));
    }

    #[test]
    fn token_hash_is_sha256() {
        assert_eq!(
            to_hex(&token_sha256("abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn session_expiry_is_exclusive_of_the_expiry_second() {
        assert!(session_is_active(1000, 999));
        assert!(!session_is_active(1000, 1000));
        assert!(!session_is_active(1000, 5000));
    }

    #[test]
    fn cookies_are_read_from_the_header() {
        let header = "a=1; retreat_session=abc ;retreat_csrf=def";
        assert_eq!(cookie_value(header, SESSION_COOKIE).as_deref(), Some("abc"));
        assert_eq!(cookie_value(header, CSRF_COOKIE).as_deref(), Some("def"));
        assert_eq!(cookie_value(header, "missing"), None);
        assert_eq!(cookie_value("", SESSION_COOKIE), None);
    }

    #[test]
    fn set_cookies_carry_the_security_attributes() {
        let session = session_set_cookie("t");
        assert!(session.starts_with("retreat_session=t;"));
        assert!(session.contains("HttpOnly") && session.contains("SameSite=Lax"));
        assert!(session_clear_cookie().contains("Max-Age=0"));
        let csrf = csrf_set_cookie("c");
        assert!(csrf.contains("HttpOnly") && csrf.contains("SameSite=Strict"));
    }

    #[test]
    fn tokens_match_compares_whole_tokens() {
        assert!(tokens_match("abc", "abc"));
        assert!(!tokens_match("abc", "abx"));
        assert!(!tokens_match("abc", ""));
    }
}
