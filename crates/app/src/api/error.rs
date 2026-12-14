//! Typed Web API errors and the classification of error responses.

use crate::auth::AuthError;
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// Not logged in, login revoked, or the login service is unreachable.
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error("Spotify still rejected the access token after refreshing it (HTTP 401)")]
    Unauthorized,
    #[error("this needs Spotify Premium (HTTP 403 PREMIUM_REQUIRED)")]
    PremiumRequired,
    #[error("this Spotify account is not allowed to use your developer app: Development Mode allows 5 users per Client ID. Add the account under Settings > User Management in the Spotify developer dashboard (HTTP 403: {0})")]
    UserNotRegistered(String),
    #[error("the login is missing a permission ({0}); run `vicetunes login` again")]
    InsufficientScope(String),
    #[error("Spotify refused the request (HTTP 403: {0})")]
    Forbidden(String),
    #[error("not found (HTTP 404: {0})")]
    NotFound(String),
    #[error("no active Spotify device: start Spotify somewhere or pick a device (HTTP 404 NO_ACTIVE_DEVICE)")]
    NoActiveDevice,
    #[error("bad request (HTTP {status}: {message})")]
    BadRequest { status: u16, message: String },
    #[error("Spotify API quota exceeded for your developer account{}; stop for now", fmt_wait(.retry_after))]
    QuotaExceeded { retry_after: Option<Duration> },
    #[error("rate limited by Spotify{}", fmt_wait(.retry_after))]
    RateLimited { retry_after: Option<Duration> },
    #[error("Spotify server error (HTTP {status}: {message})")]
    Server { status: u16, message: String },
    #[error("network error: {0}")]
    Network(String),
    #[error("could not understand Spotify's response: {0}")]
    Decode(String),
}

fn fmt_wait(d: &Option<Duration>) -> String {
    match d {
        Some(d) => format!(" (retry after {}s)", d.as_secs()),
        None => String::new(),
    }
}

impl ApiError {
    /// The user has to log in again (or for the first time).
    pub fn needs_login(&self) -> bool {
        matches!(
            self,
            ApiError::Auth(AuthError::NotLoggedIn | AuthError::ReauthRequired(_))
                | ApiError::Unauthorized
                | ApiError::InsufficientScope(_)
        )
    }
}

/// What we can read out of an error body.
#[derive(Debug, Default, PartialEq)]
pub struct ErrorBody {
    pub message: String,
    pub reason: Option<String>,
}

/// Parses `{"error":{"status":403,"message":"...","reason":"..."}}`, `{"error":"x","error_description":"y"}`
/// and the quota body `{"reason":"QUOTA_EXCEEDED"}`; anything else yields the raw text (shortened).
pub fn parse_error_body(body: &str) -> ErrorBody {
    let v: serde_json::Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => {
            return ErrorBody {
                message: body.chars().take(200).collect(),
                reason: None,
            }
        }
    };
    let top_reason = v.get("reason").and_then(|r| r.as_str()).map(str::to_string);
    let mut out = ErrorBody {
        message: String::new(),
        reason: top_reason,
    };
    match v.get("error") {
        Some(serde_json::Value::Object(e)) => {
            if let Some(m) = e.get("message").and_then(|m| m.as_str()) {
                out.message = m.to_string();
            }
            if out.reason.is_none() {
                out.reason = e.get("reason").and_then(|r| r.as_str()).map(str::to_string);
            }
        }
        Some(serde_json::Value::String(s)) => {
            out.message = match v.get("error_description").and_then(|d| d.as_str()) {
                Some(d) => format!("{s}: {d}"),
                None => s.clone(),
            }
        }
        _ => {}
    }
    out
}

pub fn is_quota_exceeded(b: &ErrorBody) -> bool {
    b.reason.as_deref() == Some("QUOTA_EXCEEDED")
}

/// Map a non-success, non-retried response to an error.
pub fn classify(status: u16, b: ErrorBody) -> ApiError {
    let lower = b.message.to_ascii_lowercase();
    match status {
        401 => ApiError::Unauthorized,
        403 => {
            if b.reason.as_deref() == Some("PREMIUM_REQUIRED") || lower.contains("premium") {
                ApiError::PremiumRequired
            } else if lower.contains("insufficient") {
                ApiError::InsufficientScope(b.message)
            } else if lower.contains("registered") || lower.contains("developer dashboard") {
                ApiError::UserNotRegistered(b.message)
            } else {
                ApiError::Forbidden(b.message)
            }
        }
        404 => {
            if b.reason.as_deref() == Some("NO_ACTIVE_DEVICE") || lower.contains("no active device")
            {
                ApiError::NoActiveDevice
            } else {
                ApiError::NotFound(b.message)
            }
        }
        429 => ApiError::RateLimited { retry_after: None },
        500..=599 => ApiError::Server {
            status,
            message: b.message,
        },
        _ => ApiError::BadRequest {
            status,
            message: b.message,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_known_shapes() {
        let b = parse_error_body(
            r#"{"error":{"status":403,"message":"Player command failed: Premium required","reason":"PREMIUM_REQUIRED"}}"#,
        );
        assert_eq!(b.reason.as_deref(), Some("PREMIUM_REQUIRED"));
        assert!(matches!(classify(403, b), ApiError::PremiumRequired));

        let q = parse_error_body(r#"{"reason":"QUOTA_EXCEEDED"}"#);
        assert!(is_quota_exceeded(&q));
        let q2 =
            parse_error_body(r#"{"error":{"status":429,"message":"x","reason":"QUOTA_EXCEEDED"}}"#);
        assert!(is_quota_exceeded(&q2));
        assert!(!is_quota_exceeded(&parse_error_body(
            r#"{"error":{"status":429,"message":"API rate limit exceeded"}}"#
        )));

        let t = parse_error_body(
            r#"{"error":"invalid_grant","error_description":"Refresh token revoked"}"#,
        );
        assert_eq!(t.message, "invalid_grant: Refresh token revoked");

        let raw = parse_error_body("<html>Bad gateway</html>");
        assert_eq!(raw.message, "<html>Bad gateway</html>");
    }

    #[test]
    fn classifies_403_404() {
        let dev = parse_error_body(
            r#"{"error":{"status":403,"message":"User not registered in the Developer Dashboard"}}"#,
        );
        assert!(matches!(classify(403, dev), ApiError::UserNotRegistered(_)));
        let scope =
            parse_error_body(r#"{"error":{"status":403,"message":"Insufficient client scope"}}"#);
        assert!(matches!(
            classify(403, scope),
            ApiError::InsufficientScope(_)
        ));
        let other = parse_error_body(r#"{"error":{"status":403,"message":"Forbidden"}}"#);
        assert!(matches!(classify(403, other), ApiError::Forbidden(_)));
        let dev404 = parse_error_body(
            r#"{"error":{"status":404,"message":"Player command failed: No active device found","reason":"NO_ACTIVE_DEVICE"}}"#,
        );
        assert!(matches!(classify(404, dev404), ApiError::NoActiveDevice));
        let nf = parse_error_body(r#"{"error":{"status":404,"message":"Not found."}}"#);
        assert!(matches!(classify(404, nf), ApiError::NotFound(_)));
        assert!(matches!(
            classify(400, ErrorBody::default()),
            ApiError::BadRequest { status: 400, .. }
        ));
    }

    #[test]
    fn needs_login_flags() {
        assert!(ApiError::Auth(AuthError::NotLoggedIn).needs_login());
        assert!(ApiError::Unauthorized.needs_login());
        assert!(!ApiError::PremiumRequired.needs_login());
    }
}
