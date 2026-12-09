//! Game server keys (WEBSITE_SPEC.md sections 5.2 and 9), the pure part. A key is
//! `rsk_` + 64 lowercase hex characters (32 random bytes). It is shown once when created; the database
//! keeps only its SHA-256. Game servers send it as `Authorization: Bearer <key>`.

use sha2::{Digest, Sha256};

use crate::session_tokens::to_hex;

pub const SERVER_KEY_PREFIX: &str = "rsk_";
pub const SERVER_KEY_RANDOM_BYTES: usize = 32;

/// A new random key.
pub fn new_server_key() -> Result<String, String> {
    let mut bytes = [0u8; SERVER_KEY_RANDOM_BYTES];
    getrandom::fill(&mut bytes)
        .map_err(|error| format!("the operating system gave no random key: {error}"))?;
    Ok(format!("{SERVER_KEY_PREFIX}{}", to_hex(&bytes)))
}

/// True when `key` has the shape `new_server_key` makes.
pub fn is_well_formed_server_key(key: &str) -> bool {
    key.strip_prefix(SERVER_KEY_PREFIX).is_some_and(|hex| {
        hex.len() == 2 * SERVER_KEY_RANDOM_BYTES
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// The stored form of a key.
pub fn server_key_sha256(key: &str) -> Vec<u8> {
    Sha256::digest(key.as_bytes()).to_vec()
}

/// The key of an `Authorization: Bearer <key>` header value, if it has that shape.
pub fn bearer_key(authorization: &str) -> Option<&str> {
    authorization
        .strip_prefix("Bearer ")
        .map(str::trim)
        .filter(|key| !key.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_keys_are_well_formed_and_unique() {
        let first = new_server_key().unwrap();
        let second = new_server_key().unwrap();
        assert!(is_well_formed_server_key(&first), "{first}");
        assert_ne!(first, second);
        assert_eq!(server_key_sha256(&first).len(), 32);
        assert_ne!(server_key_sha256(&first), server_key_sha256(&second));
    }

    #[test]
    fn malformed_keys_and_headers_are_recognized() {
        assert!(!is_well_formed_server_key("rsk_abc"));
        assert!(!is_well_formed_server_key(&format!(
            "xyz_{}",
            "a".repeat(64)
        )));
        assert!(!is_well_formed_server_key(&format!(
            "rsk_{}",
            "A".repeat(64)
        )));
        assert_eq!(bearer_key("Bearer rsk_1"), Some("rsk_1"));
        assert_eq!(bearer_key("Bearer "), None);
        assert_eq!(bearer_key("Basic abc"), None);
    }
}
