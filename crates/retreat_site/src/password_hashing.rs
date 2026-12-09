//! Password hashing with Argon2id (WEBSITE_SPEC.md section 9: a modern memory-hard hash).
//!
//! Parameters are the OWASP Password Storage Cheat Sheet's Argon2id minimum: 19 MiB memory, 2 iterations,
//! 1 lane, a 16-byte random salt and a 32-byte output. Each stored hash keeps its own parameters
//! (`account_password` columns), so raising them later only affects new hashes; `verify_password`
//! always uses the stored ones.

use argon2::{Algorithm, Argon2, Params, Version};

/// The name stored in `account_password.algorithm`.
pub const PASSWORD_ALGORITHM: &str = "argon2id-v19";
pub const ARGON2_MEMORY_KIB: u32 = 19 * 1024;
pub const ARGON2_ITERATIONS: u32 = 2;
pub const ARGON2_PARALLELISM: u32 = 1;
pub const PASSWORD_SALT_BYTES: usize = 16;
pub const PASSWORD_HASH_BYTES: usize = 32;

/// A stored password: everything needed to verify it later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPassword {
    pub algorithm: String,
    pub memory_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
    pub salt: Vec<u8>,
    pub hash: Vec<u8>,
}

/// Hashes `password` with a fresh random salt and the current parameters. CPU-heavy (tens of
/// milliseconds): call it from `tokio::task::spawn_blocking`.
pub fn hash_password(password: &str) -> Result<StoredPassword, String> {
    let mut salt = vec![0u8; PASSWORD_SALT_BYTES];
    getrandom::fill(&mut salt)
        .map_err(|error| format!("the operating system gave no random salt: {error}"))?;
    hash_password_with(
        password,
        &salt,
        ARGON2_MEMORY_KIB,
        ARGON2_ITERATIONS,
        ARGON2_PARALLELISM,
    )
}

/// Hashes with explicit salt and parameters (used by `hash_password`, `verify_password` and tests).
pub fn hash_password_with(
    password: &str,
    salt: &[u8],
    memory_kib: u32,
    iterations: u32,
    parallelism: u32,
) -> Result<StoredPassword, String> {
    let params = Params::new(
        memory_kib,
        iterations,
        parallelism,
        Some(PASSWORD_HASH_BYTES),
    )
    .map_err(|error| {
        format!("invalid Argon2 parameters m={memory_kib} t={iterations} p={parallelism}: {error}")
    })?;
    let mut hash = vec![0u8; PASSWORD_HASH_BYTES];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut hash)
        .map_err(|error| format!("Argon2 hashing failed: {error}"))?;
    Ok(StoredPassword {
        algorithm: PASSWORD_ALGORITHM.to_string(),
        memory_kib,
        iterations,
        parallelism,
        salt: salt.to_vec(),
        hash,
    })
}

/// True when `password` matches `stored`. Compares in constant time. CPU-heavy like `hash_password`.
pub fn verify_password(password: &str, stored: &StoredPassword) -> Result<bool, String> {
    if stored.algorithm != PASSWORD_ALGORITHM {
        return Err(format!(
            "stored password uses `{}`, this build knows only `{PASSWORD_ALGORITHM}`; add that algorithm to \
             password_hashing.rs",
            stored.algorithm
        ));
    }
    let candidate = hash_password_with(
        password,
        &stored.salt,
        stored.memory_kib,
        stored.iterations,
        stored.parallelism,
    )?;
    Ok(constant_time_eq(&candidate.hash, &stored.hash))
}

/// Byte equality whose running time does not depend on where the inputs differ (only on their length).
pub fn constant_time_eq(first: &[u8], second: &[u8]) -> bool {
    if first.len() != second.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in first.iter().zip(second) {
        difference |= a ^ b;
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_then_verify_round_trips() {
        let stored = hash_password("correct horse battery").unwrap();
        assert_eq!(stored.algorithm, PASSWORD_ALGORITHM);
        assert_eq!(stored.memory_kib, ARGON2_MEMORY_KIB);
        assert_eq!(stored.salt.len(), PASSWORD_SALT_BYTES);
        assert_eq!(stored.hash.len(), PASSWORD_HASH_BYTES);
        assert!(verify_password("correct horse battery", &stored).unwrap());
        assert!(!verify_password("correct horse batterY", &stored).unwrap());
    }

    #[test]
    fn same_password_gets_a_new_salt_each_time() {
        let first = hash_password("same password").unwrap();
        let second = hash_password("same password").unwrap();
        assert_ne!(first.salt, second.salt);
        assert_ne!(first.hash, second.hash);
    }

    #[test]
    fn verify_uses_the_stored_parameters() {
        let cheap = hash_password_with("pw-with-old-params", &[7u8; 16], 8 * 1024, 1, 1).unwrap();
        assert!(verify_password("pw-with-old-params", &cheap).unwrap());
    }

    #[test]
    fn unknown_algorithm_is_a_clear_error() {
        let mut stored = hash_password_with("x", &[1u8; 16], 8 * 1024, 1, 1).unwrap();
        stored.algorithm = "md5".to_string();
        assert!(verify_password("x", &stored).unwrap_err().contains("md5"));
    }

    #[test]
    fn constant_time_eq_compares_bytes() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
        assert!(constant_time_eq(b"", b""));
    }
}
