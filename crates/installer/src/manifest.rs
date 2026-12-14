//! `install-manifest.json`: every file the installer put on the machine, with its hash. It is the
//! only thing that says "this file is ours": the installer never changes or removes a file that is
//! not recorded here (or whose content no longer matches what it recorded).

use crate::fsutil::{norm, same_path};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

pub const SCHEMA: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    /// Part of the app in `%LOCALAPPDATA%\ViceTunes`, shared by all runners.
    App,
    /// The plugin in one runner's `mods\` folder.
    Plugin,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    pub path: String,
    pub sha256: String,
    pub size: u64,
    pub kind: FileKind,
    /// The runner folder a plugin file belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunnerRecord {
    pub dir: String,
    pub installed_at: String,
}

/// A per-user environment variable the installer added.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvRecord {
    pub name: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub schema: u32,
    pub installer_version: String,
    pub updated_at: String,
    #[serde(default)]
    pub runners: Vec<RunnerRecord>,
    #[serde(default)]
    pub files: Vec<FileRecord>,
    #[serde(default)]
    pub env: Vec<EnvRecord>,
}

#[derive(Debug)]
pub enum ManifestError {
    Io(io::Error),
    Parse(String),
    TooNew(u32),
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ManifestError::Io(e) => write!(f, "cannot read the install record: {e}"),
            ManifestError::Parse(e) => write!(f, "the install record is damaged: {e}"),
            ManifestError::TooNew(v) => write!(
                f,
                "the install record was written by a newer installer (format {v}); use that installer"
            ),
        }
    }
}

impl Manifest {
    pub fn new(version: &str, now: &str) -> Manifest {
        Manifest {
            schema: SCHEMA,
            installer_version: version.to_string(),
            updated_at: now.to_string(),
            runners: Vec::new(),
            files: Vec::new(),
            env: Vec::new(),
        }
    }

    /// `Ok(None)` when there is no manifest yet.
    pub fn load(path: &Path) -> Result<Option<Manifest>, ManifestError> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(ManifestError::Io(e)),
        };
        let m: Manifest =
            serde_json::from_str(&text).map_err(|e| ManifestError::Parse(e.to_string()))?;
        if m.schema > SCHEMA {
            return Err(ManifestError::TooNew(m.schema));
        }
        Ok(Some(m))
    }

    /// Writes through a temporary file and a rename.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        let tmp = path.with_extension("json.vt-new");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
    }

    pub fn file(&self, path: &Path) -> Option<&FileRecord> {
        let key = norm(path);
        self.files.iter().find(|f| norm(Path::new(&f.path)) == key)
    }

    /// Records (or replaces the record of) a file.
    pub fn record_file(&mut self, rec: FileRecord) {
        let key = norm(Path::new(&rec.path));
        self.files.retain(|f| norm(Path::new(&f.path)) != key);
        self.files.push(rec);
    }

    pub fn forget_file(&mut self, path: &Path) {
        let key = norm(path);
        self.files.retain(|f| norm(Path::new(&f.path)) != key);
    }

    pub fn has_runner(&self, dir: &Path) -> bool {
        self.runners
            .iter()
            .any(|r| same_path(Path::new(&r.dir), dir))
    }

    pub fn add_runner(&mut self, dir: &Path, now: &str) {
        if !self.has_runner(dir) {
            self.runners.push(RunnerRecord {
                dir: dir.to_string_lossy().into_owned(),
                installed_at: now.to_string(),
            });
        }
    }

    pub fn forget_runner(&mut self, dir: &Path) {
        self.runners.retain(|r| !same_path(Path::new(&r.dir), dir));
    }

    pub fn runner_dirs(&self) -> Vec<PathBuf> {
        self.runners.iter().map(|r| PathBuf::from(&r.dir)).collect()
    }

    /// The plugin files recorded for one runner.
    pub fn plugin_files(&self, runner: &Path) -> Vec<&FileRecord> {
        self.files
            .iter()
            .filter(|f| {
                f.kind == FileKind::Plugin
                    && f.runner
                        .as_deref()
                        .is_some_and(|r| same_path(Path::new(r), runner))
            })
            .collect()
    }

    pub fn app_files(&self) -> Vec<&FileRecord> {
        self.files
            .iter()
            .filter(|f| f.kind == FileKind::App)
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.runners.is_empty() && self.files.is_empty() && self.env.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(path: &str, sha: &str, kind: FileKind, runner: Option<&str>) -> FileRecord {
        FileRecord {
            path: path.into(),
            sha256: sha.into(),
            size: 3,
            kind,
            runner: runner.map(Into::into),
        }
    }

    #[test]
    fn round_trip_and_lookup_ignores_case() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("m.json");
        let mut m = Manifest::new("0.1.0", "now");
        m.record_file(rec(
            "C:\\A\\ViceTunes.asi",
            "aa",
            FileKind::Plugin,
            Some("C:\\A"),
        ));
        m.record_file(rec("C:\\app\\vicetunes.exe", "bb", FileKind::App, None));
        m.add_runner(Path::new("C:\\A"), "now");
        m.env.push(EnvRecord {
            name: "LARP_PHONE_SHM".into(),
            value: "1".into(),
        });
        m.save(&p).unwrap();
        let back = Manifest::load(&p).unwrap().unwrap();
        assert_eq!(back, m);
        assert_eq!(
            back.file(Path::new("c:/a/vicetunes.ASI")).unwrap().sha256,
            "aa"
        );
        assert_eq!(back.plugin_files(Path::new("c:\\a\\")).len(), 1);
        assert_eq!(back.app_files().len(), 1);
        assert!(back.has_runner(Path::new("c:\\a")));
    }

    #[test]
    fn recording_twice_replaces() {
        let mut m = Manifest::new("0.1.0", "now");
        m.record_file(rec("C:\\x", "1", FileKind::App, None));
        m.record_file(rec("c:\\X", "2", FileKind::App, None));
        assert_eq!(m.files.len(), 1);
        assert_eq!(m.files[0].sha256, "2");
        m.forget_file(Path::new("C:\\x"));
        assert!(m.is_empty());
    }

    #[test]
    fn missing_damaged_and_newer_manifests() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("m.json");
        assert!(Manifest::load(&p).unwrap().is_none());
        std::fs::write(&p, "{ not json").unwrap();
        assert!(matches!(Manifest::load(&p), Err(ManifestError::Parse(_))));
        std::fs::write(
            &p,
            r#"{"schema":99,"installer_version":"9","updated_at":"x"}"#,
        )
        .unwrap();
        assert!(matches!(Manifest::load(&p), Err(ManifestError::TooNew(99))));
        // Fields added later (unknown) and fields left out (defaults) are fine.
        std::fs::write(
            &p,
            r#"{"schema":1,"installer_version":"1","updated_at":"x","future":true}"#,
        )
        .unwrap();
        assert!(Manifest::load(&p).unwrap().unwrap().is_empty());
    }

    #[test]
    fn forgetting_a_runner() {
        let mut m = Manifest::new("1", "now");
        m.add_runner(Path::new("C:\\A"), "t");
        m.add_runner(Path::new("c:\\a\\"), "t");
        assert_eq!(m.runners.len(), 1);
        m.forget_runner(Path::new("C:\\a"));
        assert!(m.runners.is_empty());
    }
}
