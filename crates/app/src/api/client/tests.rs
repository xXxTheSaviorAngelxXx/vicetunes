//! Retry, backoff and error-handling behaviour of the transport, through real HTTP against a mock.

use super::*;
use crate::api::Api;
use crate::auth::unix_now;
use crate::auth::AuthError;
use crate::testutil::{serve, Reply};
use crate::tokenstore::{MemoryStore, StoredTokens, TokenStore};
use std::time::Instant;

const CID: &str = "0123456789abcdef0123456789abcdef";

pub fn fast() -> RetryPolicy {
    RetryPolicy {
        max_retries: 3,
        base_delay: Duration::from_millis(1),
        max_delay: Duration::from_millis(5),
        max_retry_after: Duration::from_secs(2),
    }
}

pub fn logged_in_store() -> Arc<MemoryStore> {
    let s = Arc::new(MemoryStore::default());
    s.save(&StoredTokens {
        client_id: CID.into(),
        access_token: "AT1".into(),
        expires_at: unix_now() + 3600,
        refresh_token: "RT1".into(),
        scope: String::new(),
    })
    .unwrap();
    s
}

pub fn api_with(base: &str, token_base: &str, store: Arc<MemoryStore>) -> Api {
    let session = Arc::new(Session::with_token_url(
        CID,
        store,
        &format!("{token_base}/api/token"),
    ));
    Api::with_base(session, base, fast())
}

fn me_json() -> &'static str {
    r#"{"id":"u1","display_name":"Alex"}"#
}

fn token_ok() -> Reply {
    Reply::json(200, r#"{"access_token":"AT2","expires_in":3600}"#)
}

#[test]
fn backoff_grows_and_is_capped_and_jittered() {
    let p = RetryPolicy {
        max_retries: 5,
        base_delay: Duration::from_millis(100),
        max_delay: Duration::from_millis(1000),
        max_retry_after: Duration::from_secs(30),
    };
    for _ in 0..50 {
        let d0 = p.backoff(0);
        assert!(
            d0 >= Duration::from_millis(50) && d0 <= Duration::from_millis(100),
            "{d0:?}"
        );
        let d2 = p.backoff(2);
        assert!(
            d2 >= Duration::from_millis(200) && d2 <= Duration::from_millis(400),
            "{d2:?}"
        );
        let d9 = p.backoff(9);
        assert!(
            d9 >= Duration::from_millis(500) && d9 <= Duration::from_millis(1000),
            "{d9:?}"
        );
        // Absurd attempt numbers must not overflow.
        assert!(p.backoff(200) <= Duration::from_millis(1000));
    }
}

#[tokio::test]
async fn sends_bearer_token_and_user_agent() {
    let m = serve(|_, _| Reply::json(200, me_json())).await;
    let api = api_with(&m.base, "http://127.0.0.1:1", logged_in_store());
    assert_eq!(api.me().await.unwrap().id, "u1");
    let r = m.request(0);
    assert_eq!(r.header("authorization"), Some("Bearer AT1"));
    assert!(r.header("user-agent").unwrap().starts_with("ViceTunes/"));
    assert_eq!(r.path, "/me");
}

#[tokio::test]
async fn expired_token_is_refreshed_before_the_request() {
    let tok = serve(|_, _| token_ok()).await;
    let m = serve(|_, _| Reply::json(200, me_json())).await;
    let store = logged_in_store();
    let mut t = store.load().unwrap().unwrap();
    t.expires_at = unix_now() + 10;
    store.save(&t).unwrap();
    let api = api_with(&m.base, &tok.base, store);
    api.me().await.unwrap();
    assert_eq!(m.request(0).header("authorization"), Some("Bearer AT2"));
    assert_eq!(tok.count(), 1);
}

#[tokio::test]
async fn a_401_refreshes_and_retries_once() {
    let tok = serve(|_, _| token_ok()).await;
    let m = serve(|n, _| {
        if n == 0 {
            Reply::json(
                401,
                r#"{"error":{"status":401,"message":"The access token expired"}}"#,
            )
        } else {
            Reply::json(200, me_json())
        }
    })
    .await;
    let api = api_with(&m.base, &tok.base, logged_in_store());
    assert_eq!(api.me().await.unwrap().id, "u1");
    assert_eq!(m.count(), 2);
    assert_eq!(m.request(0).header("authorization"), Some("Bearer AT1"));
    assert_eq!(m.request(1).header("authorization"), Some("Bearer AT2"));
    assert_eq!(tok.count(), 1);
}

#[tokio::test]
async fn a_second_401_gives_up_after_one_refresh() {
    let tok = serve(|_, _| token_ok()).await;
    let m = serve(|_, _| Reply::json(401, r#"{"error":{"status":401,"message":"nope"}}"#)).await;
    let api = api_with(&m.base, &tok.base, logged_in_store());
    let e = api.me().await.unwrap_err();
    assert!(matches!(e, ApiError::Unauthorized), "{e}");
    assert!(e.needs_login());
    assert_eq!(m.count(), 2);
    assert_eq!(tok.count(), 1);
}

#[tokio::test]
async fn a_401_with_revoked_refresh_token_means_login_again() {
    let tok = serve(|_, _| {
        Reply::json(
            400,
            r#"{"error":"invalid_grant","error_description":"Refresh token revoked"}"#,
        )
    })
    .await;
    let m = serve(|_, _| Reply::json(401, r#"{"error":{"status":401,"message":"x"}}"#)).await;
    let store = logged_in_store();
    let api = api_with(&m.base, &tok.base, store.clone());
    let e = api.me().await.unwrap_err();
    assert!(
        matches!(e, ApiError::Auth(AuthError::ReauthRequired(_))),
        "{e}"
    );
    assert!(e.needs_login());
    assert!(store.load().unwrap().is_none());
    // Next call: no tokens at all, and no network traffic.
    let e = api.me().await.unwrap_err();
    assert!(matches!(e, ApiError::Auth(AuthError::NotLoggedIn)));
    assert_eq!(m.count(), 1);
}

#[tokio::test]
async fn rate_limit_waits_retry_after_then_succeeds() {
    let m = serve(|n, _| {
        if n < 2 {
            Reply::json(
                429,
                r#"{"error":{"status":429,"message":"API rate limit exceeded"}}"#,
            )
            .header("retry-after", "0")
        } else {
            Reply::json(200, me_json())
        }
    })
    .await;
    let api = api_with(&m.base, "http://127.0.0.1:1", logged_in_store());
    api.me().await.unwrap();
    assert_eq!(m.count(), 3);
}

#[tokio::test]
async fn rate_limit_honours_the_retry_after_delay() {
    let m = serve(|n, _| {
        if n == 0 {
            Reply::json(429, "{}").header("retry-after", "1")
        } else {
            Reply::json(200, me_json())
        }
    })
    .await;
    let api = api_with(&m.base, "http://127.0.0.1:1", logged_in_store());
    let t = Instant::now();
    api.me().await.unwrap();
    assert!(
        t.elapsed() >= Duration::from_millis(950),
        "{:?}",
        t.elapsed()
    );
}

#[tokio::test]
async fn rate_limit_gives_up_after_max_retries() {
    let m = serve(|_, _| Reply::json(429, "{}").header("retry-after", "0")).await;
    let api = api_with(&m.base, "http://127.0.0.1:1", logged_in_store());
    let e = api.me().await.unwrap_err();
    assert!(matches!(e, ApiError::RateLimited { .. }), "{e}");
    assert_eq!(m.count(), 4, "one try plus three retries");
}

#[tokio::test]
async fn very_long_retry_after_is_not_waited_out() {
    let m = serve(|_, _| Reply::json(429, "{}").header("retry-after", "3600")).await;
    let api = api_with(&m.base, "http://127.0.0.1:1", logged_in_store());
    let t = Instant::now();
    let e = api.me().await.unwrap_err();
    assert!(
        matches!(e, ApiError::RateLimited { retry_after: Some(d) } if d == Duration::from_secs(3600)),
        "{e}"
    );
    assert_eq!(m.count(), 1);
    assert!(t.elapsed() < Duration::from_secs(1));
}

#[tokio::test]
async fn quota_exceeded_is_distinct_and_never_retried() {
    for body in [
        r#"{"reason":"QUOTA_EXCEEDED"}"#,
        r#"{"error":{"status":429,"message":"quota","reason":"QUOTA_EXCEEDED"}}"#,
    ] {
        let m = serve(move |_, _| Reply::json(429, body).header("retry-after", "7200")).await;
        let api = api_with(&m.base, "http://127.0.0.1:1", logged_in_store());
        let e = api.me().await.unwrap_err();
        assert!(
            matches!(e, ApiError::QuotaExceeded { retry_after: Some(d) } if d == Duration::from_secs(7200)),
            "{e}"
        );
        assert!(e.to_string().contains("7200"));
        assert_eq!(m.count(), 1);
    }
}

#[tokio::test]
async fn server_errors_are_retried_for_idempotent_requests() {
    let m = serve(|n, _| match n {
        0 => Reply::json(503, "unavailable"),
        1 => Reply::json(500, r#"{"error":{"status":500,"message":"boom"}}"#),
        _ => Reply::json(200, me_json()),
    })
    .await;
    let api = api_with(&m.base, "http://127.0.0.1:1", logged_in_store());
    api.me().await.unwrap();
    assert_eq!(m.count(), 3);

    let m = serve(|_, _| Reply::json(502, "bad gateway")).await;
    let api = api_with(&m.base, "http://127.0.0.1:1", logged_in_store());
    let e = api.me().await.unwrap_err();
    assert!(matches!(e, ApiError::Server { status: 502, .. }), "{e}");
    assert_eq!(m.count(), 4);
}

#[tokio::test]
async fn post_is_not_replayed_after_a_5xx() {
    let m = serve(|_, _| Reply::json(503, "unavailable")).await;
    let api = api_with(&m.base, "http://127.0.0.1:1", logged_in_store());
    let e = api.next(None).await.unwrap_err();
    assert!(matches!(e, ApiError::Server { status: 503, .. }), "{e}");
    assert_eq!(m.count(), 1);
}

#[tokio::test]
async fn post_is_retried_after_429_because_nothing_was_done() {
    let m = serve(|n, _| {
        if n == 0 {
            Reply::json(429, "{}").header("retry-after", "0")
        } else {
            Reply::empty(204)
        }
    })
    .await;
    let api = api_with(&m.base, "http://127.0.0.1:1", logged_in_store());
    api.next(None).await.unwrap();
    assert_eq!(m.count(), 2);
}

#[tokio::test]
async fn forbidden_cases_are_typed() {
    type Check = fn(&ApiError) -> bool;
    let cases: Vec<(&str, Check)> = vec![
        (
            r#"{"error":{"status":403,"message":"Player command failed: Premium required","reason":"PREMIUM_REQUIRED"}}"#,
            |e| matches!(e, ApiError::PremiumRequired),
        ),
        (
            r#"{"error":{"status":403,"message":"User not registered in the Developer Dashboard"}}"#,
            |e| matches!(e, ApiError::UserNotRegistered(_)),
        ),
        (
            r#"{"error":{"status":403,"message":"Insufficient client scope"}}"#,
            |e| matches!(e, ApiError::InsufficientScope(_)),
        ),
        (r#"{"error":{"status":403,"message":"Forbidden"}}"#, |e| {
            matches!(e, ApiError::Forbidden(_))
        }),
    ];
    for (body, check) in cases {
        let m = serve(move |_, _| Reply::json(403, body)).await;
        let api = api_with(&m.base, "http://127.0.0.1:1", logged_in_store());
        let e = api.pause(None).await.unwrap_err();
        assert!(check(&e), "{body} -> {e}");
        assert_eq!(m.count(), 1, "403 is never retried");
    }
}

#[tokio::test]
async fn no_active_device_and_not_found() {
    let m = serve(|_, _| {
        Reply::json(
            404,
            r#"{"error":{"status":404,"message":"Player command failed: No active device found","reason":"NO_ACTIVE_DEVICE"}}"#,
        )
    })
    .await;
    let api = api_with(&m.base, "http://127.0.0.1:1", logged_in_store());
    assert!(matches!(
        api.pause(None).await.unwrap_err(),
        ApiError::NoActiveDevice
    ));
    let m =
        serve(|_, _| Reply::json(404, r#"{"error":{"status":404,"message":"Not found."}}"#)).await;
    let api = api_with(&m.base, "http://127.0.0.1:1", logged_in_store());
    assert!(matches!(
        api.playlist_items("abc123", 10).await.unwrap_err(),
        ApiError::NotFound(_)
    ));
}

#[tokio::test]
async fn connection_failure_is_a_network_error_after_retries() {
    let api = api_with(
        "http://127.0.0.1:1",
        "http://127.0.0.1:1",
        logged_in_store(),
    );
    let e = api.me().await.unwrap_err();
    assert!(matches!(e, ApiError::Network(_)), "{e}");
    // The message must not leak the URL or token.
    assert!(!e.to_string().contains("AT1"));
}

#[tokio::test]
async fn garbage_success_body_is_a_decode_error() {
    let m = serve(|_, _| Reply::json(200, "<html>")).await;
    let api = api_with(&m.base, "http://127.0.0.1:1", logged_in_store());
    assert!(matches!(api.me().await.unwrap_err(), ApiError::Decode(_)));
}
