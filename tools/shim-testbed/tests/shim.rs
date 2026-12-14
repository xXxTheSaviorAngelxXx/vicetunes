//! The real `ViceTunes.asi` (built from `crates/sidecar`) loaded into a test host that behaves like
//! a game runner, starting a fake app. Every name the plugin could share with a running ViceTunes
//! (mutex, stop event, app folder) is private to the test.

use shim_testbed::process_alive;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const HOST_EXE: &str = env!("CARGO_BIN_EXE_shim-testhost");
const FAKE_APP_EXE: &str = env!("CARGO_BIN_EXE_shim-fakeapp");

/// Builds the sidecar the way it is shipped (release, own workspace) and returns the DLL.
fn sidecar_dll() -> &'static Path {
    static DLL: OnceLock<PathBuf> = OnceLock::new();
    DLL.get_or_init(|| {
        // Its own target directory below the workspace one: never mixed with the main builds.
        let base = std::env::var_os("CARGO_TARGET_DIR").map_or_else(
            || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"),
            PathBuf::from,
        );
        let target = base.join("shim-sidecar");
        let manifest =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/sidecar/Cargo.toml");
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let status = Command::new(cargo)
            .args(["build", "--release", "--manifest-path"])
            .arg(&manifest)
            .arg("--target-dir")
            .arg(&target)
            .status()
            .expect("run cargo to build the sidecar");
        assert!(status.success(), "building crates/sidecar failed");
        let dll = target.join("release").join("vicetunes_sidecar.dll");
        assert!(dll.is_file(), "{} missing", dll.display());
        dll
    })
}

struct Sandbox {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    out: PathBuf,
    mutex: String,
}

impl Sandbox {
    fn new(with_app: bool) -> Sandbox {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("runner");
        let home = tmp.path().join("ViceTunes");
        let out = tmp.path().join("out");
        for d in [&root, &home, &out] {
            std::fs::create_dir_all(d).unwrap();
        }
        if with_app {
            std::fs::copy(FAKE_APP_EXE, home.join("vicetunes.exe")).unwrap();
        }
        let id = tmp
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .replace('.', "_");
        Sandbox {
            mutex: format!("Local\\ViceTunes_Shim_test_{id}"),
            _tmp: tmp,
            root,
            home,
            out,
        }
    }

    /// A copy of the sidecar under the given file name (`ViceTunes.asi`, `ViceTunes.dll`).
    fn plugin(&self, name: &str) -> PathBuf {
        let dir = self.root.join("mods");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::copy(sidecar_dll(), &p).unwrap();
        p
    }

    /// Starts a host process with the given executable name, loading `plugins`.
    fn start_host(
        &self,
        host_name: &str,
        plugins: &[PathBuf],
        mode: &str,
        end: &str,
        run_ms: u32,
        extra_env: &[(&str, &str)],
    ) -> Host {
        let host = self.root.join(host_name);
        std::fs::copy(HOST_EXE, &host).unwrap();
        let mut cmd = Command::new(&host);
        cmd.args(plugins)
            .args(["--run-ms", &run_ms.to_string(), "--end", end])
            .env("VICETUNES_HOME", &self.home)
            .env("VICETUNES_SHIM_MUTEX", &self.mutex)
            .env("VICETUNES_SHIM_RESTART_BASE_MS", "50")
            .env("FAKEAPP_DIR", &self.out)
            .env("FAKEAPP_MODE", mode)
            .env_remove("VICETUNES_SHIM_HOSTS")
            .env_remove("VICETUNES_SHIM_DISABLE")
            .stdout(Stdio::piped());
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(line.starts_with("loaded"), "host said {line:?}");
        Host {
            child,
            first_line: line,
        }
    }

    /// Pids of the fake apps that started, from their marker files.
    fn started(&self) -> Vec<u32> {
        self.markers("started-")
    }

    fn stopped(&self) -> Vec<u32> {
        self.markers("stopped-")
    }

    fn markers(&self, prefix: &str) -> Vec<u32> {
        let mut v: Vec<u32> = std::fs::read_dir(&self.out)
            .unwrap()
            .flatten()
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.strip_prefix(prefix)?.strip_suffix(".txt")?.parse().ok()
            })
            .collect();
        v.sort();
        v
    }

    fn marker_text(&self, prefix: &str, pid: u32) -> String {
        std::fs::read_to_string(self.out.join(format!("{prefix}{pid}.txt"))).unwrap_or_default()
    }

    fn shim_log(&self) -> String {
        std::fs::read_to_string(self.home.join("shim.log")).unwrap_or_default()
    }
}

struct Host {
    child: Child,
    first_line: String,
}

impl Host {
    fn load_ms(&self) -> u128 {
        self.first_line
            .split("load_ms=")
            .nth(1)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_until(what: &str, timeout_ms: u64, mut cond: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < end {
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out waiting for: {what}");
}

fn settle() {
    std::thread::sleep(Duration::from_millis(700));
}

// ---- the DLL itself -------------------------------------------------------------------------

/// The names of the DLLs a PE file imports (normal and delay-load tables), lower-cased.
fn pe_imports(bytes: &[u8]) -> Vec<String> {
    let u16_at = |o: usize| u16::from_le_bytes(bytes[o..o + 2].try_into().unwrap()) as usize;
    let u32_at = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap()) as usize;
    assert_eq!(&bytes[..2], b"MZ");
    let pe = u32_at(0x3C);
    assert_eq!(&bytes[pe..pe + 4], b"PE\0\0");
    let sections = u16_at(pe + 6);
    let opt_size = u16_at(pe + 20);
    let opt = pe + 24;
    assert_eq!(u16_at(opt), 0x20B, "expected a PE32+ (x64) file");
    let dirs = opt + 112;
    let sect0 = opt + opt_size;
    let rva_to_off = |rva: usize| -> usize {
        for i in 0..sections {
            let s = sect0 + i * 40;
            let (vsize, vaddr, rsize, raw) = (
                u32_at(s + 8),
                u32_at(s + 12),
                u32_at(s + 16),
                u32_at(s + 20),
            );
            if rva >= vaddr && rva < vaddr + vsize.max(rsize) {
                return rva - vaddr + raw;
            }
        }
        panic!("rva {rva:#x} is in no section");
    };
    let cstr = |off: usize| {
        let end = bytes[off..].iter().position(|&b| b == 0).unwrap();
        String::from_utf8_lossy(&bytes[off..off + end]).to_ascii_lowercase()
    };
    let mut names = Vec::new();
    // Import directory (entry 1): 20-byte descriptors, name RVA at +12.
    let (import_rva, _) = (u32_at(dirs + 8), u32_at(dirs + 12));
    if import_rva != 0 {
        let mut d = rva_to_off(import_rva);
        while u32_at(d + 12) != 0 {
            names.push(cstr(rva_to_off(u32_at(d + 12))));
            d += 20;
        }
    }
    // Delay-load directory (entry 13): 32-byte descriptors, name RVA at +4.
    let delay_rva = u32_at(dirs + 13 * 8);
    if delay_rva != 0 {
        let mut d = rva_to_off(delay_rva);
        while u32_at(d + 4) != 0 {
            names.push(cstr(rva_to_off(u32_at(d + 4))));
            d += 32;
        }
    }
    names
}

#[test]
fn imports_are_kernel32_only() {
    let bytes = std::fs::read(sidecar_dll()).unwrap();
    let imports = pe_imports(&bytes);
    assert!(!imports.is_empty());
    for dll in &imports {
        assert!(
            dll == "kernel32.dll" || dll == "user32.dll",
            "the sidecar imports {dll}; only kernel32 and user32 are allowed"
        );
    }
    // A dynamic C runtime would show up as vcruntime/ucrt/api-ms-win-crt imports; none above.
    assert!(imports
        .iter()
        .all(|d| !d.contains("vcruntime") && !d.contains("api-ms")));
}

// ---- behaviour -----------------------------------------------------------------------------

#[test]
fn starts_the_app_hidden_and_stops_it_gracefully_when_the_host_exits() {
    let sb = Sandbox::new(true);
    let asi = sb.plugin("ViceTunes.asi");
    let mut host = sb.start_host("vodka.exe", &[asi], "normal", "exit", 1500, &[]);
    assert!(
        host.load_ms() < 1000,
        "loading the plugin took {} ms",
        host.load_ms()
    );
    wait_until("the app to start", 5000, || !sb.started().is_empty());
    let pid = sb.started()[0];
    assert!(process_alive(pid));
    let info = sb.marker_text("started-", pid);
    assert!(
        info.contains("--stop-event Local\\ViceTunes_Stop_"),
        "{info}"
    );
    assert!(info.contains("--parent-pid "), "{info}");
    assert!(
        info.contains("console_visible=false"),
        "the app got a visible console: {info}"
    );
    assert!(
        info.contains(&format!("cwd={}", sb.home.display())),
        "{info}"
    );
    // Output goes to app.log, not to a console.
    wait_until("app.log to get the app's output", 3000, || {
        std::fs::read_to_string(sb.home.join("app.log"))
            .is_ok_and(|t| t.contains("hello from stdout"))
    });

    let status = host.child.wait().unwrap();
    assert!(
        status.success(),
        "the host (the game) must exit normally: {status}"
    );
    // The host's exit waits for the app to stop, so the proof is already there.
    assert_eq!(
        sb.stopped(),
        vec![pid],
        "the app was not asked to stop first"
    );
    assert!(!process_alive(pid), "the app outlived the host");
    let log = sb.shim_log();
    assert!(log.contains("starting"), "{log}");
}

#[test]
fn a_killed_host_leaves_no_orphan() {
    for end in ["wait", "terminate"] {
        let sb = Sandbox::new(true);
        let asi = sb.plugin("ViceTunes.asi");
        // The app ignores the stop event: only the job object can end it.
        let mut host = sb.start_host("vodka.exe", &[asi], "ignore", end, 1500, &[]);
        wait_until("the app to start", 5000, || !sb.started().is_empty());
        let pid = sb.started()[0];
        assert!(process_alive(pid));
        if end == "wait" {
            host.child.kill().unwrap();
        }
        let _ = host.child.wait();
        wait_until("the orphan to die", 5000, || !process_alive(pid));
        assert!(sb.stopped().is_empty());
    }
}

#[test]
fn double_load_starts_one_app() {
    let sb = Sandbox::new(true);
    let asi = sb.plugin("ViceTunes.asi");
    let dll = sb.plugin("ViceTunes.dll");
    assert_eq!(std::fs::read(&asi).unwrap(), std::fs::read(&dll).unwrap());
    let mut host = sb.start_host("vodka.exe", &[asi, dll], "normal", "exit", 1500, &[]);
    wait_until("the app to start", 5000, || !sb.started().is_empty());
    settle();
    assert_eq!(sb.started().len(), 1, "two plugin copies started two apps");
    assert_eq!(sb.shim_log().matches("starting").count(), 1);
    assert!(host.child.wait().unwrap().success());
}

#[test]
fn a_missing_app_is_logged_and_harmless() {
    let sb = Sandbox::new(false);
    let asi = sb.plugin("ViceTunes.asi");
    let mut host = sb.start_host("vodka.exe", &[asi], "normal", "exit", 800, &[]);
    assert!(host.child.wait().unwrap().success());
    assert!(sb.started().is_empty());
    let log = sb.shim_log();
    assert!(log.contains("not found"), "{log}");
}

#[test]
fn without_an_install_folder_nothing_is_created() {
    let sb = Sandbox::new(false);
    std::fs::remove_dir_all(&sb.home).unwrap();
    let asi = sb.plugin("ViceTunes.asi");
    let mut host = sb.start_host("vodka.exe", &[asi], "normal", "exit", 800, &[]);
    assert!(host.child.wait().unwrap().success());
    assert!(
        !sb.home.exists(),
        "the plugin created {}",
        sb.home.display()
    );
}

#[test]
fn a_crashing_app_is_restarted_a_few_times_then_left_alone() {
    let sb = Sandbox::new(true);
    let asi = sb.plugin("ViceTunes.asi");
    let mut host = sb.start_host("vodka.exe", &[asi], "crash", "exit", 2500, &[]);
    wait_until("1 start and 3 restarts", 8000, || sb.started().len() >= 4);
    settle();
    assert_eq!(sb.started().len(), 4, "1 start + 3 restarts, then give up");
    assert!(
        host.child.try_wait().unwrap().is_none(),
        "the host must not be affected"
    );
    let log = sb.shim_log();
    assert!(log.contains("exit code 7"), "{log}");
    assert!(log.contains("restarting the app"), "{log}");
    assert!(log.contains("giving up"), "{log}");
    assert!(host.child.wait().unwrap().success());
}

#[test]
fn phone_in_use_is_not_retried() {
    let sb = Sandbox::new(true);
    let asi = sb.plugin("ViceTunes.asi");
    let mut host = sb.start_host("vodka.exe", &[asi], "busy", "exit", 1200, &[]);
    wait_until("the app to start", 5000, || !sb.started().is_empty());
    settle();
    assert_eq!(sb.started().len(), 1);
    assert!(sb.shim_log().contains("another phone app owns the phone"));
    assert!(host.child.wait().unwrap().success());
}

#[test]
fn only_game_runners_start_the_app() {
    // A launcher and an unrelated program: nothing happens, nothing is logged.
    for name in ["vodka-launcher.exe", "AmericasLauncher.exe", "notepad2.exe"] {
        let sb = Sandbox::new(true);
        let asi = sb.plugin("ViceTunes.asi");
        let mut host = sb.start_host(name, &[asi], "normal", "exit", 900, &[]);
        settle();
        assert!(sb.started().is_empty(), "started the app inside {name}");
        assert!(host.child.wait().unwrap().success());
        assert!(sb.shim_log().is_empty(), "{name}: {}", sb.shim_log());
    }
    // The support override lists an unusual runner by exact name.
    let sb = Sandbox::new(true);
    let asi = sb.plugin("ViceTunes.asi");
    let mut host = sb.start_host(
        "notepad2.exe",
        &[asi],
        "normal",
        "exit",
        1500,
        &[("VICETUNES_SHIM_HOSTS", "NotePad2.exe")],
    );
    wait_until("the app to start", 5000, || !sb.started().is_empty());
    assert!(host.child.wait().unwrap().success());
}

#[test]
fn the_disable_switch_stops_everything() {
    let sb = Sandbox::new(true);
    let asi = sb.plugin("ViceTunes.asi");
    let mut host = sb.start_host(
        "vodka.exe",
        &[asi],
        "normal",
        "exit",
        900,
        &[("VICETUNES_SHIM_DISABLE", "1")],
    );
    settle();
    assert!(sb.started().is_empty());
    assert!(host.child.wait().unwrap().success());
}

#[test]
fn logs_stay_bounded() {
    let sb = Sandbox::new(true);
    std::fs::write(sb.home.join("shim.log"), vec![b'x'; 200 * 1024]).unwrap();
    std::fs::write(sb.home.join("app.log"), vec![b'y'; 200 * 1024]).unwrap();
    let asi = sb.plugin("ViceTunes.asi");
    let mut host = sb.start_host("vodka.exe", &[asi], "normal", "exit", 1200, &[]);
    wait_until("the app to start", 5000, || !sb.started().is_empty());
    assert!(host.child.wait().unwrap().success());
    for name in ["shim.log", "app.log"] {
        let size = std::fs::metadata(sb.home.join(name)).unwrap().len();
        assert!(size < 8 * 1024, "{name} was not rotated ({size} bytes)");
        assert_eq!(
            std::fs::metadata(sb.home.join(format!("{name}.1")))
                .unwrap()
                .len(),
            200 * 1024
        );
    }
}
