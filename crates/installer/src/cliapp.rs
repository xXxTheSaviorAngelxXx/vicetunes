//! The command line tool: everything `Install-ViceTunes-Console.exe` does, and what
//! `Install-ViceTunes.exe` does when it is given arguments. One implementation for both programs.

use crate::cli::{self, Command, Options};
use crate::envstore::{EnvStore, MemoryEnv};
use crate::locations::Locations;
use crate::procs::{NoProcesses, ProcessProbe, SystemProcesses};
use crate::ui::{self, App, Io};
use std::io::{BufReader, Write};
use std::path::PathBuf;

/// The world a command works in, built from the command line (tests move all of it into a temp
/// folder with the override options).
pub struct Setup {
    pub loc: Locations,
    pub procs: Box<dyn ProcessProbe + Send + Sync>,
    pub env: Box<dyn EnvStore + Send>,
    pub payload_dir: PathBuf,
    pub names: vphone_proto::Names,
    pub process_env: Vec<(String, String)>,
}

impl Setup {
    pub fn from_options(opts: &Options) -> Result<Setup, String> {
        let loc = Locations::from_env(
            opts.local_appdata.clone(),
            opts.appdata.clone(),
            opts.userprofile.clone(),
        )?;
        let payload_dir = opts.payload.clone().unwrap_or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.to_path_buf()))
                .unwrap_or_default()
        });
        let procs: Box<dyn ProcessProbe + Send + Sync> = if opts.no_process_scan {
            Box::new(NoProcesses)
        } else {
            Box::new(SystemProcesses)
        };
        let env = make_env(opts);
        let process_env = ["VICETUNES_HOME", "LARP_NO_MODS"]
            .iter()
            .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), v)))
            .collect();
        Ok(Setup {
            loc,
            procs,
            env,
            payload_dir,
            names: vphone_proto::Names::with_suffix(&opts.instance),
            process_env,
        })
    }
}

#[cfg(windows)]
fn make_env(opts: &Options) -> Box<dyn EnvStore + Send> {
    use crate::envstore::RegistryEnv;
    match &opts.env_key {
        Some(key) => Box::new(RegistryEnv::at(key)),
        None if opts.no_env && opts.command == Command::Interactive => {
            Box::new(MemoryEnv::default())
        }
        None => Box::new(RegistryEnv::user_environment()),
    }
}

#[cfg(not(windows))]
fn make_env(_opts: &Options) -> Box<dyn EnvStore + Send> {
    Box::new(MemoryEnv::default())
}

/// True when this program owns its console, which is what happens on a double-click of a console
/// program: the window would vanish with the last line, so we wait for Enter first.
#[cfg(windows)]
fn owns_console() -> bool {
    use windows::Win32::System::Console::GetConsoleProcessList;
    let mut ids = [0u32; 4];
    // SAFETY: plain query into a local buffer.
    let n = unsafe { GetConsoleProcessList(&mut ids) };
    n <= 1
}

#[cfg(not(windows))]
fn owns_console() -> bool {
    false
}

fn pause_if_needed(pause: bool) {
    if pause && owns_console() {
        print!("\nPress Enter to close this window.");
        let _ = std::io::stdout().flush();
        let mut s = String::new();
        let _ = std::io::stdin().read_line(&mut s);
    }
}

/// Runs the command line `args` (without the program name) and returns the exit code.
/// `pause_on_exit`: keep a console that this program opened open until Enter (the console
/// program does this; the windowed program never owns a console).
pub fn run(args: &[String], pause_on_exit: bool) -> i32 {
    let opts = match cli::parse(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}\n\n{}", cli::USAGE);
            pause_if_needed(pause_on_exit);
            return 2;
        }
    };
    let mut setup = match Setup::from_options(&opts) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            pause_if_needed(pause_on_exit);
            return 2;
        }
    };
    let mut app = App {
        loc: setup.loc.clone(),
        procs: setup.procs.as_ref(),
        env: setup.env.as_mut(),
        payload_dir: setup.payload_dir.clone(),
        names: setup.names.clone(),
        process_env: setup.process_env.clone(),
        browse: Some(ui::browse_for_folder),
    };
    let stdin = std::io::stdin();
    let mut input = BufReader::new(stdin.lock());
    let mut out = std::io::stdout();
    let code = {
        let mut io = Io {
            input: &mut input,
            out: &mut out,
        };
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            ui::run(&opts, &mut app, &mut io)
        }))
        .unwrap_or_else(|_| {
            eprintln!(
                "Something unexpected went wrong. Nothing else was changed. Please report this."
            );
            1
        })
    };
    drop(input);
    pause_if_needed(pause_on_exit);
    code
}
