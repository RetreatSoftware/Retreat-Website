//! Pure account rules (build step 2): what a valid email, display name and password are, and the stable
//! error codes of every account refusal. No database, no clock. `accounts` applies these rules.
//!
//! Every refusal is a `CommandError`: a stable `code` (scripts match it with `expect_error <code>`) and a
//! message saying what was wrong and what to do (WEBSITE_SPEC.md section 9, root CLAUDE.md).

use crate::commands::CommandError;

pub const ERROR_INVALID_EMAIL: &str = "invalid_email";
pub const ERROR_INVALID_DISPLAY_NAME: &str = "invalid_display_name";
pub const ERROR_INVALID_PASSWORD: &str = "invalid_password";
pub const ERROR_EMAIL_TAKEN: &str = "email_taken";
pub const ERROR_WRONG_CREDENTIALS: &str = "wrong_credentials";
pub const ERROR_TOO_MANY_ATTEMPTS: &str = "too_many_attempts";
pub const ERROR_NOT_SIGNED_IN: &str = "not_signed_in";
pub const ERROR_CSRF_MISSING: &str = "csrf_missing";
pub const ERROR_CSRF_MISMATCH: &str = "csrf_mismatch";
pub const ERROR_DATABASE: &str = "database_error";

/// Longest email accepted (RFC 5321 path limit).
pub const EMAIL_MAX_CHARS: usize = 254;
/// Display names: shown in the header and later on listings and rankings.
pub const DISPLAY_NAME_MIN_CHARS: usize = 3;
pub const DISPLAY_NAME_MAX_CHARS: usize = 32;
/// Passwords: length is the rule (NIST SP 800-63B), no composition rules. The maximum bounds hashing work.
pub const PASSWORD_MIN_CHARS: usize = 10;
pub const PASSWORD_MAX_CHARS: usize = 128;

/// The one form of an email the site stores and compares: trimmed and lowercased. Two spellings that differ
/// only in case are one account.
pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

/// Checks an email (after `normalize_email`): one `@`, a non-empty local part, a domain with a dot that does
/// not start or end the domain, no whitespace, at most `EMAIL_MAX_CHARS`. Returns the normalized email.
pub fn validate_email(email: &str) -> Result<String, CommandError> {
    let normalized = normalize_email(email);
    let refuse = |what: &str| CommandError {
        code: ERROR_INVALID_EMAIL,
        message: format!(
            "the email `{normalized}` is not valid: {what}; enter an address like name@example.com"
        ),
    };
    if normalized.is_empty() {
        return Err(refuse("it is empty"));
    }
    if normalized.chars().count() > EMAIL_MAX_CHARS {
        return Err(refuse(&format!(
            "it is longer than {EMAIL_MAX_CHARS} characters"
        )));
    }
    if normalized.chars().any(char::is_whitespace) {
        return Err(refuse("it contains a space"));
    }
    let Some((local, domain)) = normalized.split_once('@') else {
        return Err(refuse("it has no @"));
    };
    if domain.contains('@') {
        return Err(refuse("it has more than one @"));
    }
    if local.is_empty() {
        return Err(refuse("nothing comes before the @"));
    }
    if !domain.contains('.') || domain.starts_with('.') || domain.ends_with('.') {
        return Err(refuse(
            "the part after the @ is not a domain such as example.com",
        ));
    }
    Ok(normalized)
}

/// Checks a display name: trimmed, `DISPLAY_NAME_MIN_CHARS..=DISPLAY_NAME_MAX_CHARS` characters, only
/// letters, digits, spaces, `_` and `-`. Returns the trimmed name. Display names are not unique.
pub fn validate_display_name(display_name: &str) -> Result<String, CommandError> {
    let trimmed = display_name.trim().to_string();
    let length = trimmed.chars().count();
    let refuse = |what: String| CommandError {
        code: ERROR_INVALID_DISPLAY_NAME,
        message: format!(
            "the display name is not valid: {what}; use {DISPLAY_NAME_MIN_CHARS} to {DISPLAY_NAME_MAX_CHARS} \
             letters, digits, spaces, _ or -"
        ),
    };
    if length < DISPLAY_NAME_MIN_CHARS {
        return Err(refuse(format!("it has {length} characters")));
    }
    if length > DISPLAY_NAME_MAX_CHARS {
        return Err(refuse(format!("it has {length} characters")));
    }
    if let Some(bad) = trimmed
        .chars()
        .find(|c| !(c.is_alphanumeric() || *c == ' ' || *c == '_' || *c == '-'))
    {
        return Err(refuse(format!("it contains `{bad}`")));
    }
    Ok(trimmed)
}

/// Checks a new password's length (`PASSWORD_MIN_CHARS..=PASSWORD_MAX_CHARS` characters). The password is
/// never trimmed or echoed in the message.
pub fn validate_new_password(password: &str) -> Result<(), CommandError> {
    let length = password.chars().count();
    if !(PASSWORD_MIN_CHARS..=PASSWORD_MAX_CHARS).contains(&length) {
        return Err(CommandError {
            code: ERROR_INVALID_PASSWORD,
            message: format!(
                "the password has {length} characters; choose one with {PASSWORD_MIN_CHARS} to \
                 {PASSWORD_MAX_CHARS} characters"
            ),
        });
    }
    Ok(())
}

/// The refusal for a wrong email or password. Both cases give the same answer so a sign-in attempt does
/// not reveal whether an email has an account.
pub fn wrong_credentials_error() -> CommandError {
    CommandError {
        code: ERROR_WRONG_CREDENTIALS,
        message: "the email or the password is wrong; check both and try again, or sign up if you have no \
                  account"
            .to_string(),
    }
}

/// The refusal when a rate limit is reached; `retry_after_secs` says when to try again.
pub fn too_many_attempts_error(what: &str, retry_after_secs: u64) -> CommandError {
    CommandError {
        code: ERROR_TOO_MANY_ATTEMPTS,
        message: format!("too many {what} attempts; wait {retry_after_secs} seconds and try again"),
    }
}

/// The refusal when an action needs a signed-in account.
pub fn not_signed_in_error() -> CommandError {
    CommandError {
        code: ERROR_NOT_SIGNED_IN,
        message:
            "no account is signed in (no session, or it expired); sign in with `site.account.login \
                  <email> <password>` or on the sign-in page"
                .to_string(),
    }
}

/// The refusal for a database failure; `what` names the operation.
pub fn database_error(what: &str, error: impl std::fmt::Display) -> CommandError {
    CommandError {
        code: ERROR_DATABASE,
        message: format!(
            "the database failed while {what}: {error}; check that PostgreSQL runs (`site.health.check`) and retry"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emails_are_normalized_and_checked() {
        assert_eq!(
            validate_email("  Ada@Example.COM ").unwrap(),
            "ada@example.com"
        );
        for bad in [
            "",
            "ada",
            "@example.com",
            "ada@example",
            "ada@.com",
            "ada@com.",
            "a b@x.com",
            "a@b@c.com",
        ] {
            assert_eq!(
                validate_email(bad).unwrap_err().code,
                ERROR_INVALID_EMAIL,
                "{bad}"
            );
        }
        let long = format!("{}@example.com", "a".repeat(250));
        assert_eq!(validate_email(&long).unwrap_err().code, ERROR_INVALID_EMAIL);
    }

    #[test]
    fn display_names_are_trimmed_and_checked() {
        assert_eq!(
            validate_display_name("  Ada Lovelace ").unwrap(),
            "Ada Lovelace"
        );
        assert_eq!(validate_display_name("Zé_-9").unwrap(), "Zé_-9");
        for bad in ["ab", "  a ", &"x".repeat(33), "ada<script>", "ada!"] {
            assert_eq!(
                validate_display_name(bad).unwrap_err().code,
                ERROR_INVALID_DISPLAY_NAME,
                "{bad}"
            );
        }
    }

    #[test]
    fn passwords_are_checked_by_length_only_and_never_echoed() {
        assert!(validate_new_password("ten chars!").is_ok());
        assert!(validate_new_password(&"p".repeat(128)).is_ok());
        let short = validate_new_password("secret123").unwrap_err();
        assert_eq!(short.code, ERROR_INVALID_PASSWORD);
        assert!(!short.message.contains("secret123"), "{}", short.message);
        assert_eq!(
            validate_new_password(&"p".repeat(129)).unwrap_err().code,
            ERROR_INVALID_PASSWORD
        );
    }

    #[test]
    fn every_refusal_says_what_to_do() {
        for error in [
            wrong_credentials_error(),
            too_many_attempts_error("sign-in", 30),
            not_signed_in_error(),
            database_error("reading", "boom"),
        ] {
            assert!(!error.code.is_empty());
            assert!(error.message.contains(';'), "{}", error.message);
        }
        assert!(
            too_many_attempts_error("sign-in", 30)
                .message
                .contains("30 seconds")
        );
    }
}
