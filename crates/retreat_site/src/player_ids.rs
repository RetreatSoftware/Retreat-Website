//! Per-game player ids (WEBSITE_SPEC.md section 5.1), pure. A game learns a stable, opaque id for each
//! player, never the account id, and two games get unrelated ids for the same account, so games cannot
//! correlate players across games.
//!
//!   player_id = "p_" + first 16 bytes, as hex, of HMAC-SHA256(player_id_derivation secret,
//!                                                              "retreat-player-id-v1|<game_id>|<account_id>")
//!
//! Stable as long as the `player_id_derivation` platform secret never changes (it never may).

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::session_tokens::to_hex;

/// Prefix of every player id, so logs show what kind of id it is.
pub const PLAYER_ID_PREFIX: &str = "p_";
/// Bytes of the HMAC kept (128 bits: no collisions in practice).
pub const PLAYER_ID_BYTES: usize = 16;

/// The player id of `account_id` in `game_id`.
pub fn derive_player_id(secret: &[u8], game_id: i64, account_id: i64) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret).expect("HMAC-SHA256 accepts a key of any length");
    mac.update(format!("retreat-player-id-v1|{game_id}|{account_id}").as_bytes());
    let digest = mac.finalize().into_bytes();
    format!("{PLAYER_ID_PREFIX}{}", to_hex(&digest[..PLAYER_ID_BYTES]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_stable_per_game_and_differ_across_games_and_accounts() {
        let secret = b"secret";
        let id = derive_player_id(secret, 1, 7);
        assert_eq!(id, derive_player_id(secret, 1, 7), "stable");
        assert_eq!(id.len(), PLAYER_ID_PREFIX.len() + 2 * PLAYER_ID_BYTES);
        assert!(id.starts_with("p_"));
        assert_ne!(
            id,
            derive_player_id(secret, 2, 7),
            "another game sees another id"
        );
        assert_ne!(id, derive_player_id(secret, 1, 8), "another account");
        assert_ne!(
            id,
            derive_player_id(b"other", 1, 7),
            "depends on the secret"
        );
    }

    #[test]
    fn game_and_account_cannot_be_swapped() {
        assert_ne!(derive_player_id(b"s", 12, 3), derive_player_id(b"s", 1, 23));
    }
}
