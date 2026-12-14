//! A pretend machine in a temporary folder: a download, runner folders and the user's folders.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use vicetunes_installer::envstore::MemoryEnv;
use vicetunes_installer::install::{Ctx, InstallRequest, Mode, Payload};
use vicetunes_installer::locations::Locations;
use vicetunes_installer::procs::NoProcesses;

pub const ASI_V1: &[u8] = b"MZ plugin version one";
pub const APP_V1: &[u8] = b"MZ app version one";

pub struct World {
    pub tmp: tempfile::TempDir,
    pub loc: Locations,
    pub payload_dir: PathBuf,
    pub env: MemoryEnv,
}

pub fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

impl World {
    pub fn new() -> World {
        let tmp = tempfile::tempdir().unwrap();
        let loc = Locations::below(tmp.path());
        let payload_dir = tmp.path().join("download");
        let w = World {
            tmp,
            loc,
            payload_dir,
            env: MemoryEnv::default(),
        };
        w.make_payload(ASI_V1, APP_V1);
        w
    }

    pub fn make_payload(&self, asi: &[u8], app: &[u8]) {
        let d = &self.payload_dir;
        write(&d.join("ViceTunes.asi"), asi);
        write(&d.join("ViceTunes.dll"), asi);
        write(&d.join("app/vicetunes.exe"), app);
        write(&d.join("app/LICENSES/MIT.txt"), b"licence text");
        // Player settings are never shipped to the player's machine by the installer.
        write(&d.join("app/config.toml"), b"client_id = \"x\"");
    }

    pub fn payload(&self) -> Payload {
        Payload::locate(&self.payload_dir).unwrap()
    }

    /// A Vodka-like runner folder; `strings` are what its program mentions.
    pub fn runner(&self, name: &str, strings: &[&str]) -> PathBuf {
        let dir = self.tmp.path().join("Games").join(name);
        let mut exe = b"MZ\0\0 runner program ".to_vec();
        for s in strings {
            exe.extend_from_slice(s.as_bytes());
            exe.extend_from_slice(b"\0 filler ");
        }
        write(&dir.join("vodka.exe"), &exe);
        write(&dir.join("D3D12/agility.dll"), b"MZ other runner file");
        dir
    }

    pub fn full_runner(&self, name: &str) -> PathBuf {
        self.runner(name, &["LARP_PHONE_SHM", "LARP_PHONE_LAUNCHER"])
    }

    pub fn ctx<'a>(
        &'a mut self,
        procs: &'a dyn vicetunes_installer::procs::ProcessProbe,
    ) -> Ctx<'a> {
        Ctx {
            loc: &self.loc,
            procs,
            env: &mut self.env,
        }
    }

    pub fn install(
        &mut self,
        runners: &[&Path],
        mode: Mode,
    ) -> vicetunes_installer::install::Report {
        let payload = self.payload();
        let req = InstallRequest {
            runners: runners.iter().map(|p| p.to_path_buf()).collect(),
            mode,
            set_env: true,
        };
        let procs = NoProcesses;
        let mut ctx = self.ctx(&procs);
        vicetunes_installer::install::install(&mut ctx, &payload, &req)
    }

    pub fn home(&self) -> PathBuf {
        self.loc.app_home()
    }
}

/// Every file below `dir` with its bytes, for before/after comparisons.
pub fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                out.push((
                    p.strip_prefix(root).unwrap().to_string_lossy().into_owned(),
                    std::fs::read(&p).unwrap(),
                ));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

pub fn messages(r: &vicetunes_installer::install::Report) -> String {
    r.lines
        .iter()
        .map(|l| l.text.clone())
        .collect::<Vec<_>>()
        .join("\n")
}
