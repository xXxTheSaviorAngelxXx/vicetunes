//! phone-viewer: a fake GTA VI phone for developing ViceTunes without the game.
//!
//! It plays the runner role of the VPhone Screen Protocol: opens the app's mappings, shows the
//! 512x1024 frame in a window and feeds mouse, keyboard and gamepad input into the ring.

mod drive;
mod gamepad;
mod gate;
mod keymap;
mod link;
mod selftest;
mod viewer;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;
use vphone_proto::Names;

const USAGE: &str = "\
phone-viewer: fake phone for ViceTunes (plays the runner role)

USAGE:
    phone-viewer [options]

OPTIONS:
    --scale <0.5..2>     window scale (default 1.0 = 512x1024 pixels, 1:1)
    --instance <name>    use object names with _<name> appended (match `vicetunes --instance`)
    --no-gamepad         do not initialise gilrs
    --drive <file>       headless runner: play a script of input commands and save PNG frames
    --out <dir>          drive: where the PNG files go (default .)
    --selftest           headless check against a running `vicetunes --test-pattern`, then exit
    --timeout <secs>     selftest: how long to wait for the app (default 15)
    --app-log <path>     selftest: the app's input log (default %LOCALAPPDATA%\\ViceTunes\\m0-input.log)
    -v, --verbose        log every input event sent (same as RUST_LOG=debug)
    -h, --help           show this help";

struct Args {
    scale: f32,
    instance: String,
    gamepad: bool,
    selftest: bool,
    drive: Option<PathBuf>,
    out: PathBuf,
    timeout: Duration,
    app_log: Option<PathBuf>,
    verbose: bool,
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut a = Args {
        scale: 1.0,
        instance: String::new(),
        gamepad: true,
        selftest: false,
        drive: None,
        out: PathBuf::from("."),
        timeout: Duration::from_secs(15),
        app_log: std::env::var_os("LOCALAPPDATA")
            .map(|b| PathBuf::from(b).join("ViceTunes").join("m0-input.log")),
        verbose: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--scale" => {
                let v: f32 = it
                    .next()
                    .and_then(|s| s.parse().ok())
                    .ok_or("--scale needs a number")?;
                if !(0.5..=2.0).contains(&v) {
                    return Err("--scale must be between 0.5 and 2".into());
                }
                a.scale = v;
            }
            "--instance" => a.instance = it.next().ok_or("--instance needs a value")?,
            "--no-gamepad" => a.gamepad = false,
            "--selftest" => a.selftest = true,
            "--drive" => a.drive = Some(it.next().ok_or("--drive needs a file")?.into()),
            "--out" => a.out = it.next().ok_or("--out needs a folder")?.into(),
            "--timeout" => {
                let v: f64 = it
                    .next()
                    .and_then(|s| s.parse().ok())
                    .ok_or("--timeout needs a number")?;
                a.timeout = Duration::from_secs_f64(v.max(0.0));
            }
            "--app-log" => a.app_log = Some(it.next().ok_or("--app-log needs a value")?.into()),
            "-v" | "--verbose" => a.verbose = true,
            "-h" | "--help" => return Ok(None),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(Some(a))
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(Some(a)) => a,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("error: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let default_filter = if args.verbose { "debug" } else { "info" };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(default_filter))
        .target(env_logger::Target::Stdout)
        .format(|buf, rec| {
            writeln!(
                buf,
                "{} {:5} {}",
                vphone_proto::local_timestamp(),
                rec.level(),
                rec.args()
            )
        })
        .init();

    let names = Names::with_suffix(&args.instance);
    if let Some(script) = args.drive.clone() {
        let code = drive::run(drive::Options {
            names,
            script,
            out: args.out.clone(),
            timeout: args.timeout,
        });
        return ExitCode::from(code as u8);
    }
    if args.selftest {
        let code = selftest::run(selftest::Options {
            names,
            timeout: args.timeout,
            app_log: args.app_log,
        });
        return ExitCode::from(code as u8);
    }
    match viewer::run(viewer::Options {
        names,
        scale: args.scale,
        gamepad: args.gamepad,
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log::error!("{e}");
            ExitCode::FAILURE
        }
    }
}
