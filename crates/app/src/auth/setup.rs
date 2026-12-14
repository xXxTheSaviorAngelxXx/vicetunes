//! The loopback setup server: `http://127.0.0.1:43821/`.
//!
//! Serves a self-contained setup page (create a Spotify app, add the redirect URI, paste the Client
//! ID, log in) and the OAuth `/callback`. It binds the loopback interface only and defends against
//! hostile web pages in the user's browser: strict `Host` check (DNS rebinding), `Origin` check on
//! POSTs, a per-run CSRF token in every form, a one-time `state` on the callback, and a CSP that
//! forbids everything the page does not need.

use super::{authorize_url, pkce, Session, REDIRECT_PORT, TOKEN_URL};
use crate::config::{validate_client_id, Config};
use crate::tokenstore::TokenStore;
use axum::extract::{Query, Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

const SHELL: &str = include_str!("shell.html");
const SETUP_BODY: &str = include_str!("setup_body.html");

pub struct SetupOptions {
    pub bind: SocketAddr,
    pub dir: PathBuf,
    pub store: Arc<dyn TokenStore>,
    pub token_url: String,
}

impl SetupOptions {
    /// The real thing: 127.0.0.1:43821 and Spotify's token endpoint.
    pub fn new(dir: PathBuf, store: Arc<dyn TokenStore>) -> Self {
        Self {
            bind: SocketAddr::from((Ipv4Addr::LOCALHOST, REDIRECT_PORT)),
            dir,
            store,
            token_url: TOKEN_URL.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    LoggedIn,
    Failed(String),
}

struct Pending {
    state: String,
    verifier: String,
    client_id: String,
}

enum Flash {
    Info(String),
    Error(String),
}

#[derive(Default)]
struct Inner {
    pending: Option<Pending>,
    flash: Option<Flash>,
}

struct Shared {
    host: String,
    origin: String,
    csrf: String,
    dir: PathBuf,
    store: Arc<dyn TokenStore>,
    token_url: String,
    inner: Mutex<Inner>,
    tx: mpsc::UnboundedSender<Outcome>,
}

pub struct SetupServer {
    pub addr: SocketAddr,
    pub outcomes: mpsc::UnboundedReceiver<Outcome>,
    shutdown: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

impl SetupServer {
    pub async fn start(opts: SetupOptions) -> std::io::Result<SetupServer> {
        if !opts.bind.ip().is_loopback() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the setup server may only bind a loopback address",
            ));
        }
        let listener = tokio::net::TcpListener::bind(opts.bind).await?;
        let addr = listener.local_addr()?;
        let (tx, rx) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            host: addr.to_string(),
            origin: format!("http://{addr}"),
            csrf: pkce::new_state(),
            dir: opts.dir,
            store: opts.store,
            token_url: opts.token_url,
            inner: Mutex::new(Inner::default()),
            tx,
        });
        let app = router(shared);
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = stop_rx.await;
                })
                .await;
        });
        Ok(SetupServer {
            addr,
            outcomes: rx,
            shutdown: Some(stop_tx),
            task,
        })
    }

    pub async fn shutdown(mut self) {
        if let Some(s) = self.shutdown.take() {
            let _ = s.send(());
        }
        // Do not wait forever for a browser holding a keep-alive connection open.
        let _ = tokio::time::timeout(Duration::from_secs(2), &mut self.task).await;
        self.task.abort();
    }
}

fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/client-id", post(save_client_id))
        .route("/login", post(start_login))
        .route("/callback", get(callback))
        .route("/favicon.ico", get(|| async { StatusCode::NO_CONTENT }))
        .layer(axum::extract::DefaultBodyLimit::max(8 * 1024))
        .layer(middleware::from_fn_with_state(shared.clone(), guard))
        .with_state(shared)
}

/// Reject requests that did not come from a browser looking at exactly our address.
async fn guard(State(s): State<Arc<Shared>>, req: Request, next: Next) -> Response {
    let host_ok = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|h| h == s.host);
    if !host_ok {
        return (StatusCode::MISDIRECTED_REQUEST, "wrong host").into_response();
    }
    if req.method() == Method::POST {
        if let Some(o) = req.headers().get(header::ORIGIN) {
            if o.to_str().ok() != Some(s.origin.as_str()) {
                return (StatusCode::FORBIDDEN, "cross-origin request refused").into_response();
            }
        }
    }
    next.run(req).await
}

pub fn escape_html(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c => o.push(c),
        }
    }
    o
}

/// Wrap `body` in the page shell and add the security headers.
fn page(status: StatusCode, title: &str, body: &str) -> Response {
    let nonce = pkce::new_state();
    let html = SHELL
        .replace("{{TITLE}}", &escape_html(title))
        .replace("{{NONCE}}", &nonce)
        .replace("{{BODY}}", body);
    let csp = format!(
        "default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-{nonce}'; \
         form-action 'self' https://accounts.spotify.com; base-uri 'none'; frame-ancestors 'none'"
    );
    let mut r = (status, axum::response::Html(html)).into_response();
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_str(&csp).expect("ascii"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // `same-origin`, not `no-referrer`: with `no-referrer` browsers send `Origin: null` on our own
    // form POSTs, which the origin guard rightly refuses. `same-origin` still sends nothing to Spotify.
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    r
}

fn result_page(status: StatusCode, heading: &str, text: &str, ok: bool) -> Response {
    let class = if ok { "flash" } else { "flash err" };
    let body = format!(
        "<div class=\"brand\">ViceTunes</div><h1>{h}</h1><div class=\"{class}\"><p style=\"margin:0\">{t}</p></div>\
         <div class=\"row\"><a class=\"btn\" href=\"/\">Back to setup</a></div>",
        h = escape_html(heading),
        t = escape_html(text),
    );
    page(status, heading, &body)
}

fn render_setup(s: &Shared, status: StatusCode) -> Response {
    let flash = s.inner.lock().unwrap().flash.take();
    let cfg = Config::load_from(&s.dir);
    let (client_id, cfg_err) = match cfg {
        Ok(c) => (c.client_id, None),
        Err(e) => (None, Some(e.to_string())),
    };
    let logged_in = client_id.as_deref().is_some_and(|id| {
        s.store
            .load()
            .ok()
            .flatten()
            .is_some_and(|t| t.client_id == id)
    });
    let flash_html = match (flash, cfg_err) {
        (_, Some(e)) => format!(
            "<div class=\"flash err\"><b>Config problem.</b> {}</div>",
            escape_html(&e)
        ),
        (Some(Flash::Error(m)), _) => {
            format!(
                "<div class=\"flash err\"><b>Problem.</b> {}</div>",
                escape_html(&m)
            )
        }
        (Some(Flash::Info(m)), _) => format!("<div class=\"flash\">{}</div>", escape_html(&m)),
        (None, None) => String::new(),
    };
    let percent = if logged_in {
        100
    } else if client_id.is_some() {
        75
    } else {
        25
    };
    let login_text = if logged_in {
        "You are logged in. You can close this tab, or log in again to refresh the permissions."
    } else if client_id.is_some() {
        "Spotify will ask you to allow ViceTunes. You come back here automatically."
    } else {
        "Save your Client ID first."
    };
    let body = SETUP_BODY
        .replace("{{PERCENT}}", &percent.to_string())
        .replace("{{FLASH}}", &flash_html)
        .replace("{{REDIRECT_URI}}", super::REDIRECT_URI)
        .replace("{{CSRF}}", &s.csrf)
        .replace(
            "{{CLIENT_ID}}",
            &escape_html(client_id.as_deref().unwrap_or("")),
        )
        .replace(
            "{{DONE_CLIENT}}",
            if client_id.is_some() { " done" } else { "" },
        )
        .replace("{{DONE_LOGIN}}", if logged_in { " done" } else { "" })
        .replace("{{LOGIN_TEXT}}", login_text)
        .replace(
            "{{LOGIN_DISABLED}}",
            if client_id.is_some() { "" } else { " disabled" },
        );
    page(status, "ViceTunes setup", &body)
}

async fn index(State(s): State<Arc<Shared>>) -> Response {
    render_setup(&s, StatusCode::OK)
}

#[derive(serde::Deserialize)]
struct ClientIdForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    client_id: String,
}

#[derive(serde::Deserialize)]
struct CsrfForm {
    #[serde(default)]
    csrf: String,
}

fn bad_csrf() -> Response {
    result_page(
        StatusCode::FORBIDDEN,
        "Request refused",
        "The form was not submitted from the ViceTunes setup page. Reload the page and try again.",
        false,
    )
}

async fn save_client_id(State(s): State<Arc<Shared>>, Form(f): Form<ClientIdForm>) -> Response {
    if !pkce::secrets_equal(&f.csrf, &s.csrf) {
        return bad_csrf();
    }
    let outcome = validate_client_id(&f.client_id).and_then(|id| {
        let mut cfg = Config::load_from(&s.dir)?;
        let changed = cfg.client_id.as_deref() != Some(id.as_str());
        cfg.client_id = Some(id);
        cfg.save_to(&s.dir)?;
        Ok(changed)
    });
    match outcome {
        Ok(changed) => {
            let mut inner = s.inner.lock().unwrap();
            if changed {
                inner.pending = None;
            }
            inner.flash = Some(Flash::Info(
                "Client ID saved. Now log in with Spotify (step 4).".into(),
            ));
            drop(inner);
            Redirect::to("/").into_response()
        }
        Err(e) => {
            s.inner.lock().unwrap().flash = Some(Flash::Error(e.to_string()));
            render_setup(&s, StatusCode::BAD_REQUEST)
        }
    }
}

async fn start_login(State(s): State<Arc<Shared>>, Form(f): Form<CsrfForm>) -> Response {
    if !pkce::secrets_equal(&f.csrf, &s.csrf) {
        return bad_csrf();
    }
    let client_id = match Config::load_from(&s.dir).ok().and_then(|c| c.client_id) {
        Some(id) => id,
        None => {
            s.inner.lock().unwrap().flash = Some(Flash::Error(
                "Save your Client ID before logging in.".into(),
            ));
            return render_setup(&s, StatusCode::BAD_REQUEST);
        }
    };
    let verifier = pkce::new_verifier();
    let state = pkce::new_state();
    let url = authorize_url(&client_id, &state, &pkce::challenge(&verifier));
    s.inner.lock().unwrap().pending = Some(Pending {
        state,
        verifier,
        client_id,
    });
    Redirect::to(&url).into_response()
}

async fn callback(
    State(s): State<Arc<Shared>>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    // 1. State first: a request that does not carry our one-time state is ignored and does not
    //    disturb a login that is really in progress.
    let pending = {
        let mut inner = s.inner.lock().unwrap();
        let ok = match (&inner.pending, q.get("state")) {
            (Some(p), Some(got)) => pkce::secrets_equal(&p.state, got),
            _ => false,
        };
        if !ok {
            None
        } else {
            inner.pending.take()
        }
    };
    let Some(pending) = pending else {
        return result_page(
            StatusCode::BAD_REQUEST,
            "Login link not valid",
            "This address was not opened by a login started on the ViceTunes setup page (missing, wrong or already used state). Start again from the setup page.",
            false,
        );
    };

    // 2. The user said no, or Spotify refused.
    if let Some(err) = q.get("error") {
        let msg = if err == "access_denied" {
            "You cancelled the login in Spotify.".to_string()
        } else {
            format!("Spotify refused the login ({err}).")
        };
        let _ = s.tx.send(Outcome::Failed(msg.clone()));
        return result_page(StatusCode::OK, "Login not completed", &msg, false);
    }
    let Some(code) = q.get("code").filter(|c| !c.is_empty()) else {
        let msg = "Spotify did not send an authorization code.";
        let _ = s.tx.send(Outcome::Failed(msg.into()));
        return result_page(StatusCode::BAD_REQUEST, "Login not completed", msg, false);
    };

    // 3. Trade the code for tokens.
    let session = Session::with_token_url(&pending.client_id, s.store.clone(), &s.token_url);
    match session.exchange_code(code, &pending.verifier).await {
        Ok(()) => {
            let _ = s.tx.send(Outcome::LoggedIn);
            result_page(
                StatusCode::OK,
                "You are logged in",
                "ViceTunes is connected to your Spotify account. You can close this tab.",
                true,
            )
        }
        Err(e) => {
            let msg = e.to_string();
            let _ = s.tx.send(Outcome::Failed(msg.clone()));
            result_page(StatusCode::BAD_GATEWAY, "Login failed", &msg, false)
        }
    }
}

/// Open `url` in the default browser (ShellExecute "open").
pub fn open_in_browser(url: &str) -> bool {
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let url = HSTRING::from(url);
    // SAFETY: all string arguments are valid NUL-terminated UTF-16 for the duration of the call.
    let r = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &url,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    r.0 as isize > 32
}

/// `vicetunes login`: serve the setup page, open the browser, wait until a login succeeds.
pub async fn login_interactive(
    opts: SetupOptions,
    open_browser: bool,
    timeout: Duration,
) -> Result<(), String> {
    let mut server = SetupServer::start(opts).await.map_err(|e| {
        format!(
            "cannot start the setup server on 127.0.0.1:{REDIRECT_PORT}: {e}. \
             Is another ViceTunes (or another program) using that port?"
        )
    })?;
    println!("Setup page: http://{}/", server.addr);
    if open_browser && !open_in_browser(&format!("http://{}/", server.addr)) {
        println!("Could not open the browser; open the address above yourself.");
    }
    println!("Waiting for you to finish in the browser (Ctrl+C to cancel)...");
    let deadline = tokio::time::Instant::now() + timeout;
    let result = loop {
        tokio::select! {
            o = server.outcomes.recv() => match o {
                Some(Outcome::LoggedIn) => break Ok(()),
                Some(Outcome::Failed(m)) => println!("Login did not complete: {m} (you can try again in the browser)"),
                None => break Err("setup server stopped".to_string()),
            },
            _ = tokio::time::sleep_until(deadline) => break Err("timed out waiting for the login".to_string()),
            _ = tokio::signal::ctrl_c() => break Err("cancelled".to_string()),
        }
    };
    server.shutdown().await;
    result
}

#[cfg(test)]
mod tests;
