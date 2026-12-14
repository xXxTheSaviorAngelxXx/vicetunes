//! Starting the real thing: the Web API client, the state hub with its reconciler, the Connect
//! fallback player and the supervisor that runs librespot. The phone UI starts without any of it
//! (and shows why); this is attempted again every few seconds until a login exists.

use super::Deps;
use crate::api::Api;
use crate::auth::Session;
use crate::config::{Config, PlayerBackend};
use crate::player::cmd::{make_factory, our_device};
use crate::player::connect::{ApiPoller, ConnectPlayer};
use crate::player::supervisor::Supervisor;
use crate::player::Player;
use crate::state::{Poller, StateHub};
use crate::tokenstore::{DpapiFileStore, TokenStore};
use crate::ui::model::Notice;
use crate::ui::notices;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Everything started, so it can be stopped again.
pub struct Services {
    pub deps: Arc<Deps>,
    stop: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
}

impl Services {
    /// Ask everything to stop and wait (briefly) for it. Playback is Spotify's; stopping the app
    /// ends the device, as it should.
    pub async fn shutdown(self) {
        let _ = self.stop.send(true);
        for t in self.tasks {
            let _ = tokio::time::timeout(Duration::from_secs(8), t).await;
        }
    }
}

/// What is wrong with the setup, if anything, without starting anything.
pub fn check_setup(dir: &Path) -> Result<(Config, Arc<dyn TokenStore>), Notice> {
    let cfg = Config::load_from(dir).map_err(|e| {
        log::warn!("cannot read the config: {e}");
        notices::no_client_id()
    })?;
    if cfg.client_id.is_none() {
        return Err(notices::no_client_id());
    }
    let store: Arc<dyn TokenStore> = Arc::new(DpapiFileStore::new(dir));
    match store.load() {
        Ok(Some(_)) => Ok((cfg, store)),
        Ok(None) => Err(notices::not_logged_in()),
        Err(e) => {
            log::warn!("cannot read the stored login: {e}");
            Err(notices::from_auth(&e.into()))
        }
    }
}

/// Build and start everything. `mode` overrides the configured player backend (`connect` never
/// starts librespot, which is what read-only checks use).
pub fn start(dir: &Path, mode: Option<PlayerBackend>) -> Result<Services, Notice> {
    let (cfg, store) = check_setup(dir)?;
    let client_id = cfg.client_id.clone().ok_or_else(notices::no_client_id)?;
    let session = Arc::new(Session::new(&client_id, store));
    let api = Arc::new(Api::new(session));
    let our = our_device(&cfg.player.device_name);
    let hub = StateHub::new(our.clone());
    let (stop_tx, stop_rx) = watch::channel(false);
    let interval = Duration::from_secs(cfg.player.poll_interval_secs.max(1));
    let mode = mode.unwrap_or(cfg.player.backend);

    let poller: Arc<dyn Poller> = Arc::new(ApiPoller::new(api.clone(), our));
    let reconciler = tokio::spawn(
        hub.clone()
            .run_reconciler(poller, interval, stop_rx.clone()),
    );
    let fallback = Arc::new(ConnectPlayer::new(api.clone(), hub.clone()));
    let factory = make_factory(dir.to_path_buf(), &cfg.player, api.clone());
    let sup = Supervisor::spawn(mode, factory, fallback.clone(), hub.clone(), stop_rx);

    let deps = Arc::new(Deps {
        api,
        hub,
        player: sup.player.clone() as Arc<dyn Player>,
        remote: fallback as Arc<dyn Player>,
        status: sup.status.clone(),
    });
    Ok(Services {
        deps,
        stop: stop_tx,
        tasks: vec![reconciler, sup.task],
    })
}

/// The device name and mode for the one-line startup message (no secrets).
pub fn describe(dir: &Path, mode: Option<PlayerBackend>) -> String {
    match Config::load_from(dir) {
        Ok(c) => format!(
            "device \"{}\", player {:?}, poll every {}s",
            c.player.device_name,
            mode.unwrap_or(c.player.backend),
            c.player.poll_interval_secs
        ),
        Err(_) => "no config yet".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokenstore::StoredTokens;
    use crate::ui::model::NoticeKind;

    #[test]
    fn setup_problems_are_named_in_order() {
        let d = tempfile::tempdir().unwrap();
        let e = check_setup(d.path()).err().unwrap();
        assert_eq!(e.kind, NoticeKind::NoClientId, "nothing configured yet");

        let cfg = Config {
            client_id: Some("0123456789abcdef0123456789abcdef".into()),
            ..Config::default()
        };
        cfg.save_to(d.path()).unwrap();
        let e = check_setup(d.path()).err().unwrap();
        assert_eq!(e.kind, NoticeKind::NotLoggedIn, "Client ID but no login");
        assert!(e.detail.contains("vicetunes login"));

        DpapiFileStore::new(d.path())
            .save(&StoredTokens {
                client_id: "0123456789abcdef0123456789abcdef".into(),
                access_token: "x".into(),
                expires_at: 0,
                refresh_token: "y".into(),
                scope: String::new(),
            })
            .unwrap();
        assert!(check_setup(d.path()).is_ok());
    }
}
