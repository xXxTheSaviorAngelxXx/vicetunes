//! The folders the installer works with. Everything derives from three base folders, so a test
//! (or `--local-appdata` and friends) can move the whole world into a temporary directory.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Locations {
    /// `%LOCALAPPDATA%`: the app is installed in `ViceTunes` below it; AmericasLauncher lives here too.
    pub local_appdata: PathBuf,
    /// `%APPDATA%`: the player's own data (login, settings) is kept in `ViceTunes` below it.
    pub appdata: PathBuf,
    /// `%USERPROFILE%`: where Downloads and Desktop are.
    pub userprofile: PathBuf,
}

impl Locations {
    /// From the environment. Each base can be replaced by an override (command-line options).
    pub fn from_env(
        local_appdata: Option<PathBuf>,
        appdata: Option<PathBuf>,
        userprofile: Option<PathBuf>,
    ) -> Result<Locations, String> {
        let get = |over: Option<PathBuf>, var: &str| -> Result<PathBuf, String> {
            if let Some(p) = over {
                return Ok(p);
            }
            std::env::var_os(var)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .ok_or_else(|| format!("Windows did not tell me where %{var}% is."))
        };
        Ok(Locations {
            local_appdata: get(local_appdata, "LOCALAPPDATA")?,
            appdata: get(appdata, "APPDATA")?,
            userprofile: get(userprofile, "USERPROFILE")?,
        })
    }

    /// Three folders below `base`, for tests.
    pub fn below(base: &Path) -> Locations {
        Locations {
            local_appdata: base.join("Local"),
            appdata: base.join("Roaming"),
            userprofile: base.join("Profile"),
        }
    }

    /// Where the app and its logs are installed (`%LOCALAPPDATA%\ViceTunes`).
    pub fn app_home(&self) -> PathBuf {
        self.local_appdata.join("ViceTunes")
    }

    /// The player's own data: login, settings, search history (`%APPDATA%\ViceTunes`).
    pub fn user_data(&self) -> PathBuf {
        self.appdata.join("ViceTunes")
    }

    /// The hidden web player's browser profile. It holds the Spotify login, so it is the player's
    /// own data although it lies in the app folder (`%LOCALAPPDATA%\ViceTunes\web`).
    pub fn web_profile(&self) -> PathBuf {
        self.app_home().join("web")
    }

    /// The folders with the player's own data that exist now.
    pub fn existing_data(&self) -> Vec<PathBuf> {
        [self.user_data(), self.web_profile()]
            .into_iter()
            .filter(|p| p.exists())
            .collect()
    }

    pub fn manifest_path(&self) -> PathBuf {
        self.app_home().join("install-manifest.json")
    }

    /// The user name, taken from the profile folder name.
    pub fn user_name(&self) -> String {
        self.userprofile
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}
