//! Rate limits on sign-up and sign-in (WEBSITE_SPEC.md section 9: per account and per IP) and on game
//! server calls (per server key, per game). Pure: the
//! caller passes the time in seconds, so tests drive the clock.
//!
//! Each limit is a fixed window per key: at most `max_events` events in `window_secs`; the window starts
//! at the key's first event. Counters live in memory of the one service process (one managed host,
//! decision D2); with several processes they must move to the database. The values are the constants
//! below and are recorded in Retreat-Website/CLAUDE.md.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

/// At most `max_events` per `window_secs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimit {
    pub max_events: u32,
    pub window_secs: u64,
}

/// Sign-up attempts per client IP.
pub const SIGNUP_PER_IP: RateLimit = RateLimit {
    max_events: 10,
    window_secs: 60 * 60,
};
/// Sign-up attempts per email (the account being created).
pub const SIGNUP_PER_EMAIL: RateLimit = RateLimit {
    max_events: 5,
    window_secs: 60 * 60,
};
/// Sign-in attempts (any result) per client IP.
pub const LOGIN_PER_IP: RateLimit = RateLimit {
    max_events: 30,
    window_secs: 15 * 60,
};
/// Failed sign-in attempts per account (email). A success does not count.
pub const LOGIN_FAILURES_PER_ACCOUNT: RateLimit = RateLimit {
    max_events: 5,
    window_secs: 15 * 60,
};

/// Play presses per account: each one stores a token row.
pub const PLAY_PER_ACCOUNT: RateLimit = RateLimit {
    max_events: 30,
    window_secs: 60,
};

/// Play-token verifies per game, counted after the server key is checked (build step 3). Generous: a game server verifies once per
/// joining player; this only stops a runaway or abusive server.
pub const VERIFY_PER_KEY: RateLimit = RateLimit {
    max_events: 600,
    window_secs: 60,
};

/// Item grants per game (build step 5; keyed by game id, so a key rotation does not reset it). A game grants
/// on drops and rewards; 600 a minute stops a runaway or abusive server from flooding the item table.
pub const GRANT_PER_GAME: RateLimit = RateLimit {
    max_events: 600,
    window_secs: 60,
};

/// Score reports per game (build step 7; keyed by game id like grants). A game reports at the end of a
/// match or run; 600 a minute stops a runaway or abusive server from flooding the report history.
pub const SCORE_PER_GAME: RateLimit = RateLimit {
    max_events: 600,
    window_secs: 60,
};

/// WebRTC offers relayed per account: a join is one, a reconnect a few. Each one can hold a connection slot
/// of the game server until its join times out (about 60 s), so one account must not fill the server.
pub const RELAY_PER_ACCOUNT: RateLimit = RateLimit {
    max_events: 10,
    window_secs: 60,
};

/// Above this many keys, expired windows are dropped on the next record.
const PRUNE_ABOVE_KEYS: usize = 10_000;

/// Counters for one limit.
#[derive(Debug, Clone)]
pub struct RateLimiter {
    pub limit: RateLimit,
    /// key -> (window start, events in the window)
    windows: HashMap<String, (u64, u32)>,
}

impl RateLimiter {
    pub fn new(limit: RateLimit) -> Self {
        Self {
            limit,
            windows: HashMap::new(),
        }
    }

    /// `Ok` when one more event is allowed for `key` at `now_secs`, else `Err(seconds until allowed)`.
    /// Records nothing.
    pub fn check(&self, key: &str, now_secs: u64) -> Result<(), u64> {
        match self.windows.get(key) {
            Some(&(start, count))
                if now_secs < start + self.limit.window_secs && count >= self.limit.max_events =>
            {
                Err(start + self.limit.window_secs - now_secs)
            }
            _ => Ok(()),
        }
    }

    /// Counts one event for `key` at `now_secs`.
    pub fn record(&mut self, key: &str, now_secs: u64) {
        if self.windows.len() > PRUNE_ABOVE_KEYS {
            let window = self.limit.window_secs;
            self.windows
                .retain(|_, (start, _)| now_secs < *start + window);
        }
        let window = self.limit.window_secs;
        let entry = self.windows.entry(key.to_string()).or_insert((now_secs, 0));
        if now_secs >= entry.0 + window {
            *entry = (now_secs, 0);
        }
        entry.1 += 1;
    }

    /// `check`, then `record` when allowed.
    pub fn check_and_record(&mut self, key: &str, now_secs: u64) -> Result<(), u64> {
        self.check(key, now_secs)?;
        self.record(key, now_secs);
        Ok(())
    }
}

/// Every account rate limiter of the service, shared by all requests (`AppState::limits`).
#[derive(Debug)]
pub struct AccountRateLimits {
    started: Instant,
    pub signup_per_ip: Mutex<RateLimiter>,
    pub signup_per_email: Mutex<RateLimiter>,
    pub login_per_ip: Mutex<RateLimiter>,
    pub login_failures_per_account: Mutex<RateLimiter>,
    pub play_per_account: Mutex<RateLimiter>,
}

impl AccountRateLimits {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            signup_per_ip: Mutex::new(RateLimiter::new(SIGNUP_PER_IP)),
            signup_per_email: Mutex::new(RateLimiter::new(SIGNUP_PER_EMAIL)),
            login_per_ip: Mutex::new(RateLimiter::new(LOGIN_PER_IP)),
            login_failures_per_account: Mutex::new(RateLimiter::new(LOGIN_FAILURES_PER_ACCOUNT)),
            play_per_account: Mutex::new(RateLimiter::new(PLAY_PER_ACCOUNT)),
        }
    }

    /// Seconds since the service started: the clock of every limiter.
    pub fn now_secs(&self) -> u64 {
        self.started.elapsed().as_secs()
    }
}

impl Default for AccountRateLimits {
    fn default() -> Self {
        Self::new()
    }
}

/// Every game-server rate limiter of the service (`AppState::game_limits`).
#[derive(Debug)]
pub struct GameRateLimits {
    started: Instant,
    pub verify_per_key: Mutex<RateLimiter>,
    pub grant_per_game: Mutex<RateLimiter>,
    pub score_per_game: Mutex<RateLimiter>,
    pub relay_per_account: Mutex<RateLimiter>,
}

impl GameRateLimits {
    pub fn new() -> Self {
        Self::with_limits(VERIFY_PER_KEY, GRANT_PER_GAME)
    }

    /// Other limits than the configured ones (tests reach a limit without hundreds of calls).
    pub fn with_limits(verify_per_key: RateLimit, grant_per_game: RateLimit) -> Self {
        Self {
            started: Instant::now(),
            verify_per_key: Mutex::new(RateLimiter::new(verify_per_key)),
            grant_per_game: Mutex::new(RateLimiter::new(grant_per_game)),
            score_per_game: Mutex::new(RateLimiter::new(SCORE_PER_GAME)),
            relay_per_account: Mutex::new(RateLimiter::new(RELAY_PER_ACCOUNT)),
        }
    }

    /// Another score-report limit than `SCORE_PER_GAME` (tests reach it without hundreds of calls).
    pub fn with_score_per_game(self, limit: RateLimit) -> Self {
        Self {
            score_per_game: Mutex::new(RateLimiter::new(limit)),
            ..self
        }
    }

    /// Seconds since the service started: the clock of every limiter.
    pub fn now_secs(&self) -> u64 {
        self.started.elapsed().as_secs()
    }
}

impl Default for GameRateLimits {
    fn default() -> Self {
        Self::new()
    }
}

/// Locks a limiter; a poisoned lock (a panic while holding it) still holds valid counters.
pub fn lock(limiter: &Mutex<RateLimiter>) -> std::sync::MutexGuard<'_, RateLimiter> {
    limiter
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    const THREE_PER_MINUTE: RateLimit = RateLimit {
        max_events: 3,
        window_secs: 60,
    };

    #[test]
    fn allows_up_to_the_limit_then_says_when_to_retry() {
        let mut limiter = RateLimiter::new(THREE_PER_MINUTE);
        for second in 0..3 {
            assert_eq!(limiter.check_and_record("ip", 10 + second), Ok(()));
        }
        assert_eq!(limiter.check_and_record("ip", 20), Err(50));
        assert_eq!(limiter.check("ip", 69), Err(1));
        assert_eq!(
            limiter.check_and_record("ip", 70),
            Ok(()),
            "a new window starts"
        );
    }

    #[test]
    fn keys_are_independent_and_check_records_nothing() {
        let mut limiter = RateLimiter::new(THREE_PER_MINUTE);
        for _ in 0..10 {
            assert_eq!(limiter.check("a", 0), Ok(()));
        }
        for _ in 0..3 {
            limiter.record("a", 0);
        }
        assert!(limiter.check("a", 0).is_err());
        assert_eq!(limiter.check("b", 0), Ok(()));
    }

    #[test]
    fn expired_windows_are_pruned_when_many_keys_exist() {
        let mut limiter = RateLimiter::new(THREE_PER_MINUTE);
        for key in 0..=PRUNE_ABOVE_KEYS {
            limiter.record(&key.to_string(), 0);
        }
        limiter.record("late", 1000);
        assert_eq!(limiter.windows.len(), 1);
    }

    #[test]
    fn the_configured_limits_are_sane() {
        for limit in [
            GRANT_PER_GAME,
            VERIFY_PER_KEY,
            SIGNUP_PER_IP,
            SIGNUP_PER_EMAIL,
            LOGIN_PER_IP,
            LOGIN_FAILURES_PER_ACCOUNT,
        ] {
            assert!(
                limit.max_events >= 3 && limit.window_secs >= 60,
                "{limit:?}"
            );
        }
    }
}
