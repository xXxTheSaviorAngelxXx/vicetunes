//! VPhone Screen Protocol v1: byte layouts, a testable memory-layout core, and safe Windows
//! wrappers for both roles. The spec is `docs/protocol.md`.
//!
//! * [`layout`]: constants and `#[repr(C)]` structs with compile-time size and offset asserts.
//! * [`event`], [`hid`]: typed events and HID key names.
//! * [`ring`], [`region`]: pure logic (index math, seqlock, ring) over a raw pointer; no OS calls.
//! * [`owner`]: who owns an existing mapping and when an app may take over (section 7.2).
//! * [`pad`]: gamepad buttons and axes, XInput dead zones and the change filter.
//! * [`runner`]: the runner-side raw-mode and routing rules (section 4), used by the viewer.
//! * [`endpoints`] (Windows): `PhoneApp`/`FrameWriter`/`InputReader` (app role) and
//!   `FrameReader`/`InputWriter` (runner role, used by the viewer and tests).
//! * [`draw`]: tiny BGRA canvas, bitmap font and the test-pattern corner markers.

pub mod draw;
pub mod error;
pub mod event;
pub mod hid;
pub mod layout;
pub mod nowplaying;
pub mod owner;
pub mod pad;
pub mod region;
pub mod ring;
pub mod runner;

#[cfg(windows)]
pub mod endpoints;
#[cfg(windows)]
mod win;

pub use error::{Error, Result};
pub use event::InputEvent;
pub use layout::*;
pub use owner::{InUseReason, OwnerVerdict, StaleWatch, TakeoverReason};
pub use pad::{PadAxis, PadButton};
pub use region::{FrameCursor, FrameInfo, HeaderSnapshot, PollResult, PushResult};
pub use runner::{raw_mode_active, raw_mode_wanted};

#[cfg(windows)]
pub use endpoints::{
    inspect_existing_owner, inspect_existing_owner_with, FrameReader, FrameWriter, InputReader,
    InputWriter, Names, PhoneApp, PreviousWriter,
};
#[cfg(windows)]
pub use endpoints::{NowPlayingReader, NowPlayingWriter};
#[cfg(windows)]
pub use win::{current_pid, local_timestamp, process_alive, qpc_now, OwnerMutex, OwnerState};
