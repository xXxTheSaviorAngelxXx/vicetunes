//! Spotify login: Authorization Code with PKCE (no client secret), one Client ID per user.
//!
//! - [`pkce`]: verifier, challenge, state.
//! - [`setup`]: the loopback setup/callback web server.
//! - [`Session`]: access-token lifecycle (cache, refresh before expiry, single-flight refresh,
//!   revoked refresh token handling). The Web API client in [`crate::api`] talks only to `Session`.

pub mod pkce;
pub mod setup;

use crate::tokenstore::{StoreError, StoredTokens, TokenStore};
use serde::Deserialize;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;

pub const REDIRECT_PORT: u16 = 43821;
/// Must match, character for character, the redirect URI registered in the user's Spotify app.
pub const REDIRECT_URI: &str = "http://127.0.0.1:43821/callback";
pub const AUTHORIZE_URL: &str = "https://accounts.spotify.com/authorize";
pub const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";

/// Every scope we request, and why (kept in sync with docs/spotify-setup.md).
pub const SCOPES: &[(&str, &str)] = &[
    (
        "playlist-read-private",
        "list your playlists and their tracks (GET /me/playlists, GET /playlists/{id}/items)",
    ),
    (
        "playlist-read-collaborative",
        "include collaborative playlists in your playlist list",
    ),
    (
        "user-library-read",
        "list your saved albums and Liked Songs (GET /me/albums, GET /me/tracks)",
    ),
    (
        "user-read-playback-state",
        "read what is playing, the Connect device list and the queue",
    ),
    (
        "user-modify-playback-state",
        "play, pause, skip, seek, volume, shuffle, repeat, queue, move playback between devices",
    ),
    (
        "user-read-currently-playing",
        "read the current track (GET /me/player/currently-playing)",
    ),
    (
        "streaming",
        "only for the experimental `vicetunes librespot-login --own-token`; the built-in player normally logs in with its own flow (see docs/milestones/M3.md)",
    ),
];

pub fn scope_string() -> String {
    SCOPES.iter().map(|(s, _)| *s).collect::<Vec<_>>().join(" ")
}

/// The URL the browser is sent to for consent.
pub fn authorize_url(client_id: &str, state: &str, code_challenge: &str) -> String {
    let mut u = url::Url::parse(AUTHORIZE_URL).expect("constant URL");
    u.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", REDIRECT_URI)
        .append_pair("scope", &scope_string())
        .append_pair("state", state)
        .append_pair("code_challenge_method", "S256")
        .append_pair("code_challenge", code_challenge);
    u.into()
}

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("not logged in to Spotify (run `vicetunes login`)")]
    NotLoggedIn,
    #[error("Spotify login expired or was revoked ({0}); run `vicetunes login` again")]
    ReauthRequired(String),
    #[error("Spotify rejected the Client ID ({0}); check it on the Spotify developer dashboard")]
    InvalidClient(String),
    #[error("could not reach Spotify's login service: {0}")]
    Transient(String),
    #[error("unexpected response from Spotify's login service: {0}")]
    Protocol(String),
    #[error(transparent)]
    Store(#[from] StoreError),
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    expires_in: u64,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Deserialize)]
struct TokenError {
    #[serde(default)]
    error: String,
    #[serde(default)]
    error_description: String,
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Refresh this long before the real expiry so a request never goes out with a dying token.
const REFRESH_MARGIN: u64 = 60;

struct State {
    loaded: bool,
    tokens: Option<StoredTokens>,
}

/// Owns the user's tokens for one Client ID.
pub struct Session {
    client_id: String,
    token_url: String,
    http: reqwest::Client,
    store: Arc<dyn TokenStore>,
    state: Mutex<State>,
}

impl Session {
    pub fn new(client_id: &str, store: Arc<dyn TokenStore>) -> Session {
        Session::with_token_url(client_id, store, TOKEN_URL)
    }

    /// Same, with another token endpoint (tests).
    pub fn with_token_url(client_id: &str, store: Arc<dyn TokenStore>, token_url: &str) -> Session {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .user_agent(concat!("ViceTunes/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("reqwest client");
        Session {
            client_id: client_id.to_string(),
            token_url: token_url.to_string(),
            http,
            store,
            state: Mutex::new(State {
                loaded: false,
                tokens: None,
            }),
        }
    }

    fn ensure_loaded(&self, st: &mut State) -> Result<(), AuthError> {
        if !st.loaded {
            st.tokens = self.store.load()?.filter(|t| t.client_id == self.client_id);
            st.loaded = true;
        }
        Ok(())
    }

    #[allow(dead_code)] // used by the UI from M4
    /// True if tokens for this Client ID are stored (they may still turn out to be revoked).
    pub async fn is_logged_in(&self) -> bool {
        let mut st = self.state.lock().await;
        self.ensure_loaded(&mut st).is_ok() && st.tokens.is_some()
    }

    /// A valid access token, refreshing first if it expires within a minute.
    pub async fn access_token(&self) -> Result<String, AuthError> {
        let mut st = self.state.lock().await;
        self.ensure_loaded(&mut st)?;
        match &st.tokens {
            None => Err(AuthError::NotLoggedIn),
            Some(t) if t.expires_at > unix_now() + REFRESH_MARGIN => Ok(t.access_token.clone()),
            Some(_) => self.refresh_locked(&mut st).await,
        }
    }

    /// Called after a 401: refresh unless another caller already replaced the rejected token.
    pub async fn force_refresh(&self, rejected: &str) -> Result<String, AuthError> {
        let mut st = self.state.lock().await;
        self.ensure_loaded(&mut st)?;
        match &st.tokens {
            None => Err(AuthError::NotLoggedIn),
            Some(t) if t.access_token != rejected => Ok(t.access_token.clone()),
            Some(_) => self.refresh_locked(&mut st).await,
        }
    }

    /// Finish the login: trade the authorization code for tokens and store them.
    pub async fn exchange_code(&self, code: &str, verifier: &str) -> Result<(), AuthError> {
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", REDIRECT_URI),
            ("client_id", self.client_id.as_str()),
            ("code_verifier", verifier),
        ];
        let tr = self.token_request(&form).await.map_err(|e| match e {
            AuthError::ReauthRequired(why) => AuthError::Protocol(format!(
                "Spotify rejected the login code ({why}); start the login again"
            )),
            e => e,
        })?;
        let refresh = tr
            .refresh_token
            .clone()
            .ok_or_else(|| AuthError::Protocol("the token response has no refresh_token".into()))?;
        let tokens = self.make_tokens(tr, refresh);
        self.store.save(&tokens)?;
        let mut st = self.state.lock().await;
        st.tokens = Some(tokens);
        st.loaded = true;
        Ok(())
    }

    #[allow(dead_code)] // the `logout` command clears the store directly; the UI will use this
    /// Forget the tokens (log out).
    pub async fn logout(&self) -> Result<(), AuthError> {
        let mut st = self.state.lock().await;
        self.store.clear()?;
        st.tokens = None;
        st.loaded = true;
        Ok(())
    }

    fn make_tokens(&self, tr: TokenResponse, refresh_token: String) -> StoredTokens {
        StoredTokens {
            client_id: self.client_id.clone(),
            access_token: tr.access_token,
            expires_at: unix_now() + tr.expires_in,
            refresh_token,
            scope: tr.scope.unwrap_or_default(),
        }
    }

    async fn refresh_locked(&self, st: &mut State) -> Result<String, AuthError> {
        let old = st.tokens.clone().ok_or(AuthError::NotLoggedIn)?;
        let form = [
            ("grant_type", "refresh_token"),
            ("refresh_token", old.refresh_token.as_str()),
            ("client_id", self.client_id.as_str()),
        ];
        match self.token_request(&form).await {
            Ok(tr) => {
                // Spotify only sometimes rotates the refresh token: keep the old one otherwise.
                let refresh = tr
                    .refresh_token
                    .clone()
                    .unwrap_or_else(|| old.refresh_token.clone());
                let mut new = self.make_tokens(tr, refresh);
                if new.scope.is_empty() {
                    new.scope = old.scope.clone();
                }
                self.store.save(&new)?;
                let at = new.access_token.clone();
                st.tokens = Some(new);
                Ok(at)
            }
            Err(AuthError::ReauthRequired(why)) => {
                // Revoked or expired for good: drop the tokens so the UI goes back to setup.
                let _ = self.store.clear();
                st.tokens = None;
                Err(AuthError::ReauthRequired(why))
            }
            Err(e) => Err(e),
        }
    }

    async fn token_request(&self, form: &[(&str, &str)]) -> Result<TokenResponse, AuthError> {
        let resp = self
            .http
            .post(&self.token_url)
            .form(form)
            .send()
            .await
            .map_err(|e| AuthError::Transient(e.without_url().to_string()))?;
        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| AuthError::Transient(e.without_url().to_string()))?;
        if status.is_success() {
            return serde_json::from_str(&body)
                .map_err(|e| AuthError::Protocol(format!("bad token response: {e}")));
        }
        let err: TokenError = serde_json::from_str(&body).unwrap_or(TokenError {
            error: String::new(),
            error_description: String::new(),
        });
        let detail = if err.error_description.is_empty() {
            err.error.clone()
        } else {
            format!("{}: {}", err.error, err.error_description)
        };
        Err(match err.error.as_str() {
            "invalid_grant" => AuthError::ReauthRequired(detail),
            "invalid_client" => AuthError::InvalidClient(detail),
            _ if status.as_u16() == 429 || status.is_server_error() => {
                AuthError::Transient(format!("HTTP {status}"))
            }
            _ => AuthError::Protocol(format!("HTTP {status}: {detail}")),
        })
    }
}

#[cfg(test)]
mod tests;
