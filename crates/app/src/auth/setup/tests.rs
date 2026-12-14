//! Setup server tests: a real server on a random loopback port, a fake Spotify token endpoint, and
//! raw `reqwest` calls playing the browser (no redirects followed, so we can see them).

use super::*;
use crate::testutil::{serve, Mock, Reply};
use crate::tokenstore::MemoryStore;
use reqwest::redirect::Policy;

const CID: &str = "0123456789abcdef0123456789abcdef";

struct Env {
    server: SetupServer,
    base: String,
    http: reqwest::Client,
    store: Arc<MemoryStore>,
    dir: tempfile::TempDir,
    token_mock: Mock,
}

async fn env() -> Env {
    env_with(|_, _| {
        Reply::json(
            200,
            r#"{"access_token":"AT","token_type":"Bearer","expires_in":3600,"refresh_token":"RT","scope":"x"}"#,
        )
    })
    .await
}

async fn env_with(
    f: impl Fn(usize, &crate::testutil::Recorded) -> Reply + Send + Sync + 'static,
) -> Env {
    let token_mock = serve(f).await;
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(MemoryStore::default());
    let mut opts = SetupOptions::new(dir.path().to_path_buf(), store.clone());
    opts.bind = "127.0.0.1:0".parse().unwrap();
    opts.token_url = format!("{}/api/token", token_mock.base);
    let server = SetupServer::start(opts).await.unwrap();
    let base = format!("http://{}", server.addr);
    let http = reqwest::Client::builder()
        .redirect(Policy::none())
        .build()
        .unwrap();
    Env {
        server,
        base,
        http,
        store,
        dir,
        token_mock,
    }
}

async fn text(r: reqwest::Response) -> String {
    r.text().await.unwrap()
}

fn csrf_of(html: &str) -> String {
    let i = html.find("name=\"csrf\" value=\"").unwrap() + "name=\"csrf\" value=\"".len();
    html[i..i + 32].to_string()
}

/// Save the client id and start a login; returns (state, location).
async fn begin(e: &Env) -> (String, String) {
    let page = text(e.http.get(format!("{}/", e.base)).send().await.unwrap()).await;
    let csrf = csrf_of(&page);
    let r = e
        .http
        .post(format!("{}/client-id", e.base))
        .form(&[("csrf", csrf.as_str()), ("client_id", CID)])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 303);
    let r = e
        .http
        .post(format!("{}/login", e.base))
        .form(&[("csrf", csrf.as_str())])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 303);
    let loc = r.headers()["location"].to_str().unwrap().to_string();
    let u = url::Url::parse(&loc).unwrap();
    assert_eq!(u.host_str(), Some("accounts.spotify.com"));
    let state = u
        .query_pairs()
        .find(|(k, _)| k == "state")
        .unwrap()
        .1
        .into_owned();
    (state, loc)
}

#[tokio::test]
async fn setup_page_renders_self_contained() {
    let e = env().await;
    let r = e.http.get(format!("{}/", e.base)).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let csp = r.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(csp.contains("default-src 'none'"));
    assert_eq!(r.headers()["cache-control"], "no-store");
    assert_eq!(r.headers()["x-frame-options"], "DENY");
    let html = text(r).await;
    assert!(html.contains("Create a Spotify app"));
    assert!(html.contains("developer.spotify.com/dashboard"));
    assert!(html.contains("http://127.0.0.1:43821/callback"));
    assert!(html.contains("Spotify rejects"));
    assert!(html.contains("Log in with Spotify"));
    // Nothing external is loaded: only the one outbound link the user clicks.
    for needle in ["src=\"http", "href=\"http", "url(http", "@import", "<link"] {
        let n = html.matches(needle).count();
        if needle == "href=\"http" {
            assert_eq!(n, 1, "only the dashboard link may be external");
        } else {
            assert_eq!(n, 0, "{needle}");
        }
    }
    // Login button is disabled until a Client ID is saved.
    assert!(html.contains("<button type=\"submit\" disabled>"));
    e.server.shutdown().await;
}

#[tokio::test]
async fn host_and_origin_are_checked() {
    let e = env().await;
    // Wrong Host header (DNS rebinding).
    let r = e
        .http
        .get(format!("{}/", e.base))
        .header("host", "evil.example:43821")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 421);
    // localhost is not our address either.
    let port = e.server.addr.port();
    let r = e
        .http
        .get(format!("{}/", e.base))
        .header("host", format!("localhost:{port}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 421);
    // Cross-origin POST.
    let r = e
        .http
        .post(format!("{}/client-id", e.base))
        .header("origin", "https://evil.example")
        .form(&[("csrf", "x"), ("client_id", CID)])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    e.server.shutdown().await;
}

#[tokio::test]
async fn forms_need_the_csrf_token_and_a_valid_client_id() {
    let e = env().await;
    let r = e
        .http
        .post(format!("{}/client-id", e.base))
        .form(&[("csrf", "wrong"), ("client_id", CID)])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    assert!(Config::load_from(e.dir.path()).unwrap().client_id.is_none());
    let r = e
        .http
        .post(format!("{}/login", e.base))
        .form(&[("csrf", "wrong")])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);

    let page = text(e.http.get(format!("{}/", e.base)).send().await.unwrap()).await;
    let csrf = csrf_of(&page);
    let r = e
        .http
        .post(format!("{}/client-id", e.base))
        .form(&[("csrf", csrf.as_str()), ("client_id", "not-a-client-id")])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    assert!(text(r).await.contains("32 hexadecimal"));
    assert!(Config::load_from(e.dir.path()).unwrap().client_id.is_none());

    // Login without a saved Client ID is refused.
    let r = e
        .http
        .post(format!("{}/login", e.base))
        .form(&[("csrf", csrf.as_str())])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    e.server.shutdown().await;
}

#[tokio::test]
async fn full_login_flow_succeeds() {
    let mut e = env().await;
    let (state, loc) = begin(&e).await;
    assert!(loc.contains("code_challenge_method=S256"));
    assert_eq!(
        Config::load_from(e.dir.path())
            .unwrap()
            .client_id
            .as_deref(),
        Some(CID)
    );

    let r = e
        .http
        .get(format!("{}/callback?code=THECODE&state={state}", e.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(text(r).await.contains("You are logged in"));
    assert_eq!(e.server.outcomes.recv().await, Some(Outcome::LoggedIn));

    // The code was exchanged with the PKCE verifier whose challenge was in the authorize URL.
    let body = e.token_mock.request(0).body;
    let f: Vec<(String, String)> = url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect();
    let verifier = &f.iter().find(|(k, _)| k == "code_verifier").unwrap().1;
    let u = url::Url::parse(&loc).unwrap();
    let challenge = u
        .query_pairs()
        .find(|(k, _)| k == "code_challenge")
        .unwrap()
        .1
        .into_owned();
    assert_eq!(pkce::challenge(verifier), challenge);
    assert!(f.contains(&("code".into(), "THECODE".into())));
    assert_eq!(e.store.load().unwrap().unwrap().refresh_token, "RT");

    // The state is single-use: replaying the callback is refused and does not re-exchange.
    let r = e
        .http
        .get(format!("{}/callback?code=THECODE&state={state}", e.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    assert_eq!(e.token_mock.count(), 1);

    // The page now shows the logged-in state.
    let page = text(e.http.get(format!("{}/", e.base)).send().await.unwrap()).await;
    assert!(page.contains("You are logged in."));
    e.server.shutdown().await;
}

#[tokio::test]
async fn callback_rejects_bad_state_without_disturbing_the_real_login() {
    let mut e = env().await;
    // No login in progress at all.
    let r = e
        .http
        .get(format!("{}/callback?code=C&state=whatever", e.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);

    let (state, _) = begin(&e).await;
    for q in [
        "code=C".to_string(),
        "code=C&state=".to_string(),
        "code=C&state=forged".to_string(),
        format!("code=C&state={}x", state),
        "error=access_denied&state=forged".to_string(),
    ] {
        let r = e
            .http
            .get(format!("{}/callback?{q}", e.base))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 400, "{q}");
    }
    assert_eq!(e.token_mock.count(), 0, "no token exchange for a bad state");
    assert!(
        e.server.outcomes.try_recv().is_err(),
        "no outcome for forged callbacks"
    );

    // The genuine callback still works afterwards.
    let r = e
        .http
        .get(format!("{}/callback?code=C&state={state}", e.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(e.server.outcomes.recv().await, Some(Outcome::LoggedIn));
    e.server.shutdown().await;
}

#[tokio::test]
async fn user_cancel_and_spotify_errors_are_reported() {
    let mut e = env().await;
    let (state, _) = begin(&e).await;
    let r = e
        .http
        .get(format!(
            "{}/callback?error=access_denied&state={state}",
            e.base
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let html = text(r).await;
    assert!(html.contains("You cancelled the login"));
    assert!(html.contains("Back to setup"));
    assert!(
        matches!(e.server.outcomes.recv().await, Some(Outcome::Failed(m)) if m.contains("cancelled"))
    );
    assert!(e.store.load().unwrap().is_none());

    // The state was consumed; a second attempt needs a fresh login, which works.
    let (state2, _) = begin(&e).await;
    assert_ne!(state, state2);
    let r = e
        .http
        .get(format!(
            "{}/callback?error=server_error&state={state2}",
            e.base
        ))
        .send()
        .await
        .unwrap();
    assert!(text(r).await.contains("server_error"));
    assert!(matches!(
        e.server.outcomes.recv().await,
        Some(Outcome::Failed(_))
    ));
    e.server.shutdown().await;
}

#[tokio::test]
async fn token_endpoint_failure_is_shown_not_stored() {
    let mut e = env_with(|_, _| {
        Reply::json(
            400,
            r#"{"error":"invalid_grant","error_description":"Invalid authorization code"}"#,
        )
    })
    .await;
    let (state, _) = begin(&e).await;
    let r = e
        .http
        .get(format!("{}/callback?code=BAD&state={state}", e.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 502);
    assert!(text(r).await.contains("Login failed"));
    assert!(matches!(
        e.server.outcomes.recv().await,
        Some(Outcome::Failed(_))
    ));
    assert!(e.store.load().unwrap().is_none());
    e.server.shutdown().await;
}

#[tokio::test]
async fn refuses_non_loopback_bind_and_escapes_html() {
    let store: Arc<dyn TokenStore> = Arc::new(MemoryStore::default());
    let mut opts = SetupOptions::new(std::env::temp_dir(), store);
    opts.bind = "0.0.0.0:0".parse().unwrap();
    assert!(SetupServer::start(opts).await.is_err());
    assert_eq!(
        escape_html("<a href=\"x\">&'"),
        "&lt;a href=&quot;x&quot;&gt;&amp;&#39;"
    );
}

#[tokio::test]
async fn unknown_paths_404_and_favicon_204() {
    let e = env().await;
    assert_eq!(
        e.http
            .get(format!("{}/nope", e.base))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        e.http
            .get(format!("{}/favicon.ico", e.base))
            .send()
            .await
            .unwrap()
            .status(),
        204
    );
    e.server.shutdown().await;
}
