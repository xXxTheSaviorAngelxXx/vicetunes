//! The phone UI (M4/M5): Slint screens drawn by the software renderer into the shared frame,
//! one focus model for keyboard, gamepad and mouse, and a backend trait the playback code
//! implements later.
//!
//! * [`model`], [`backend`], [`mock`]: the view-model, `trait UiBackend` and fake data.
//! * [`nav`], [`osk`], [`input`], [`controller`], [`view`]: all behaviour, with no Slint in it.
//! * [`host`], [`art`]: Slint window, BGRA render target, procedural art.
//! * [`run`]: the `--ui-demo` loop and the `--ui-shots` renderer.
#![allow(dead_code)]

pub mod art;
pub mod backend;
pub mod controller;
pub mod covers;
pub mod host;
pub mod input;
pub mod live;
pub mod livecheck;
pub mod mock;
pub mod model;
pub mod nav;
pub mod notices;
pub mod nowplaying;
pub mod osk;
pub mod run;
pub mod text;
pub mod view;

pub use controller::Ui;
