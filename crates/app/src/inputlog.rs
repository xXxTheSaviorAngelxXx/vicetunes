//! Timestamped input log: every line goes to stdout and to a file.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Default log path: `%LOCALAPPDATA%\ViceTunes\m0-input.log`.
pub fn default_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(Path::new(&base).join("ViceTunes").join("m0-input.log"))
}

pub struct InputLog {
    file: Option<File>,
    path: Option<PathBuf>,
}

impl InputLog {
    /// Open (append) the log file; on failure log a warning and carry on with stdout only.
    pub fn open(path: Option<PathBuf>) -> InputLog {
        let file = path.as_ref().and_then(|p| {
            if let Some(dir) = p.parent() {
                if let Err(e) = std::fs::create_dir_all(dir) {
                    log::warn!("cannot create {}: {e}", dir.display());
                    return None;
                }
            }
            match OpenOptions::new().create(true).append(true).open(p) {
                Ok(f) => Some(f),
                Err(e) => {
                    log::warn!("cannot open {}: {e}", p.display());
                    None
                }
            }
        });
        InputLog { file, path }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Write one timestamped line to stdout and the file.
    pub fn line(&mut self, text: &str) {
        let line = format!("{} {}", vphone_proto::local_timestamp(), text);
        println!("{line}");
        if let Some(f) = &mut self.file {
            if let Err(e) = writeln!(f, "{line}").and_then(|()| f.flush()) {
                log::warn!("log write failed: {e}");
                self.file = None;
            }
        }
    }
}
