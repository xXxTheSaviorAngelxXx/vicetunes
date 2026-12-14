//! `%APPDATA%\ViceTunes\config.toml` and the app directory.
//!
//! The directory holds `config.toml`, the encrypted token file and (later) search history.
//! `VICETUNES_HOME` overrides the whole directory (tests, portable installs, the sidecar shim).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// Environment variable that overrides the app directory.
pub const HOME_ENV: &str = "VICETUNES_HOME";

/// The app directory: `$VICETUNES_HOME`, else `%APPDATA%\ViceTunes`.
pub fn app_dir() -> Result<PathBuf, ConfigError> {
    resolve_app_dir(
        std::env::var_os(HOME_ENV).as_deref(),
        std::env::var_os("APPDATA").as_deref(),
    )
}

fn resolve_app_dir(
    home: Option<&std::ffi::OsStr>,
    appdata: Option<&std::ffi::OsStr>,
) -> Result<PathBuf, ConfigError> {
    if let Some(h) = home.filter(|h| !h.is_empty()) {
        return Ok(PathBuf::from(h));
    }
    match appdata.filter(|a| !a.is_empty()) {
        Some(a) => Ok(PathBuf::from(a).join("ViceTunes")),
        None => Err(ConfigError::NoAppDir),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error(
        "cannot find the app directory: %APPDATA% is not set (set VICETUNES_HOME to override)"
    )]
    NoAppDir,
    #[error("config file {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("config file {path} is not valid TOML: {message}")]
    Parse { path: PathBuf, message: String },
    #[error("invalid Client ID: {0}")]
    InvalidClientId(String),
}

/// Which player implementation drives playback (M3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayerBackend {
    /// librespot first, fall back to the Spotify desktop app.
    Auto,
    #[default]
    Librespot,
    Connect,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The user's own Spotify developer app Client ID (32 hex characters). Not a secret.
    pub client_id: Option<String>,
    pub player: PlayerSection,
    /// action name -> key/button names. Placeholder until the input layer exists.
    pub keybinds: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlayerSection {
    pub backend: PlayerBackend,
    /// Name of the Spotify Connect device librespot registers.
    pub device_name: String,
    /// Audio output device name for the rodio backend (None = system default).
    pub audio_device: Option<String>,
    /// Also announce the device on the local network (mDNS/zeroconf). Off by default: it may
    /// trigger a Windows firewall prompt. The cloud announcement works without it.
    pub discovery: bool,
    /// Start volume (percent) when the device has no remembered volume yet.
    pub initial_volume: u8,
    /// Seconds between Web API reconcile polls of the playback state.
    pub poll_interval_secs: u64,
}

pub const DEFAULT_DEVICE_NAME: &str = "ViceTunes (GTA VI)";

impl Default for PlayerSection {
    fn default() -> Self {
        PlayerSection {
            backend: PlayerBackend::default(),
            device_name: DEFAULT_DEVICE_NAME.to_string(),
            audio_device: None,
            discovery: false,
            initial_volume: 50,
            poll_interval_secs: 5,
        }
    }
}

/// A Spotify Client ID is 32 lowercase hex characters. Returns the normalised (lowercase) form.
pub fn validate_client_id(raw: &str) -> Result<String, ConfigError> {
    let s = raw.trim();
    if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ConfigError::InvalidClientId(
            "expected 32 hexadecimal characters (copy it from the app page on the Spotify developer dashboard)".into(),
        ));
    }
    Ok(s.to_ascii_lowercase())
}

impl Config {
    pub fn path_in(dir: &Path) -> PathBuf {
        dir.join("config.toml")
    }

    /// Load from `dir`; a missing file gives the defaults.
    pub fn load_from(dir: &Path) -> Result<Config, ConfigError> {
        let path = Self::path_in(dir);
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).map_err(|e| ConfigError::Parse {
                path,
                message: e.to_string(),
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
            Err(source) => Err(ConfigError::Io { path, source }),
        }
    }

    /// Write atomically (temp file + rename) so a crash never leaves a half-written config.
    pub fn save_to(&self, dir: &Path) -> Result<(), ConfigError> {
        let path = Self::path_in(dir);
        let io_err = |source| ConfigError::Io {
            path: path.clone(),
            source,
        };
        std::fs::create_dir_all(dir).map_err(io_err)?;
        let text = toml::to_string_pretty(self).map_err(|e| ConfigError::Parse {
            path: path.clone(),
            message: e.to_string(),
        })?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(io_err)?;
        std::fs::rename(&tmp, &path).map_err(io_err)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn home_override_wins() {
        let d = resolve_app_dir(Some(OsStr::new("D:\\x")), Some(OsStr::new("C:\\a"))).unwrap();
        assert_eq!(d, PathBuf::from("D:\\x"));
    }

    #[test]
    fn appdata_default_and_missing() {
        let d = resolve_app_dir(None, Some(OsStr::new("C:\\a"))).unwrap();
        assert_eq!(d, PathBuf::from("C:\\a").join("ViceTunes"));
        let d = resolve_app_dir(Some(OsStr::new("")), Some(OsStr::new("C:\\a"))).unwrap();
        assert_eq!(d, PathBuf::from("C:\\a").join("ViceTunes"));
        assert!(matches!(
            resolve_app_dir(None, None),
            Err(ConfigError::NoAppDir)
        ));
    }

    #[test]
    fn missing_file_is_default_and_round_trips() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(Config::load_from(t.path()).unwrap(), Config::default());
        assert_eq!(Config::default().player.backend, PlayerBackend::Librespot);
        let mut c = Config {
            client_id: Some("0123456789abcdef0123456789abcdef".into()),
            ..Config::default()
        };
        c.player.backend = PlayerBackend::Connect;
        c.keybinds.insert("play_pause".into(), vec!["Space".into()]);
        c.save_to(t.path()).unwrap();
        assert_eq!(Config::load_from(t.path()).unwrap(), c);
    }

    #[test]
    fn partial_and_bad_files() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(
            Config::path_in(t.path()),
            "[player]\nbackend = \"librespot\"\n",
        )
        .unwrap();
        let c = Config::load_from(t.path()).unwrap();
        assert_eq!(c.player.backend, PlayerBackend::Librespot);
        assert!(c.client_id.is_none());
        std::fs::write(Config::path_in(t.path()), "client_id = [").unwrap();
        assert!(matches!(
            Config::load_from(t.path()),
            Err(ConfigError::Parse { .. })
        ));
    }

    #[test]
    fn client_id_validation() {
        assert_eq!(
            validate_client_id("  0123456789ABCDEF0123456789abcdef \n").unwrap(),
            "0123456789abcdef0123456789abcdef"
        );
        assert!(validate_client_id("short").is_err());
        assert!(validate_client_id("0123456789abcdef0123456789abcdeg").is_err());
        assert!(validate_client_id("").is_err());
    }
}
