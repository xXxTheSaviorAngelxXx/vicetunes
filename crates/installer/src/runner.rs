//! A "runner" is the program that runs the game on a PC (Vodka, LarpCity, ...). The installer puts
//! the plugin in the runner's `mods\` folder and checks whether that runner can show ViceTunes on
//! the in-game phone at all.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Program names of runners, by family. Names are lower case.
pub const LARP_FAMILY_EXES: &[&str] = &[
    "vodka.exe",
    "larp.exe",
    "larp-amd.exe",
    "gimzzy.exe",
    "cnf.exe",
    "cnf-larp.exe",
    "minixs.exe",
];
pub const VICTORY_FAMILY_EXES: &[&str] = &[
    "victory.exe",
    "revictory.exe",
    "darner.exe",
    "foxhound.exe",
    "oceandrive.exe",
    "vesper.exe",
    "leila.exe",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    /// LarpCity and the runners built from it (Vodka, GIMZZY, CNF, ...): one flat `mods\` loader.
    Larp,
    /// VIctory, Darner and relatives: ViceHook or a raw `.dll` loader.
    Victory,
    Unknown,
}

pub fn exe_family(file_name: &str) -> Option<Family> {
    let n = file_name.to_ascii_lowercase();
    if LARP_FAMILY_EXES.contains(&n.as_str()) {
        Some(Family::Larp)
    } else if VICTORY_FAMILY_EXES.contains(&n.as_str()) {
        Some(Family::Victory)
    } else {
        None
    }
}

pub fn is_runner_exe_name(file_name: &str) -> bool {
    exe_family(file_name).is_some()
}

/// A launcher or setup program of a runner (never the game itself).
pub fn is_launcher_exe_name(file_name: &str) -> bool {
    let n = file_name.to_ascii_lowercase();
    n.ends_with("-launcher.exe") || n.ends_with("launcher.exe")
}

/// Whether the runner's program contains the phone screen feature, judged by the names it reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhoneSupport {
    /// `LARP_PHONE_SHM`: the runner can draw another program's frame on the phone.
    pub shm: bool,
    /// `LARP_PHONE_LAUNCHER`: ViceTunes appears as an app on the phone's home screen.
    pub launcher: bool,
}

impl PhoneSupport {
    pub fn any(self) -> bool {
        self.shm || self.launcher
    }
}

const NEEDLE_SHM: &[u8] = b"LARP_PHONE_SHM";
const NEEDLE_LAUNCHER: &[u8] = b"LARP_PHONE_LAUNCHER";

/// Looks for the phone feature's variable names in a file, reading it in blocks.
pub fn scan_phone_support(exe: &Path) -> io::Result<PhoneSupport> {
    let mut f = File::open(exe)?;
    let shm = memchr::memmem::Finder::new(NEEDLE_SHM);
    let launcher = memchr::memmem::Finder::new(NEEDLE_LAUNCHER);
    let overlap = NEEDLE_LAUNCHER.len();
    let mut out = PhoneSupport::default();
    let mut buf = vec![0u8; 4 * 1024 * 1024 + overlap];
    let mut carry = 0usize;
    loop {
        let n = read_up_to(&mut f, &mut buf[carry..])?;
        if n == 0 {
            break;
        }
        let chunk = &buf[..carry + n];
        out.shm |= shm.find(chunk).is_some();
        out.launcher |= launcher.find(chunk).is_some();
        if out.shm && out.launcher {
            break;
        }
        carry = overlap.min(chunk.len());
        let start = chunk.len() - carry;
        buf.copy_within(start..start + carry, 0);
    }
    Ok(out)
}

fn read_up_to(f: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        let n = f.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

/// A runner folder the installer knows about.
#[derive(Clone, Debug)]
pub struct Runner {
    /// The folder with the runner program in it; its `mods\` folder is where the plugin goes.
    pub dir: PathBuf,
    /// The runner program, if one was found.
    pub exe: Option<PathBuf>,
    pub family: Family,
    /// How it was found, for the list shown to the player.
    pub found_by: String,
}

impl Runner {
    pub fn from_dir(dir: &Path, found_by: &str) -> Runner {
        let exe = find_runner_exe(dir);
        let family = exe
            .as_deref()
            .and_then(|e| e.file_name())
            .and_then(|n| exe_family(&n.to_string_lossy()))
            .unwrap_or_else(|| family_from_path(dir));
        Runner {
            dir: dir.to_path_buf(),
            exe,
            family,
            found_by: found_by.to_string(),
        }
    }

    pub fn mods_dir(&self) -> PathBuf {
        self.dir.join("mods")
    }

    /// A short name for the list: the runner program's name, or the folder's.
    pub fn title(&self) -> String {
        match &self.exe {
            Some(e) => e
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            None => self
                .dir
                .parent()
                .and_then(|_| self.dir.file_name())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.dir.display().to_string()),
        }
    }

    /// `None` if there is no runner program to look into (only a mods folder is known).
    pub fn phone_support(&self) -> Option<PhoneSupport> {
        let exe = self.exe.as_ref()?;
        scan_phone_support(exe).ok()
    }

    /// Which plugin file this runner's loader takes: `.asi` for the LarpCity loader, VISE and
    /// ViceHook; `.dll` for the VIctory family's raw loader when ViceHook is not there.
    pub fn plugin_file_name(&self) -> &'static str {
        let mods = self.mods_dir();
        let has_hook = ["vicehook.dll", "ViceHook.dll"]
            .iter()
            .any(|n| mods.join(n).is_file() || self.dir.join(n).is_file());
        if self.family == Family::Victory && !has_hook {
            "ViceTunes.dll"
        } else {
            "ViceTunes.asi"
        }
    }
}

fn family_from_path(dir: &Path) -> Family {
    let s = dir.to_string_lossy().to_ascii_lowercase();
    if ["\\victory", "\\darner", "\\foxhound", "\\oceandrive"]
        .iter()
        .any(|p| s.contains(p))
    {
        Family::Victory
    } else if s.contains("\\larp")
        || s.contains("vodka")
        || s.contains("gimzzy")
        || s.contains("cnf")
    {
        Family::Larp
    } else {
        Family::Unknown
    }
}

/// A runner program directly in `dir`: the first known name that exists (so `vodka.exe` wins over
/// `vodka-launcher.exe` beside it).
pub fn find_runner_exe(dir: &Path) -> Option<PathBuf> {
    LARP_FAMILY_EXES
        .iter()
        .chain(VICTORY_FAMILY_EXES)
        .map(|n| dir.join(n))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn exe_names() {
        assert_eq!(exe_family("Vodka.EXE"), Some(Family::Larp));
        assert_eq!(exe_family("darner.exe"), Some(Family::Victory));
        assert_eq!(exe_family("vodka-launcher.exe"), None);
        assert!(is_launcher_exe_name("Vodka-Launcher.exe"));
        assert!(is_launcher_exe_name("AmericasLauncher.exe"));
        assert!(!is_launcher_exe_name("vodka.exe"));
    }

    #[test]
    fn support_is_found_in_the_middle_of_a_big_file() {
        let d = tempfile::tempdir().unwrap();
        let mut big = vec![0u8; 9 * 1024 * 1024];
        big[5_000_000..5_000_000 + 14].copy_from_slice(b"LARP_PHONE_SHM");
        let p = write(d.path(), "a.exe", &big);
        assert_eq!(
            scan_phone_support(&p).unwrap(),
            PhoneSupport {
                shm: true,
                launcher: false
            }
        );
    }

    #[test]
    fn support_is_found_across_a_block_boundary() {
        let d = tempfile::tempdir().unwrap();
        // The scanner reads 4 MiB + 19 bytes at a time: put the name across that edge.
        let edge = 4 * 1024 * 1024 + 19;
        for shift in [1usize, 2, 10, 18] {
            let mut data = vec![b'x'; 2 * edge];
            let at = edge - shift;
            data[at..at + 19].copy_from_slice(b"LARP_PHONE_LAUNCHER");
            let p = write(d.path(), "b.exe", &data);
            assert!(scan_phone_support(&p).unwrap().launcher, "shift {shift}");
        }
    }

    #[test]
    fn no_support_when_the_names_are_absent_or_cut_short() {
        let d = tempfile::tempdir().unwrap();
        let p = write(
            d.path(),
            "c.exe",
            b"MZ nothing here LARP_PHONE_SH and LARP_PHONE_LAUNCH",
        );
        assert_eq!(scan_phone_support(&p).unwrap(), PhoneSupport::default());
        let p = write(d.path(), "d.exe", b"LARP_PHONE_SHM ... LARP_PHONE_LAUNCHER");
        assert_eq!(
            scan_phone_support(&p).unwrap(),
            PhoneSupport {
                shm: true,
                launcher: true
            }
        );
        assert!(scan_phone_support(&d.path().join("missing.exe")).is_err());
        let p = write(d.path(), "empty.exe", b"");
        assert!(!scan_phone_support(&p).unwrap().any());
    }

    #[test]
    fn plugin_name_follows_the_loader() {
        let d = tempfile::tempdir().unwrap();
        let vodka = d.path().join("vodka");
        std::fs::create_dir_all(&vodka).unwrap();
        write(&vodka, "vodka.exe", b"MZ");
        let r = Runner::from_dir(&vodka, "test");
        assert_eq!(r.family, Family::Larp);
        assert_eq!(r.plugin_file_name(), "ViceTunes.asi");
        assert_eq!(r.title(), "vodka");

        let vic = d.path().join("x");
        std::fs::create_dir_all(vic.join("mods")).unwrap();
        write(&vic, "victory.exe", b"MZ");
        let r = Runner::from_dir(&vic, "test");
        assert_eq!(r.family, Family::Victory);
        assert_eq!(r.plugin_file_name(), "ViceTunes.dll");
        write(&vic.join("mods"), "ViceHook.dll", b"MZ");
        assert_eq!(
            Runner::from_dir(&vic, "t").plugin_file_name(),
            "ViceTunes.asi"
        );
    }

    #[test]
    fn a_folder_without_a_runner_program_is_still_a_runner_folder() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("larp").join("somewhere");
        std::fs::create_dir_all(&f).unwrap();
        let r = Runner::from_dir(&f, "chosen");
        assert!(r.exe.is_none());
        assert!(r.phone_support().is_none());
        assert_eq!(r.mods_dir(), f.join("mods"));
        assert_eq!(r.family, Family::Larp);
    }
}
