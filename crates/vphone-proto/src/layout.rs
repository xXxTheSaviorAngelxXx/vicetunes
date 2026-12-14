//! Constants and `#[repr(C)]` layouts of the VPhone Screen Protocol v1 (see `docs/protocol.md`).

use core::mem::{offset_of, size_of};

/// Frame mapping name (section 1).
pub const FB_NAME: &str = r"Local\GTA6_VPhone_FB";
/// Input mapping name (section 1).
pub const INPUT_NAME: &str = r"Local\GTA6_VPhone_Input";
/// Owner mutex name (section 7).
pub const OWNER_NAME: &str = r"Local\GTA6_VPhone_Owner";

/// `"FHPV"` in memory.
pub const FB_MAGIC: u32 = 0x5650_4846;
/// `"IHPV"` in memory.
pub const INPUT_MAGIC: u32 = 0x5650_4849;

/// Frame header size; pixels start at this byte offset.
pub const FB_HEADER_SIZE: usize = 64;
/// Largest pixel area the runner accepts (1024 x 2048 x 4 bytes).
pub const FB_MAX_PIXEL_BYTES: usize = 8_388_608;
/// Exact size of the frame mapping (64 + 8 MiB).
pub const FB_MAPPING_SIZE: usize = FB_HEADER_SIZE + FB_MAX_PIXEL_BYTES;

/// Frame width used by v1 apps for their whole lifetime.
pub const FRAME_WIDTH: u32 = 512;
/// Frame height used by v1 apps for their whole lifetime.
pub const FRAME_HEIGHT: u32 = 1024;
/// Bytes in one 512 x 1024 BGRA frame.
pub const FRAME_BYTES: usize = FRAME_WIDTH as usize * FRAME_HEIGHT as usize * 4;

/// Protocol version written by this crate into `proto_version`.
pub const PROTO_VERSION: u32 = 1;

/// Input header size in bytes.
pub const INPUT_HEADER_SIZE: usize = 16;
/// Size of one event.
pub const EVENT_SIZE: usize = 16;
/// Number of ring slots.
pub const RING_SLOTS: usize = 64;
/// Usable capacity: one slot is sacrificed to tell full from empty.
pub const RING_CAPACITY: u32 = 63;
/// Exact size of the input mapping.
pub const INPUT_MAPPING_SIZE: usize = INPUT_HEADER_SIZE + RING_SLOTS * EVENT_SIZE;

/// Bits of `app_flags` (frame header offset 32). Written by the app; the runner only reads them.
/// Bits 4 to 31 are reserved: writers keep them zero, readers ignore them.
pub mod app_flags {
    /// bit 0: the app wants raw keyboard, mouse and gamepad events (raw mode).
    pub const RAW_INPUT: u32 = 1 << 0;
    /// bit 1: the app is the active phone app.
    pub const ACTIVE: u32 = 1 << 1;
    /// bit 2, `APP_AT_TOP_LEVEL`: the app has nothing to go back to. While set, back inputs are
    /// also passed to the game so that the game closes the phone; while clear the app handles
    /// back itself and the runner keeps them from the game.
    pub const AT_TOP_LEVEL: u32 = 1 << 2;
    /// bit 3: the app is playing music audibly on this machine (the runner's radio station uses it
    /// to decide what to silence; protocol.md 2.7).
    pub const PLAYING: u32 = 1 << 3;
    /// Every bit this version defines.
    pub const KNOWN: u32 = RAW_INPUT | ACTIVE | AT_TOP_LEVEL | PLAYING;
}

/// [`app_flags::AT_TOP_LEVEL`] under its protocol name.
pub const APP_AT_TOP_LEVEL: u32 = app_flags::AT_TOP_LEVEL;

/// Bits of `host_flags` (input header offset 12). Written by the runner; the app only reads them.
/// Bits 4 to 31 are reserved: writers keep them zero, readers ignore them.
pub mod host_flags {
    /// bit 0: the in-game phone is up. The only truth for "is the phone open"; how the runner
    /// detects it is the runner's business (protocol.md section 5).
    pub const PHONE_UP: u32 = 1 << 0;
    /// bit 1: the runner is showing this app's frame on the phone.
    pub const APP_VISIBLE: u32 = 1 << 1;
    /// bit 2: raw mode is active: the runner forwards raw input to the ring and keeps it from the
    /// game. See [`crate::runner::raw_mode_wanted`].
    pub const RAW_MODE_ACTIVE: u32 = 1 << 2;
    /// bit 3: the phone is rotated to landscape.
    pub const LANDSCAPE: u32 = 1 << 3;
    /// bit 4: user or menu pause, independent of phone and window focus.
    pub const GAME_PAUSED: u32 = 1 << 4;
    /// bit 5: ViceTunes is tuned and the radio is on in the player's vehicle.
    pub const RADIO_TUNED: u32 = 1 << 5;
    /// bit 6: the radio station list is open.
    pub const RADIO_LIST_OPEN: u32 = 1 << 6;
    /// bit 7: the ViceTunes station is in the radio wheel.
    pub const RADIO_INSERTED: u32 = 1 << 7;
    /// bit 8: the player chose a stock station or Radio Off in the wheel (a level; cleared by the
    /// runner when music starts again or the station is tuned).
    pub const RADIO_PICKED: u32 = 1 << 8;
    /// Every bit this version defines.
    pub const KNOWN: u32 = GAME_PAUSED
        | PHONE_UP
        | APP_VISIBLE
        | RAW_MODE_ACTIVE
        | LANDSCAPE
        | RADIO_TUNED
        | RADIO_LIST_OPEN
        | RADIO_INSERTED
        | RADIO_PICKED;
}

/// Frame mapping header, bytes 0 to 63. Documentation of the layout; the accessors in
/// [`crate::region`] use the `OFF_*` offsets and atomics instead of references to this type.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FbHeader {
    pub magic: u32,
    pub width: u32,
    pub height: u32,
    pub seq: u32,
    pub seq_begin: u32,
    pub proto_version: u32,
    pub stride_bytes: u32,
    pub pixel_format: u32,
    pub app_flags: u32,
    pub writer_pid: u32,
    pub orientation_deg: u32,
    pub reserved0: u32,
    pub frame_qpc: u64,
    pub reserved1: u64,
}

/// Input mapping header, bytes 0 to 15.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputHeader {
    pub magic: u32,
    pub write_idx: u32,
    pub read_idx: u32,
    pub host_flags: u32,
}

/// One 16-byte event as stored in the ring.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RawEvent {
    pub kind: u32,
    pub id: u32,
    pub x: f32,
    pub y: f32,
}

pub(crate) const OFF_MAGIC: usize = offset_of!(FbHeader, magic);
pub(crate) const OFF_WIDTH: usize = offset_of!(FbHeader, width);
pub(crate) const OFF_HEIGHT: usize = offset_of!(FbHeader, height);
pub(crate) const OFF_SEQ: usize = offset_of!(FbHeader, seq);
pub(crate) const OFF_SEQ_BEGIN: usize = offset_of!(FbHeader, seq_begin);
pub(crate) const OFF_PROTO_VERSION: usize = offset_of!(FbHeader, proto_version);
pub(crate) const OFF_STRIDE: usize = offset_of!(FbHeader, stride_bytes);
pub(crate) const OFF_PIXEL_FORMAT: usize = offset_of!(FbHeader, pixel_format);
pub(crate) const OFF_APP_FLAGS: usize = offset_of!(FbHeader, app_flags);
pub(crate) const OFF_WRITER_PID: usize = offset_of!(FbHeader, writer_pid);
pub(crate) const OFF_ORIENTATION: usize = offset_of!(FbHeader, orientation_deg);
/// The app's heartbeat: a millisecond counter the app stores at least every 250 ms while it runs
/// (header word 44, formerly reserved). Zero means "no heartbeat".
pub(crate) const OFF_HEARTBEAT: usize = offset_of!(FbHeader, reserved0);
pub(crate) const OFF_FRAME_QPC: usize = offset_of!(FbHeader, frame_qpc);

pub(crate) const OFF_IN_MAGIC: usize = offset_of!(InputHeader, magic);
pub(crate) const OFF_IN_WRITE: usize = offset_of!(InputHeader, write_idx);
pub(crate) const OFF_IN_READ: usize = offset_of!(InputHeader, read_idx);
pub(crate) const OFF_IN_HOST_FLAGS: usize = offset_of!(InputHeader, host_flags);

// Compile-time layout checks against protocol.md sections 2.1, 3.1 and 3.2.
const _: () = {
    assert!(size_of::<FbHeader>() == FB_HEADER_SIZE);
    assert!(OFF_MAGIC == 0);
    assert!(OFF_WIDTH == 4);
    assert!(OFF_HEIGHT == 8);
    assert!(OFF_SEQ == 12);
    assert!(OFF_SEQ_BEGIN == 16);
    assert!(OFF_PROTO_VERSION == 20);
    assert!(OFF_STRIDE == 24);
    assert!(OFF_PIXEL_FORMAT == 28);
    assert!(OFF_APP_FLAGS == 32);
    assert!(OFF_WRITER_PID == 36);
    assert!(OFF_ORIENTATION == 40);
    assert!(offset_of!(FbHeader, reserved0) == 44);
    assert!(OFF_FRAME_QPC == 48);
    assert!(offset_of!(FbHeader, reserved1) == 56);
    assert!(OFF_FRAME_QPC.is_multiple_of(8));

    assert!(size_of::<InputHeader>() == INPUT_HEADER_SIZE);
    assert!(OFF_IN_MAGIC == 0);
    assert!(OFF_IN_WRITE == 4);
    assert!(OFF_IN_READ == 8);
    assert!(OFF_IN_HOST_FLAGS == 12);

    assert!(size_of::<RawEvent>() == EVENT_SIZE);
    assert!(offset_of!(RawEvent, kind) == 0);
    assert!(offset_of!(RawEvent, id) == 4);
    assert!(offset_of!(RawEvent, x) == 8);
    assert!(offset_of!(RawEvent, y) == 12);

    assert!(FB_MAPPING_SIZE == 8_388_672);
    assert!(INPUT_MAPPING_SIZE == 1040);
    assert!(RING_SLOTS.is_power_of_two());
    assert!(RING_CAPACITY as usize == RING_SLOTS - 1);
    assert!(FRAME_BYTES == 2_097_152);
    assert!(FRAME_BYTES <= FB_MAX_PIXEL_BYTES);
};
