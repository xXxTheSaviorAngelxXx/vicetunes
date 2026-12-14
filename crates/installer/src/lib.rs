//! The ViceTunes installer: finds game runner folders, installs, upgrades, repairs and removes
//! ViceTunes without the player touching a file, and checks the whole setup (`doctor`).
//!
//! Layout: `discover` (where are the runners), `runner` (what a runner is and whether it has the
//! phone feature), `install` (the plan and the changes), `manifest` (the record of what we
//! installed, with hashes), `envstore` (the two per-user switches), `doctor`, `mask`, and `ui`
//! (the console dialogue), `cliapp` (the command line program that both executables share),
//! `wizard` (the state of the window, no drawing code), `services` (what the window asks the
//! machine to do) and `samples` (invented data for the pictures of the window). The drawing
//! itself lives in the `Install-ViceTunes` program (`gui`, `shots`, `ui/installer.slint`).

pub mod cli;
pub mod cliapp;
pub mod discover;
pub mod doctor;
pub mod envstore;
pub mod fsutil;
pub mod install;
pub mod locations;
pub mod manifest;
pub mod mask;
pub mod procs;
pub mod runner;
pub mod samples;
pub mod services;
pub mod ui;
pub mod winutil;
pub mod wizard;
