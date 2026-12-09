//! CSRF protection (WEBSITE_SPEC.md section 9: every state-changing request), double-submit scheme:
//!
//! 1. `ensure_csrf_cookie` (middleware on every route) gives each browser a random token in the
//!    HTTP-only, SameSite=Strict cookie `retreat_csrf` the first time it is seen, and hands the token to
//!    handlers as the `CsrfToken` request extension, so pages render it into their forms.
//! 2. Every state-changing request must send the same token back: forms in the hidden field `csrf_token`,
//!    the command API (`POST /api/v1/commands`, for commands whose action `changes_state()`) in the
//!    header `x-retreat-csrf`. Agents get the token from `GET /api/v1/session`.
//! 3. `check_csrf` compares the submitted token with the token of the request's cookie in constant time.
//!    Another site cannot read the cookie, so it cannot forge the matching value.

use axum::extract::Request;
use axum::http::StatusCode;
use axum::http::header::{COOKIE, SET_COOKIE};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::account_rules::{ERROR_CSRF_MISMATCH, ERROR_CSRF_MISSING};
use crate::commands::CommandError;
use crate::session_tokens::{
    CSRF_COOKIE, cookie_value, csrf_set_cookie, is_well_formed_token, new_random_token,
    tokens_match,
};

/// The request's CSRF token. `from_request` is false when the browser had no valid cookie and the
/// middleware just made one: such a request cannot pass `check_csrf` (nothing proves the sender saw it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsrfToken {
    pub value: String,
    pub from_request: bool,
}

/// Middleware: reads or creates the CSRF cookie and puts `CsrfToken` into the request extensions.
pub async fn ensure_csrf_cookie(mut request: Request, next: Next) -> Response {
    let existing = request
        .headers()
        .get(COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|header| cookie_value(header, CSRF_COOKIE))
        .filter(|token| is_well_formed_token(token));
    let token = match existing {
        Some(value) => CsrfToken {
            value,
            from_request: true,
        },
        None => match new_random_token() {
            Ok(value) => CsrfToken {
                value,
                from_request: false,
            },
            Err(error) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, format!("csrf: {error}"))
                    .into_response();
            }
        },
    };
    request.extensions_mut().insert(token.clone());
    let mut response = next.run(request).await;
    if !token.from_request
        && let Ok(value) = csrf_set_cookie(&token.value).parse()
    {
        response.headers_mut().append(SET_COOKIE, value);
    }
    response
}

/// Checks a submitted CSRF token against the request's cookie token. Pure.
pub fn check_csrf(token: &CsrfToken, submitted: Option<&str>) -> Result<(), CommandError> {
    if !token.from_request {
        return Err(CommandError {
            code: ERROR_CSRF_MISSING,
            message: "the request has no CSRF cookie; load any page of the site (or `GET /api/v1/session`) \
                      first, then send the request again with the token it gives"
                .to_string(),
        });
    }
    let Some(submitted) = submitted.filter(|value| !value.is_empty()) else {
        return Err(CommandError {
            code: ERROR_CSRF_MISSING,
            message: "the request carries no CSRF token; send the `csrf_token` form field or the \
                      `x-retreat-csrf` header with the value from `GET /api/v1/session`"
                .to_string(),
        });
    };
    if !tokens_match(&token.value, submitted) {
        return Err(CommandError {
            code: ERROR_CSRF_MISMATCH,
            message:
                "the CSRF token does not match this browser's cookie; reload the page (or `GET \
                      /api/v1/session`) and send the request again"
                    .to_string(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie_token(value: &str) -> CsrfToken {
        CsrfToken {
            value: value.to_string(),
            from_request: true,
        }
    }

    #[test]
    fn matching_token_passes() {
        assert_eq!(check_csrf(&cookie_token("abc"), Some("abc")), Ok(()));
    }

    #[test]
    fn missing_cookie_missing_field_and_mismatch_are_refused() {
        let fresh = CsrfToken {
            value: "abc".to_string(),
            from_request: false,
        };
        assert_eq!(
            check_csrf(&fresh, Some("abc")).unwrap_err().code,
            ERROR_CSRF_MISSING
        );
        assert_eq!(
            check_csrf(&cookie_token("abc"), None).unwrap_err().code,
            ERROR_CSRF_MISSING
        );
        assert_eq!(
            check_csrf(&cookie_token("abc"), Some("")).unwrap_err().code,
            ERROR_CSRF_MISSING
        );
        assert_eq!(
            check_csrf(&cookie_token("abc"), Some("abd"))
                .unwrap_err()
                .code,
            ERROR_CSRF_MISMATCH
        );
    }
}
