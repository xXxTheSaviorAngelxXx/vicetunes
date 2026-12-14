//! ViceTunes phone app. `--test-pattern` draws an animated test pattern on the phone frame, logs
//! every input event, shows the latest gamepad state and demonstrates the top-level back rule
//! (`APP_AT_TOP_LEVEL`) with a pretend sub-screen. M2: Spotify login and Web API layer, driven by
//! CLI subcommands.

mod api;
mod auth;
mod cli;
mod config;
mod inputlog;
mod managed;
mod pattern;
mod player;
mod state;
#[cfg(test)]
mod testutil;
mod tokenstore;
mod ui;
mod web;

use inputlog::InputLog;
use pattern::{PatternState, Screen};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use vphone_proto::event::Describe;
use vphone_proto::layout::app_flags;
use vphone_proto::owner::V0_STALE_AFTER_MS;
use vphone_proto::{
    inspect_existing_owner, InUseReason, InputEvent, Names, OwnerMutex, OwnerState, OwnerVerdict,
    PhoneApp, TakeoverReason,
};

const USAGE: &str = "\
vicetunes

USAGE:
    vicetunes [options]                 the phone app: your Spotify on the in-game phone
    vicetunes --test-pattern [options]
    vicetunes --ui-demo [options]
    vicetunes --ui-shots <dir>
    vicetunes <command> [args]

With no mode option the phone app starts and plays Spotify through its hidden web player. Sign in
once with `vicetunes --web-login`. The older mode (--native-ui) needs `vicetunes login` and a Client
ID; see docs/building.md.

OPTIONS:
    --backend <mode>     with --native-ui, the player: librespot (default, audio on this PC), auto (fall back to
                         controlling another Spotify device) or connect (only control other
                         devices; never registers this PC as a device)
    --test-pattern       draw the animated test pattern and log all input events
    --ui-demo            run the phone UI with fake data on the real shared memory (use with phone-viewer)
    --ui-shots <dir>     render every screen to <dir>/<name>.png, headless
    --instance <name>    append _<name> to the shared-memory object names (for tests)
    --log-file <path>    input log file (default %LOCALAPPDATA%\\ViceTunes\\m0-input.log)
    --duration <secs>    exit gracefully after this many seconds (for scripts and tests)
    --stop-event <name>  stop gracefully when this named event is signalled (set by ViceTunes.asi)
    --parent-pid <pid>   stop when this process (the game) ends (set by ViceTunes.asi)
    --force              start even if a live v1 writer or a v0 app that is still publishing frames
                         owns the frame mapping (a dead or frozen one is taken over without it)
    --native-ui          the older mode: Spotify Web API + built-in player (needs a Client ID)
    --web-data-dir <dir> profile of the web player (default %LOCALAPPDATA%\\ViceTunes\\web)
    --web-gpu            let the web player use the GPU (default: software rendering, less memory)
    --web-login-check    check for an existing login without opening a window
    --web-login          only open the Spotify login window, then exit
    -h, --help           show this help

Set RUST_LOG=debug for more detail.";

struct Args {
    test_pattern: bool,
    ui_demo: bool,
    ui_shots: Option<std::path::PathBuf>,
    live_check: bool,
    backend: Option<config::PlayerBackend>,
    instance: String,
    log_file: Option<std::path::PathBuf>,
    force: bool,
    duration: Option<Duration>,
    web: web::run::WebArgs,
    managed: managed::Managed,
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut a = Args {
        test_pattern: false,
        ui_demo: false,
        ui_shots: None,
        live_check: false,
        backend: None,
        instance: String::new(),
        log_file: inputlog::default_path(),
        force: false,
        duration: None,
        web: Default::default(),
        managed: managed::Managed::default(),
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--test-pattern" => a.test_pattern = true,
            "--ui-demo" => a.ui_demo = true,
            "--ui-shots" => {
                a.ui_shots = Some(it.next().ok_or("--ui-shots needs a directory")?.into())
            }
            "--live-check" => a.live_check = true,
            "--backend" => {
                a.backend = Some(match it.next().ok_or("--backend needs a value")?.as_str() {
                    "auto" => config::PlayerBackend::Auto,
                    "librespot" => config::PlayerBackend::Librespot,
                    "connect" => config::PlayerBackend::Connect,
                    x => {
                        return Err(format!(
                            "--backend must be auto, librespot or connect, not {x}"
                        ))
                    }
                })
            }
            "--instance" => a.instance = it.next().ok_or("--instance needs a value")?,
            "--log-file" => a.log_file = Some(it.next().ok_or("--log-file needs a value")?.into()),
            "--force" => a.force = true,
            "--native-ui" => a.web.native_ui = true,
            "--web-login-check" => a.web.login_check = true,
            "--web-login" => a.web.login_only = true,
            "--web-data-dir" => {
                a.web.data_dir = Some(it.next().ok_or("--web-data-dir needs a folder")?.into())
            }
            "--web-url" => a.web.url = Some(it.next().ok_or("--web-url needs a value")?),
            "--web-fixture" => {
                a.web.fixture = Some(it.next().ok_or("--web-fixture needs a folder")?.into())
            }
            "--web-mode" => a.web.mode = Some(it.next().ok_or("--web-mode needs a value")?),
            "--web-gpu" => a.web.gpu = true,
            "--web-arg" => a
                .web
                .browser_args
                .push(it.next().ok_or("--web-arg needs a value")?),
            "--web-script" => {
                a.web.script = Some(it.next().ok_or("--web-script needs a file")?.into())
            }
            "--stop-event" => {
                a.managed.stop_event = Some(it.next().ok_or("--stop-event needs a name")?)
            }
            "--parent-pid" => {
                a.managed.parent_pid = Some(
                    it.next()
                        .ok_or("--parent-pid needs a process id")?
                        .parse()
                        .map_err(|_| "--parent-pid needs a number")?,
                )
            }
            "--duration" => {
                let v: f64 = it
                    .next()
                    .ok_or("--duration needs a value")?
                    .parse()
                    .map_err(|_| "--duration needs a number")?;
                a.duration = Some(Duration::from_secs_f64(v.max(0.0)));
            }
            "-h" | "--help" => return Ok(None),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(Some(a))
}

fn main() -> ExitCode {
    use std::io::Write;
    let mut builder =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    // Encrypted audio makes the decoders warn once per chunk (hundreds of lines per track): keep
    // those quiet unless RUST_LOG asks for them. The player logs one summary line per track.
    if !std::env::var("RUST_LOG").is_ok_and(|v| v.contains("symphonia")) {
        for t in player::guard::NOISY_TARGETS {
            builder.filter_module(t, log::LevelFilter::Error);
        }
    }
    builder
        .target(env_logger::Target::Stdout)
        .format(|buf, rec| {
            // librespot reports a refused audio key only through its log.
            player::guard::observe(rec.target(), &rec.args().to_string());
            writeln!(
                buf,
                "{} {:5} {}",
                vphone_proto::local_timestamp(),
                rec.level(),
                rec.args()
            )
        })
        .init();
    // Spotify subcommands (M2): `vicetunes login`, `whoami`, ...
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv
        .first()
        .is_some_and(|c| cli::COMMANDS.contains(&c.as_str()))
    {
        return cli::run(&argv);
    }
    let args = match parse_args() {
        Ok(Some(a)) => a,
        Ok(None) => {
            println!("{USAGE}\n\n{}", cli::USAGE);
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("error: {e}\n\n{USAGE}\n\n{}", cli::USAGE);
            return ExitCode::from(2);
        }
    };
    if args.managed.is_managed() {
        managed::quiet_crashes();
    }
    if let Some(dir) = &args.ui_shots {
        return match ui::run::run_shots(dir) {
            Ok(files) => {
                println!("wrote {} screenshots to {}", files.len(), dir.display());
                ExitCode::SUCCESS
            }
            Err(e) => {
                log::error!("{e}");
                ExitCode::FAILURE
            }
        };
    }
    let result = if args.live_check {
        ui::livecheck::run(args.backend)
    } else if args.ui_demo {
        run_ui_demo(&args)
    } else if args.test_pattern {
        run_test_pattern(&args)
    } else if args.web.native_ui {
        run_live(&args)
    } else {
        run_web(&args)
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            log::error!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// Take the phone: the owner mutex (held until the returned guard drops) and a verdict on an
/// existing frame mapping. `Err(code)` means another app owns it and we must exit with that code.
fn claim_phone(
    args: &Args,
    names: &Names,
) -> Result<Result<OwnerMutex, ExitCode>, Box<dyn std::error::Error>> {
    // Section 7: one phone app at a time. Held for the life of the process, never on the render path.
    let (owner, state) = OwnerMutex::try_acquire(&names.owner)?;
    match state {
        OwnerState::Acquired => {}
        OwnerState::AcquiredAbandoned => {
            log::warn!("previous owner exited without releasing the phone; taking over (restart rules apply)");
        }
        OwnerState::Busy if args.force => {
            log::warn!("phone owner mutex is held by another process; continuing (--force)")
        }
        OwnerState::Busy => {
            log::error!(
                "phone in use: another ViceTunes-compatible app holds {}",
                names.owner
            );
            return Ok(Err(ExitCode::from(3)));
        }
    }
    // Section 7.2: judge an existing frame mapping. A dead v1 writer or a frozen v0 mapping is
    // taken over; a live writer is not (unless --force).
    log::debug!(
        "checking for an existing frame mapping (a v0 one is watched for {V0_STALE_AFTER_MS} ms)"
    );
    match inspect_existing_owner(names, vphone_proto::current_pid())? {
        OwnerVerdict::Free | OwnerVerdict::NeedsV0Observation => {}
        OwnerVerdict::Takeover(TakeoverReason::WriterGone) => {
            log::info!("existing frame mapping has no live writer; attaching to it");
        }
        OwnerVerdict::Takeover(TakeoverReason::V0Stale) => {
            log::warn!(
                "existing v0 frame mapping has not advanced for {V0_STALE_AFTER_MS} ms: no live writer; taking over"
            );
        }
        OwnerVerdict::InUse(why) if args.force => {
            log::warn!("phone is in use ({why:?}); continuing (--force)");
        }
        OwnerVerdict::InUse(InUseReason::V0Live) => {
            log::error!("phone in use: a v0 app is publishing frames; use --force to take over");
            return Ok(Err(ExitCode::from(3)));
        }
        OwnerVerdict::InUse(InUseReason::V1Live { pid }) => {
            log::error!(
                "phone in use: process {pid} is still writing frames; use --force to take over"
            );
            return Ok(Err(ExitCode::from(3)));
        }
    }

    Ok(Ok(owner))
}

/// The flag the run loops poll: set by Ctrl+C, and by the sidecar (`--stop-event`, `--parent-pid`).
fn stop_on_ctrl_c(args: &Args) -> Result<Arc<AtomicBool>, Box<dyn std::error::Error>> {
    let stop = Arc::new(AtomicBool::new(false));
    {
        let stop = stop.clone();
        ctrlc::set_handler(move || stop.store(true, Ordering::SeqCst))?;
    }
    managed::watch(&args.managed, stop.clone());
    Ok(stop)
}

/// `--ui-demo`: the phone UI with fake data on the real mappings (for phone-viewer).
fn run_ui_demo(args: &Args) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let names = Names::with_suffix(&args.instance);
    let _owner = match claim_phone(args, &names)? {
        Ok(o) => o,
        Err(code) => return Ok(code),
    };
    let stop = stop_on_ctrl_c(args)?;
    log::info!("ui demo running; press Ctrl+C to stop");
    ui::run::run_demo(&ui::run::DemoOptions {
        names,
        duration: args.duration,
        stop,
    })?;
    Ok(ExitCode::SUCCESS)
}

/// The normal run mode: the phone UI on the player's real Spotify (see `ui::live`).
fn run_live(args: &Args) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let names = Names::with_suffix(&args.instance);
    let _owner = match claim_phone(args, &names)? {
        Ok(o) => o,
        Err(code) => return Ok(code),
    };
    let stop = stop_on_ctrl_c(args)?;
    let dir = config::app_dir()?;
    // Two worker threads are plenty: the work is a few HTTPS requests and one audio pipeline.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("vicetunes-net")
        .enable_all()
        .build()?;
    log::info!(
        "phone app: {}. Ctrl+C to stop.",
        ui::live::services::describe(&dir, args.backend)
    );
    let backend = ui::live::SpotifyBackend::launch(rt.handle().clone(), dir, args.backend);
    let shutdown = backend.shutdown_handle();
    let result = ui::run::run_ui(
        &ui::run::DemoOptions {
            names,
            duration: args.duration,
            stop,
        },
        Box::new(backend),
        "phone app",
    );
    log::info!("stopping the player ...");
    shutdown.run();
    rt.shutdown_timeout(Duration::from_secs(2));
    result?;
    Ok(ExitCode::SUCCESS)
}

fn run_test_pattern(args: &Args) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let names = Names::with_suffix(&args.instance);
    let _owner = match claim_phone(args, &names)? {
        Ok(o) => o,
        Err(code) => return Ok(code),
    };
    let stop = stop_on_ctrl_c(args)?;

    // Raw input, active, and at top level: back inputs also close the phone until the pattern
    // opens its sub-screen.
    let mut app = PhoneApp::create(
        &names,
        app_flags::RAW_INPUT | app_flags::ACTIVE | app_flags::AT_TOP_LEVEL,
    )?;
    let pid = app.frames.pid();
    log::info!(
        "frame mapping {} and input mapping {} ready (pid {pid})",
        names.fb,
        names.input
    );
    if app.frames.attached_existing() {
        log::info!(
            "attached to existing frame mapping, continuing seq from {} (previous writer {:?})",
            app.frames.seq(),
            app.frames.previous_writer()
        );
    }

    let mut input_log = InputLog::open(args.log_file.clone());
    match input_log.path() {
        Some(p) => log::info!("logging input events to {}", p.display()),
        None => log::warn!("no input log file; logging to stdout only"),
    }
    input_log.line(&format!(
        "START pid={pid} fb={} input={}",
        names.fb, names.input
    ));

    let mut pat = PatternState::new(pid, app.frames.app_flags());
    let mut events: Vec<InputEvent> = Vec::new();
    let mut last_host = app.input.host_flags();
    pat.host_flags = last_host;
    let mut dirty = true;
    let mut next_tick = Instant::now() + Duration::from_millis(100);
    let mut last_publish = Instant::now() - Duration::from_secs(1);
    let min_gap = Duration::from_millis(16);

    log::info!("test pattern running; press Ctrl+C to stop");
    let deadline = args.duration.map(|d| Instant::now() + d);
    while !stop.load(Ordering::SeqCst) && deadline.is_none_or(|d| Instant::now() < d) {
        // Poll the ring (the patched QEMU polls about every 4 ms).
        events.clear();
        app.input.drain(&mut events);
        for ev in events.drain(..) {
            let raw = ev.to_raw();
            input_log.line(&format!(
                "EVT {} (host_flags=0x{:02X})",
                Describe(&raw),
                last_host
            ));
            if matches!(ev, InputEvent::Unknown(_)) {
                log::debug!("unknown event kind {} ignored", raw.kind);
            }
            if let Some(screen) = pat.apply(ev) {
                let before = app.frames.app_flags();
                match screen {
                    Screen::Top => app.frames.set_app_flag_bits(app_flags::AT_TOP_LEVEL),
                    Screen::Sub => app.frames.clear_app_flag_bits(app_flags::AT_TOP_LEVEL),
                }
                let after = app.frames.app_flags();
                pat.app_flags = after;
                input_log.line(&format!(
                    "APP_FLAGS 0x{before:02X} -> 0x{after:02X} (screen {screen:?}, top_level={})",
                    after & app_flags::AT_TOP_LEVEL != 0
                ));
            }
            dirty = true;
        }
        let host = app.input.host_flags();
        if host != last_host {
            input_log.line(&format!("HOST_FLAGS 0x{last_host:02X} -> 0x{host:02X}"));
            last_host = host;
            pat.host_flags = host;
            dirty = true;
        }
        let now = Instant::now();
        if now >= next_tick {
            pat.tick = pat.tick.wrapping_add(1);
            next_tick += Duration::from_millis(100);
            if next_tick < now {
                next_tick = now + Duration::from_millis(100);
            }
            dirty = true;
        }
        if dirty && now.duration_since(last_publish) >= min_gap {
            let seq = app.frames.next_seq();
            let frame = pat.render(seq);
            app.frames.publish(frame)?;
            last_publish = now;
            dirty = false;
        }
        std::thread::sleep(Duration::from_millis(4));
    }

    // Graceful exit: tell the runner the app is gone (the frame mapping stays, see section 2.5).
    app.frames.deactivate();
    input_log.line(&format!("STOP seq={}", app.frames.seq()));
    log::info!("stopped; app_flags bit 1 cleared");
    Ok(ExitCode::SUCCESS)
}

/// The default mode: our phone screens on top of Spotify's web player, which runs hidden.
fn run_web(args: &Args) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let names = Names::with_suffix(&args.instance);
    let dir = config::app_dir()?;
    let opts = web::run::options(&args.web, &dir)?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("vicetunes-net")
        .enable_all()
        .build()?;
    if args.web.login_only || args.web.login_check {
        let stop = stop_on_ctrl_c(args)?;
        let ok = web::run::login_only(
            rt.handle().clone(),
            opts,
            args.duration,
            &stop,
            args.web.login_check,
        );
        log::info!("login {}", if ok { "found" } else { "not completed" });
        return Ok(if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    let _owner = match claim_phone(args, &names)? {
        Ok(o) => o,
        Err(code) => return Ok(code),
    };
    let stop = stop_on_ctrl_c(args)?;
    log::info!(
        "phone app: Spotify web player, profile {}",
        opts.data_dir.display()
    );
    let backend = web::WebBackend::launch(rt.handle().clone(), opts);
    let shutdown = backend.shutdown_handle();
    let result = ui::run::run_ui(
        &ui::run::DemoOptions {
            names,
            duration: args.duration,
            stop,
        },
        Box::new(backend),
        "phone app",
    );
    log::info!("closing the web player ...");
    shutdown.run();
    rt.shutdown_timeout(Duration::from_secs(2));
    result?;
    Ok(ExitCode::SUCCESS)
}
