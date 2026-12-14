//! `Install-ViceTunes.exe`. Double-click it for the installer window. Give it a command
//! (`doctor`, `install ...`, `--help`) and it works as the command line tool; for scripts and
//! support the console twin `Install-ViceTunes-Console.exe` is the better choice, because shells
//! wait for a console program and take its exit code.
//!
//! This is a windowed program, so a double-click opens no black console window.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod generated {
    slint::include_modules!();
}
mod gui;
mod shots;

use vicetunes_installer::cli::{self, Command, Options};
use vicetunes_installer::{cliapp, winutil};

/// The window opens for no command at all, and for a folder dropped on the program's icon.
fn wants_window(o: &Options) -> bool {
    o.command == Command::Interactive || (o.folders_only && !o.yes)
}

/// `--ui-shots DIR` and `--write-icon DIR`: development helpers, not for players.
fn dev_option(args: &[String]) -> Option<i32> {
    let value = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .map(|i| args.get(i + 1).cloned())
    };
    if let Some(dir) = value("--ui-shots") {
        winutil::attach_parent_console();
        return Some(match dir {
            None => {
                eprintln!("--ui-shots needs a folder");
                2
            }
            Some(d) => match shots::ui_shots(std::path::Path::new(&d)) {
                Ok(n) => {
                    println!("wrote {n} pictures to {d}");
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            },
        });
    }
    if let Some(dir) = value("--write-icon") {
        winutil::attach_parent_console();
        return Some(match dir {
            None => {
                eprintln!("--write-icon needs a folder");
                2
            }
            Some(d) => match shots::write_icon(std::path::Path::new(&d)) {
                Ok(()) => {
                    println!("wrote the icon to {d}");
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            },
        });
    }
    None
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = dev_option(&args) {
        std::process::exit(code);
    }
    match cli::parse(&args) {
        Ok(o) if wants_window(&o) => {
            let result = std::panic::catch_unwind(|| gui::run(&o));
            let code = match result {
                Ok(Ok(())) => 0,
                Ok(Err(e)) => {
                    winutil::message_box(
                        "ViceTunes Setup",
                        &format!(
                            "The setup window could not open.\n\n{e}\n\nYou can still use the text version: run Install-ViceTunes-Console.exe from the same folder."
                        ),
                    );
                    1
                }
                Err(_) => {
                    winutil::message_box(
                        "ViceTunes Setup",
                        "Something unexpected went wrong. Nothing was changed. You can use the text version: run Install-ViceTunes-Console.exe from the same folder.",
                    );
                    1
                }
            };
            std::process::exit(code);
        }
        _ => {
            winutil::attach_parent_console();
            std::process::exit(cliapp::run(&args, false));
        }
    }
}
