//! librespot's own login: obtain a reusable credential once, keep it DPAPI-encrypted, reuse it.
//!
//! Why this is separate from `auth` (the Web API login):
//! * Since August 2026 Spotify no longer lets librespot log in with a Web API token from a
//!   third-party Client ID (librespot#1737: AP accepts the token, then login5 answers
//!   INVALID_CREDENTIALS; "Web API tokens can't log in to Connect"). librespot's supported flows
//!   use Spotify's own desktop Client ID, which has the redirect URI `http://127.0.0.1:8898/login`
//!   whitelisted.
//! * So `librespot-login` runs one of those flows (browser OAuth, device pairing code, or
//!   zeroconf), connects once, and stores the *reusable credential* librespot gets back (not a
//!   token: it does not expire). `LoginMethod::OwnToken` is an experiment that tries our own
//!   token anyway, so the result can be observed on a real account.

use crate::tokenstore::dpapi;
use librespot::core::{
    authentication::Credentials, cache::Cache, config::DeviceType, config::SessionConfig,
    session::Session,
};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Spotify's desktop Client ID, librespot's default (`SessionConfig::default().client_id`).
pub const LIBRESPOT_REDIRECT: &str = "http://127.0.0.1:8898/login";

/// `librespot-creds.bin`: DPAPI(JSON of the reusable credential).
pub struct LoginStore {
    path: PathBuf,
}

impl LoginStore {
    pub fn new(dir: &Path) -> LoginStore {
        LoginStore {
            path: dir.join("librespot-creds.bin"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Option<Credentials>, String> {
        let blob = match std::fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", self.path.display())),
        };
        let plain = dpapi::unprotect(&blob).map_err(|e| {
            format!(
                "cannot decrypt {} ({e}); run `vicetunes librespot-login` again",
                self.path.display()
            )
        })?;
        serde_json::from_slice(&plain).map(Some).map_err(|e| {
            format!(
                "{} is damaged ({e}); run `vicetunes librespot-login` again",
                self.path.display()
            )
        })
    }

    pub fn save(&self, creds: &Credentials) -> Result<(), String> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_vec(creds).map_err(|e| e.to_string())?;
        let blob = dpapi::protect(&json)?;
        let tmp = self.path.with_extension("bin.tmp");
        std::fs::write(&tmp, blob).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &self.path).map_err(|e| e.to_string())
    }

    pub fn clear(&self) -> Result<(), String> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

pub enum LoginMethod {
    /// Browser OAuth (PKCE) with librespot's client ID; needs port 8898 on 127.0.0.1.
    Browser,
    /// Device pairing code entered at spotify.com/pair (no port, no browser on this PC).
    Device,
    /// Wait for the Spotify app on the same network to pick this device (zeroconf).
    Zeroconf,
    /// Experiment: log in with the Web API token of our own Client ID.
    OwnToken {
        access_token: String,
        client_id: String,
    },
}

fn say(msg: &str) {
    println!("{msg}");
}

/// Log in once and store the result. Returns the Spotify user name.
pub async fn login(
    dir: &Path,
    method: LoginMethod,
    device_id: &str,
    device_name: &str,
) -> Result<String, String> {
    let mut session_config = SessionConfig {
        device_id: device_id.to_string(),
        ..SessionConfig::default()
    };
    let creds = match method {
        LoginMethod::Browser => {
            let client_id = session_config.client_id.clone();
            say(&format!(
                "Opening your browser to log in to Spotify (listening on {LIBRESPOT_REDIRECT}).\nThis is librespot's own login; it is separate from the Web API login."
            ));
            // The sync flow blocks while it waits for the redirect: keep it off the runtime threads.
            let tok = tokio::task::spawn_blocking(move || {
                librespot::oauth::OAuthClientBuilder::new(
                    &client_id,
                    LIBRESPOT_REDIRECT,
                    vec!["streaming"],
                )
                .open_in_browser()
                .build()
                .and_then(|c| c.get_access_token())
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("browser login failed: {e}"))?;
            Credentials::with_access_token(tok.access_token)
        }
        LoginMethod::Device => {
            let client = librespot::oauth::DeviceAuthClientBuilder::new(
                &session_config.client_id,
                vec!["streaming"],
            )
            .open_in_browser()
            .build()
            .map_err(|e| format!("device login: {e}"))?;
            let tok = client
                .get_access_token_async()
                .await
                .map_err(|e| format!("device login failed: {e}"))?;
            Credentials::with_access_token(tok.access_token)
        }
        LoginMethod::Zeroconf => {
            use futures_util::StreamExt;
            let mut d = librespot::discovery::Discovery::builder(
                device_id.to_string(),
                session_config.client_id.clone(),
            )
            .name(device_name.to_string())
            .device_type(DeviceType::Computer)
            .launch()
            .map_err(|e| format!("cannot start LAN discovery: {e}"))?;
            say(&format!(
                "Open the Spotify app on a device in the same network, tap the speaker icon and pick \"{device_name}\".\nWaiting up to 5 minutes ..."
            ));
            tokio::time::timeout(Duration::from_secs(300), d.next())
                .await
                .map_err(|_| "nobody picked the device within 5 minutes".to_string())?
                .ok_or_else(|| "LAN discovery stopped".to_string())?
        }
        LoginMethod::OwnToken {
            access_token,
            client_id,
        } => {
            say("Experiment: logging librespot in with the token of your own Client ID ...");
            session_config.client_id = client_id;
            Credentials::with_access_token(access_token)
        }
    };

    say("Connecting to Spotify ...");
    let cache = Cache::new(None::<&Path>, None, None, None)
        .map_err(|e| e.to_string())?
        .with_memory_credentials();
    let session = Session::new(session_config, Some(cache.clone()));
    let connected = tokio::time::timeout(Duration::from_secs(60), session.connect(creds, true))
        .await
        .map_err(|_| "Spotify did not answer within 60 s".to_string())?;
    if let Err(e) = connected {
        return Err(format!(
            "Spotify refused the login: {e}\n({})",
            super::librespot::classify(e.kind, &e.to_string())
                .kind
                .as_str()
        ));
    }
    let user = session.username();
    let reusable = cache
        .credentials()
        .ok_or("connected, but librespot returned no reusable credential")?;
    session.shutdown();
    LoginStore::new(dir).save(&reusable)?;
    Ok(user)
}
