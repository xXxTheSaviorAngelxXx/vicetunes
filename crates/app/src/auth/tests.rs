use super::*;
use crate::testutil::{serve, Reply};
use crate::tokenstore::MemoryStore;

const CID: &str = "0123456789abcdef0123456789abcdef";

fn tokens(access: &str, refresh: &str, expires_in_secs: i64) -> StoredTokens {
    StoredTokens {
        client_id: CID.into(),
        access_token: access.into(),
        expires_at: (unix_now() as i64 + expires_in_secs) as u64,
        refresh_token: refresh.into(),
        scope: "user-library-read".into(),
    }
}

fn session_with(store: Arc<MemoryStore>, base: &str) -> Session {
    Session::with_token_url(CID, store, &format!("{base}/api/token"))
}

fn form(body: &str) -> Vec<(String, String)> {
    url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect()
}

fn get<'a>(f: &'a [(String, String)], k: &str) -> Option<&'a str> {
    f.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str())
}

#[test]
fn authorize_url_has_everything_spotify_wants() {
    let u = url::Url::parse(&authorize_url(CID, "STATE", "CHALLENGE")).unwrap();
    assert_eq!(u.host_str(), Some("accounts.spotify.com"));
    assert_eq!(u.path(), "/authorize");
    let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
    assert_eq!(q["client_id"], CID);
    assert_eq!(q["response_type"], "code");
    assert_eq!(q["redirect_uri"], "http://127.0.0.1:43821/callback");
    assert_eq!(q["state"], "STATE");
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["code_challenge"], "CHALLENGE");
    assert_eq!(q["scope"], scope_string());
    assert!(!q.contains_key("client_secret"));
}

#[test]
fn scopes_are_unique_and_documented() {
    let mut names: Vec<_> = SCOPES.iter().map(|(s, _)| *s).collect();
    names.sort_unstable();
    let n = names.len();
    names.dedup();
    assert_eq!(n, names.len());
    assert!(SCOPES.iter().all(|(_, why)| !why.is_empty()));
    assert!(!scope_string().contains("user-read-email"));
}

#[tokio::test]
async fn exchange_code_stores_tokens() {
    let m = serve(|_, _| {
        Reply::json(
            200,
            r#"{"access_token":"AT1","token_type":"Bearer","expires_in":3600,"refresh_token":"RT1","scope":"a b"}"#,
        )
    })
    .await;
    let store = Arc::new(MemoryStore::default());
    let s = session_with(store.clone(), &m.base);
    assert!(!s.is_logged_in().await);
    s.exchange_code("CODE", "VERIFIER").await.unwrap();
    assert!(s.is_logged_in().await);

    let r = m.request(0);
    assert_eq!(r.method, "POST");
    assert_eq!(r.path, "/api/token");
    let f = form(&r.body);
    assert_eq!(get(&f, "grant_type"), Some("authorization_code"));
    assert_eq!(get(&f, "code"), Some("CODE"));
    assert_eq!(get(&f, "code_verifier"), Some("VERIFIER"));
    assert_eq!(get(&f, "client_id"), Some(CID));
    assert_eq!(get(&f, "redirect_uri"), Some(REDIRECT_URI));
    assert!(get(&f, "client_secret").is_none());
    assert!(r.header("authorization").is_none());

    let saved = store.load().unwrap().unwrap();
    assert_eq!(saved.refresh_token, "RT1");
    assert_eq!(saved.access_token, "AT1");
    assert!(saved.expires_at > unix_now() + 3000);
    assert_eq!(s.access_token().await.unwrap(), "AT1");
    assert_eq!(m.count(), 1, "fresh token must not trigger a refresh");
}

#[tokio::test]
async fn exchange_without_refresh_token_is_an_error() {
    let m = serve(|_, _| Reply::json(200, r#"{"access_token":"A","expires_in":3600}"#)).await;
    let s = session_with(Arc::new(MemoryStore::default()), &m.base);
    assert!(matches!(
        s.exchange_code("c", "v").await,
        Err(AuthError::Protocol(_))
    ));
}

#[tokio::test]
async fn not_logged_in_without_tokens_or_with_other_client_id() {
    let store = Arc::new(MemoryStore::default());
    let s = session_with(store.clone(), "http://127.0.0.1:1");
    assert!(matches!(
        s.access_token().await,
        Err(AuthError::NotLoggedIn)
    ));
    let mut t = tokens("A", "R", 3600);
    t.client_id = "ffffffffffffffffffffffffffffffff".into();
    store.save(&t).unwrap();
    let s = session_with(store, "http://127.0.0.1:1");
    assert!(matches!(
        s.access_token().await,
        Err(AuthError::NotLoggedIn)
    ));
}

#[tokio::test]
async fn refreshes_before_expiry_and_keeps_old_refresh_token_when_not_rotated() {
    let m = serve(|_, _| {
        Reply::json(
            200,
            r#"{"access_token":"AT2","token_type":"Bearer","expires_in":3600}"#,
        )
    })
    .await;
    let store = Arc::new(MemoryStore::default());
    // 30 s left: inside the 60 s margin, so it must refresh.
    store.save(&tokens("AT1", "RT1", 30)).unwrap();
    let s = session_with(store.clone(), &m.base);
    assert_eq!(s.access_token().await.unwrap(), "AT2");
    let f = form(&m.request(0).body);
    assert_eq!(get(&f, "grant_type"), Some("refresh_token"));
    assert_eq!(get(&f, "refresh_token"), Some("RT1"));
    assert_eq!(get(&f, "client_id"), Some(CID));
    assert!(get(&f, "client_secret").is_none());
    let saved = store.load().unwrap().unwrap();
    assert_eq!(saved.access_token, "AT2");
    assert_eq!(saved.refresh_token, "RT1");
    assert_eq!(saved.scope, "user-library-read");
}

#[tokio::test]
async fn rotated_refresh_token_is_stored() {
    let m = serve(|_, _| {
        Reply::json(
            200,
            r#"{"access_token":"AT2","expires_in":3600,"refresh_token":"RT2"}"#,
        )
    })
    .await;
    let store = Arc::new(MemoryStore::default());
    store.save(&tokens("AT1", "RT1", -5)).unwrap();
    let s = session_with(store.clone(), &m.base);
    s.access_token().await.unwrap();
    assert_eq!(store.load().unwrap().unwrap().refresh_token, "RT2");
}

#[tokio::test]
async fn revoked_refresh_token_clears_tokens_and_asks_for_login() {
    let m = serve(|_, _| {
        Reply::json(
            400,
            r#"{"error":"invalid_grant","error_description":"Refresh token revoked"}"#,
        )
    })
    .await;
    let store = Arc::new(MemoryStore::default());
    store.save(&tokens("AT1", "RT1", -5)).unwrap();
    let s = session_with(store.clone(), &m.base);
    let e = s.access_token().await.unwrap_err();
    assert!(
        matches!(e, AuthError::ReauthRequired(ref w) if w.contains("revoked")),
        "{e}"
    );
    assert!(store.load().unwrap().is_none(), "tokens must be dropped");
    assert!(!s.is_logged_in().await);
    assert!(matches!(
        s.access_token().await,
        Err(AuthError::NotLoggedIn)
    ));
}

#[tokio::test]
async fn transient_failures_keep_the_tokens() {
    let m = serve(|_, _| Reply::json(503, "oops")).await;
    let store = Arc::new(MemoryStore::default());
    store.save(&tokens("AT1", "RT1", -5)).unwrap();
    let s = session_with(store.clone(), &m.base);
    assert!(matches!(
        s.access_token().await,
        Err(AuthError::Transient(_))
    ));
    assert!(store.load().unwrap().is_some());
    // Unreachable server is transient as well.
    let s = session_with(store.clone(), "http://127.0.0.1:1");
    assert!(matches!(
        s.access_token().await,
        Err(AuthError::Transient(_))
    ));
    assert!(store.load().unwrap().is_some());
}

#[tokio::test]
async fn invalid_client_is_reported_and_keeps_tokens() {
    let m = serve(|_, _| {
        Reply::json(
            400,
            r#"{"error":"invalid_client","error_description":"Invalid client"}"#,
        )
    })
    .await;
    let store = Arc::new(MemoryStore::default());
    store.save(&tokens("AT1", "RT1", -5)).unwrap();
    let s = session_with(store.clone(), &m.base);
    assert!(matches!(
        s.access_token().await,
        Err(AuthError::InvalidClient(_))
    ));
    assert!(store.load().unwrap().is_some());
}

#[tokio::test]
async fn refresh_is_single_flight() {
    let m = serve(|_, _| Reply::json(200, r#"{"access_token":"AT2","expires_in":3600}"#)).await;
    let store = Arc::new(MemoryStore::default());
    store.save(&tokens("AT1", "RT1", -5)).unwrap();
    let s = Arc::new(session_with(store, &m.base));
    let mut joins = Vec::new();
    for _ in 0..8 {
        let s = s.clone();
        joins.push(tokio::spawn(async move { s.access_token().await.unwrap() }));
    }
    for j in joins {
        assert_eq!(j.await.unwrap(), "AT2");
    }
    assert_eq!(m.count(), 1);
}

#[tokio::test]
async fn force_refresh_skips_when_token_already_replaced() {
    let m = serve(|_, _| Reply::json(200, r#"{"access_token":"AT3","expires_in":3600}"#)).await;
    let store = Arc::new(MemoryStore::default());
    store.save(&tokens("AT2", "RT1", 3600)).unwrap();
    let s = session_with(store, &m.base);
    // A caller that was rejected with AT1 finds AT2 already in place: no network round trip.
    assert_eq!(s.force_refresh("AT1").await.unwrap(), "AT2");
    assert_eq!(m.count(), 0);
    // Rejected token is the current one: really refresh.
    assert_eq!(s.force_refresh("AT2").await.unwrap(), "AT3");
    assert_eq!(m.count(), 1);
}

#[tokio::test]
async fn logout_clears_everything() {
    let store = Arc::new(MemoryStore::default());
    store.save(&tokens("AT1", "RT1", 3600)).unwrap();
    let s = session_with(store.clone(), "http://127.0.0.1:1");
    assert!(s.is_logged_in().await);
    s.logout().await.unwrap();
    assert!(store.load().unwrap().is_none());
    assert!(!s.is_logged_in().await);
}
