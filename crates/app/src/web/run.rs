//! Starting web mode: where the profile lives, the command-line options and the login-only run.

use super::backend::{WebBackend, WebOptions};
use super::life::Phase;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use webhost::HostMode;

pub const PLAYER_URL: &str = "https://open.spotify.com/";

/// Command-line options of web mode (all optional).
#[derive(Default, Clone)]
pub struct WebArgs {
    /// `--native-ui`: the Web API + librespot backend instead.
    pub native_ui: bool,
    /// `--web-data-dir`.
    pub data_dir: Option<PathBuf>,
    /// `--web-login`: only the login window, then exit.
    pub login_only: bool,
    /// Check only, never open a sign-in window.
    pub login_check: bool,
    /// `--web-url`: another start page (a local test page needs `--web-fixture` too).
    pub url: Option<String>,
    /// `--web-fixture DIR`: serve DIR at https://vicetunes.test/ inside the web view (tests).
    pub fixture: Option<PathBuf>,
    /// `--web-mode hidden|unmapped|offscreen|onscreen` (development).
    pub mode: Option<String>,
    /// `--web-gpu`: let the browser use the GPU (by default it renders in software: playback is the
    /// same, the GPU process and its memory go away).
    pub gpu: bool,
    /// `--web-arg`: extra browser switch (development; repeatable).
    pub browser_args: Vec<String>,
    /// `--web-script FILE`: use this page script instead of the built-in one (development).
    pub script: Option<PathBuf>,
}

/// `%LOCALAPPDATA%\ViceTunes\web`.
pub fn default_data_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(|v| PathBuf::from(v).join("ViceTunes").join("web"))
}

pub fn parse_mode(s: &str) -> Option<HostMode> {
    Some(match s {
        "hidden" => HostMode::Hidden,
        "unmapped" => HostMode::Unmapped,
        "offscreen" => HostMode::Offscreen,
        "onscreen" => HostMode::OnScreen,
        _ => return None,
    })
}

pub fn options(args: &WebArgs, app_dir: &Path) -> Result<WebOptions, String> {
    let data_dir = args
        .data_dir
        .clone()
        .or_else(default_data_dir)
        .ok_or("no %LOCALAPPDATA%: pass --web-data-dir")?;
    // WebView2 creates this folder on its first start: no folder yet means a first run.
    let first_run = !data_dir.join("EBWebView").exists();
    let _ = std::fs::create_dir_all(&data_dir);
    let mode = match args.mode.as_deref() {
        None => HostMode::Hidden,
        Some(m) => {
            parse_mode(m).ok_or("--web-mode must be hidden, unmapped, offscreen or onscreen")?
        }
    };
    let (url, virtual_host) = match &args.fixture {
        Some(dir) => (
            args.url
                .clone()
                .unwrap_or_else(|| "https://vicetunes.test/index.html".into()),
            Some(("vicetunes.test".to_string(), dir.clone())),
        ),
        None => (args.url.clone().unwrap_or_else(|| PLAYER_URL.into()), None),
    };
    let extra_hosts = if args.fixture.is_some() {
        vec!["vicetunes.test".to_string()]
    } else {
        Vec::new()
    };
    let script = match &args.script {
        Some(p) => Some(std::fs::read_to_string(p).map_err(|e| format!("--web-script: {e}"))?),
        None => None,
    };
    Ok(WebOptions {
        data_dir,
        app_dir: app_dir.to_path_buf(),
        url,
        viewport: (1100, 900),
        scale: 1.0,
        idle_mode: mode,
        low_memory: false,
        browser_args: {
            let mut a = args.browser_args.clone();
            if !args.gpu {
                a.insert(0, "--disable-gpu".to_string());
            }
            a
        },
        first_run,
        extra_hosts,
        virtual_host,
        script,
        assume_login: args.fixture.is_some(),
    })
}

/// `vicetunes --web-login`: open the login window, wait until the person is logged in (or closes
/// the window, or `limit` passes), then end. Returns whether a login exists afterwards.
pub fn login_only(
    handle: tokio::runtime::Handle,
    mut opts: WebOptions,
    limit: Option<Duration>,
    stop: &std::sync::atomic::AtomicBool,
    check_only: bool,
) -> bool {
    // This loop owns opening the window. Avoid a second request from Life.
    opts.first_run = false;
    let limit = if check_only {
        Some(limit.unwrap_or(Duration::from_secs(12)))
    } else {
        limit
    };
    let backend = WebBackend::launch(handle, opts);
    let shutdown = backend.shutdown_handle();
    let start = Instant::now();
    let mut opened = None;
    let mut ok = false;
    loop {
        std::thread::sleep(Duration::from_millis(300));
        if stop.load(std::sync::atomic::Ordering::Relaxed)
            || limit.is_some_and(|l| start.elapsed() > l)
        {
            break;
        }
        match backend.phase() {
            Phase::Ready => {
                ok = true;
                break;
            }
            Phase::NeedLogin if check_only => break,
            Phase::NeedLogin if opened.is_none() => {
                backend.open_login();
                opened = Some(Instant::now());
            }
            Phase::Offline | Phase::RuntimeMissing | Phase::Failed(_) => break,
            _ => {}
        }
        // The window was opened and closed again without a login: stop.
        if !backend.login_open() && opened.is_some_and(|at| at.elapsed() > Duration::from_secs(3)) {
            // Phase is NeedLogin again after the check; give the cookie check a moment.
            std::thread::sleep(Duration::from_secs(2));
            ok = backend.phase() == Phase::Ready;
            break;
        }
    }
    shutdown.run();
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_defaults_and_overrides() {
        let d = tempfile::tempdir().unwrap();
        let args = WebArgs {
            data_dir: Some(d.path().join("profile")),
            ..Default::default()
        };
        let o = options(&args, d.path()).unwrap();
        assert!(o.first_run, "no profile folder yet");
        assert_eq!(o.url, PLAYER_URL);
        assert_eq!(
            o.browser_args,
            ["--disable-gpu"],
            "software rendering by default"
        );
        assert_eq!(o.idle_mode, HostMode::Hidden);
        assert!(o.virtual_host.is_none() && o.extra_hosts.is_empty());

        std::fs::create_dir_all(d.path().join("profile").join("EBWebView")).unwrap();
        let mut args = args;
        args.gpu = true;
        args.browser_args = vec!["--x".into()];
        args.mode = Some("unmapped".into());
        let o = options(&args, d.path()).unwrap();
        assert!(!o.first_run, "the browser has made its folder");
        assert_eq!(o.browser_args, ["--x"]);
        assert_eq!(o.idle_mode, HostMode::Unmapped);
        args.mode = Some("sideways".into());
        assert!(options(&args, d.path()).is_err());
    }

    #[test]
    fn a_fixture_page_is_served_from_a_virtual_host() {
        let d = tempfile::tempdir().unwrap();
        let args = WebArgs {
            data_dir: Some(d.path().join("p")),
            fixture: Some(d.path().to_path_buf()),
            ..Default::default()
        };
        let o = options(&args, d.path()).unwrap();
        assert_eq!(o.url, "https://vicetunes.test/index.html");
        assert_eq!(o.extra_hosts, ["vicetunes.test"]);
        assert!(o.virtual_host.is_some());
    }
}
