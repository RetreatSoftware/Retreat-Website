//! Play tokens (WEBSITE_SPEC.md section 5.1), the pure part: format, signature, expiry and game checks.
//! `game_access.rs` stores and spends them; the database makes them single-use.
//!
//! Format (ASCII, about 150 characters, far below the engine's `MAX_IDENTITY_TOKEN_BYTES` of 512):
//!
//!   rpt1.<game_id>.<expires_unix>.<nonce: 32 hex>.<signature: 64 hex>
//!
//! The signature is HMAC-SHA256 with the `play_token_signing` platform secret over everything before the
//! last dot. The account is not in the token: the database row binds the token to its account and game.
//! A token is a claim until the platform verifies it (`POST /api/v1/game/verify-token`).

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::session_tokens::to_hex;

/// How long a play token is valid: 5 minutes from issue (spec 5.1).
pub const PLAY_TOKEN_LIFETIME_SECS: i64 = 5 * 60;
/// The format tag; a new format gets a new tag.
pub const PLAY_TOKEN_PREFIX: &str = "rpt1";
/// Random bytes in the nonce.
pub const NONCE_BYTES: usize = 16;

/// What a well-signed token says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayTokenClaims {
    pub game_id: i64,
    pub expires_unix: i64,
}

/// Why `check_play_token` refused a token (checked in this order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayTokenRefusal {
    /// Wrong shape or wrong signature: not a token this platform issued.
    Invalid,
    /// Issued for another game than the one asking.
    WrongGame,
    /// Its 5 minutes are over.
    Expired,
}

type HmacSha256 = Hmac<Sha256>;

fn signature_hex(key: &[u8], payload: &str) -> String {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC-SHA256 accepts a key of any length");
    mac.update(payload.as_bytes());
    to_hex(&mac.finalize().into_bytes())
}

/// Builds a signed token. `nonce` is `NONCE_BYTES` random bytes (the caller draws them).
pub fn sign_play_token(
    key: &[u8],
    game_id: i64,
    expires_unix: i64,
    nonce: &[u8; NONCE_BYTES],
) -> String {
    let payload = format!(
        "{PLAY_TOKEN_PREFIX}.{game_id}.{expires_unix}.{}",
        to_hex(nonce)
    );
    let signature = signature_hex(key, &payload);
    format!("{payload}.{signature}")
}

/// Reads and checks a token for the game `expected_game_id` at `now_unix` (the database clock).
/// Signature first (a forged token says nothing), then the game, then the expiry. Pure.
pub fn check_play_token(
    key: &[u8],
    token: &str,
    expected_game_id: i64,
    now_unix: i64,
) -> Result<PlayTokenClaims, PlayTokenRefusal> {
    let claims = verify_signature(key, token).ok_or(PlayTokenRefusal::Invalid)?;
    if claims.game_id != expected_game_id {
        return Err(PlayTokenRefusal::WrongGame);
    }
    if now_unix >= claims.expires_unix {
        return Err(PlayTokenRefusal::Expired);
    }
    Ok(claims)
}

fn is_lower_hex(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The claims of a token whose shape and signature are right, else `None`.
fn verify_signature(key: &[u8], token: &str) -> Option<PlayTokenClaims> {
    let (payload, signature) = token.rsplit_once('.')?;
    let parts: Vec<&str> = payload.split('.').collect();
    let [prefix, game_id, expires, nonce] = parts.as_slice() else {
        return None;
    };
    if *prefix != PLAY_TOKEN_PREFIX
        || !is_lower_hex(nonce, 2 * NONCE_BYTES)
        || !is_lower_hex(signature, 64)
    {
        return None;
    }
    let canonical_number = |text: &str| -> Option<i64> {
        let number: i64 = text.parse().ok()?;
        (number.to_string() == text).then_some(number)
    };
    let game_id = canonical_number(game_id)?;
    let expires_unix = canonical_number(expires)?;
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC-SHA256 accepts a key of any length");
    mac.update(payload.as_bytes());
    let signature_bytes = hex_to_bytes(signature)?;
    // Constant-time comparison.
    mac.verify_slice(&signature_bytes).ok()?;
    Some(PlayTokenClaims {
        game_id,
        expires_unix,
    })
}

fn hex_to_bytes(text: &str) -> Option<Vec<u8>> {
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(text.get(index..index + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &[u8] = b"test signing key";
    const NONCE: [u8; NONCE_BYTES] = [7; NONCE_BYTES];

    #[test]
    fn a_signed_token_checks_out_for_its_game_until_it_expires() {
        let token = sign_play_token(KEY, 42, 1_000, &NONCE);
        assert!(token.starts_with("rpt1.42.1000."), "{token}");
        assert!(token.len() < 512, "fits the engine's identity token limit");
        assert_eq!(
            check_play_token(KEY, &token, 42, 999),
            Ok(PlayTokenClaims {
                game_id: 42,
                expires_unix: 1_000
            })
        );
        assert_eq!(
            check_play_token(KEY, &token, 42, 1_000),
            Err(PlayTokenRefusal::Expired)
        );
        assert_eq!(
            check_play_token(KEY, &token, 43, 999),
            Err(PlayTokenRefusal::WrongGame)
        );
    }

    #[test]
    fn a_changed_or_foreign_token_is_invalid() {
        let token = sign_play_token(KEY, 42, 1_000, &NONCE);
        assert_eq!(
            check_play_token(b"other key", &token, 42, 0),
            Err(PlayTokenRefusal::Invalid)
        );
        // Moving the expiry or the game breaks the signature.
        let later = token.replacen(".1000.", ".9000.", 1);
        assert_eq!(
            check_play_token(KEY, &later, 42, 0),
            Err(PlayTokenRefusal::Invalid)
        );
        let other_game = token.replacen("rpt1.42.", "rpt1.43.", 1);
        assert_eq!(
            check_play_token(KEY, &other_game, 43, 0),
            Err(PlayTokenRefusal::Invalid)
        );
        for garbage in [
            "",
            "rpt1",
            "rpt1.42.1000.x.y",
            "rpt2.42.1000.00.00",
            &token.to_uppercase(),
        ] {
            assert_eq!(
                check_play_token(KEY, garbage, 42, 0),
                Err(PlayTokenRefusal::Invalid),
                "{garbage}"
            );
        }
        // Non-canonical numbers (leading zero, plus sign) are refused even with a valid signature.
        let padded = sign_play_token(KEY, 42, 1_000, &NONCE).replacen(".42.", ".042.", 1);
        assert_eq!(
            check_play_token(KEY, &padded, 42, 0),
            Err(PlayTokenRefusal::Invalid)
        );
    }

    #[test]
    fn nonces_make_tokens_differ() {
        assert_ne!(
            sign_play_token(KEY, 1, 5, &[1; NONCE_BYTES]),
            sign_play_token(KEY, 1, 5, &[2; NONCE_BYTES])
        );
    }
}
