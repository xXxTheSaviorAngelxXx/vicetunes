//! Safe wrappers over the two mappings, one pair per role.
//!
//! * App role: [`PhoneApp`] (creates input then frame mapping), [`FrameWriter`], [`InputReader`].
//! * Runner role: [`FrameReader`], [`InputWriter`]. Used by the phone viewer and by tests.

use crate::error::{Error, Result};
use crate::event::InputEvent;
use crate::layout::*;
use crate::nowplaying::{NpReadError, NpRegion, NpSnapshot, NP_COVER_BYTES, NP_MAPPING_SIZE};
use crate::owner::{self, OwnerVerdict, StaleWatch};
use crate::region::{FbRegion, FrameCursor, HeaderSnapshot, InputRegion, PollResult, PushResult};
use crate::win::{self, Access, Mapping};

/// Object names. Injectable so tests and a second viewer instance never touch the real ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Names {
    pub fb: String,
    pub input: String,
    pub owner: String,
    /// The now-playing mapping (protocol.md 2.8).
    pub now_playing: String,
}

impl Default for Names {
    fn default() -> Names {
        Names {
            fb: FB_NAME.to_string(),
            input: INPUT_NAME.to_string(),
            owner: OWNER_NAME.to_string(),
            now_playing: crate::nowplaying::NP_NAME.to_string(),
        }
    }
}

impl Names {
    /// The protocol names with `_<suffix>` appended to each; an empty suffix gives the defaults.
    pub fn with_suffix(suffix: &str) -> Names {
        if suffix.is_empty() {
            return Names::default();
        }
        Names {
            fb: format!("{FB_NAME}_{suffix}"),
            input: format!("{INPUT_NAME}_{suffix}"),
            owner: format!("{OWNER_NAME}_{suffix}"),
            now_playing: format!("{}_{suffix}", crate::nowplaying::NP_NAME),
        }
    }
}

/// What a restarted app found in an existing frame mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreviousWriter {
    pub proto_version: u32,
    pub writer_pid: u32,
    pub seq: u32,
}

/// Frame side of the app role.
pub struct FrameWriter {
    _map: Mapping,
    region: FbRegion,
    attached_existing: bool,
    previous: Option<PreviousWriter>,
    pid: u32,
}

impl FrameWriter {
    fn create(name: &str, initial_app_flags: u32) -> Result<FrameWriter> {
        let (map, existed) = Mapping::create(name, FB_MAPPING_SIZE)?;
        // SAFETY: the view is FB_MAPPING_SIZE bytes, page aligned, writable, and lives in `map`,
        // which this struct keeps for as long as the region.
        let region = unsafe { FbRegion::from_raw(map.as_ptr()) };
        let pid = win::current_pid();
        let mut previous = None;
        let mut attached = false;
        if existed && region.magic() == FB_MAGIC {
            previous = Some(PreviousWriter {
                proto_version: region.proto_version(),
                writer_pid: region.writer_pid(),
                seq: region.seq(),
            });
            region.attach_continue(pid, initial_app_flags);
            attached = true;
        } else {
            region.init_fresh(pid, initial_app_flags);
        }
        Ok(FrameWriter {
            _map: map,
            region,
            attached_existing: attached,
            previous,
            pid,
        })
    }

    /// True if the mapping already existed and was reused with its `seq` continued (2.5).
    pub fn attached_existing(&self) -> bool {
        self.attached_existing
    }
    /// Header found when attaching to an existing mapping.
    pub fn previous_writer(&self) -> Option<PreviousWriter> {
        self.previous
    }
    /// This process's id as written to `writer_pid`.
    pub fn pid(&self) -> u32 {
        self.pid
    }
    /// Current `seq`.
    pub fn seq(&self) -> u32 {
        self.region.seq()
    }
    /// The `seq` the next [`publish`](Self::publish) will produce.
    pub fn next_seq(&self) -> u32 {
        crate::region::next_seq(self.region.seq())
    }
    /// Header snapshot for diagnostics.
    pub fn header(&self) -> HeaderSnapshot {
        self.region.snapshot()
    }
    /// Current `app_flags`.
    pub fn app_flags(&self) -> u32 {
        self.region.app_flags()
    }
    /// Replace `app_flags`.
    pub fn set_app_flags(&self, flags: u32) {
        self.region.set_app_flags(flags);
    }
    /// Set bits in `app_flags`.
    pub fn set_app_flag_bits(&self, bits: u32) {
        self.region.app_flags_set(bits);
    }
    /// Clear bits in `app_flags`.
    pub fn clear_app_flag_bits(&self, bits: u32) {
        self.region.app_flags_clear(bits);
    }
    /// Store the heartbeat word (protocol.md 2.7): call at least every 250 ms.
    pub fn set_heartbeat(&self, ms: u32) {
        self.region.set_heartbeat(ms);
    }
    /// Graceful shutdown (2.5): clear "active phone app" so the runner can show its own screen.
    pub fn deactivate(&self) {
        self.region.app_flags_clear(app_flags::ACTIVE);
    }

    /// Test hook: pretend another process wrote the header.
    #[doc(hidden)]
    pub fn debug_set_writer_pid(&self, pid: u32) {
        self.region.raw_store(crate::layout::OFF_WRITER_PID, pid);
    }
    /// Test hook: begin a frame and stop, as a writer that crashed mid-frame.
    #[doc(hidden)]
    pub fn debug_begin_frame_only(&self) -> u32 {
        self.region.begin_frame_only()
    }
    /// Test hook: make the header look like one written by a v0 app (no `proto_version`, no pid,
    /// no `seq_begin`), keeping `seq`.
    #[doc(hidden)]
    pub fn debug_become_v0(&self) {
        self.region.make_v0_header();
    }
    /// Test hook: advance `seq` without touching pixels (a v0 writer that is alive).
    #[doc(hidden)]
    pub fn debug_bump_seq(&self) {
        self.region.bump_seq_only();
    }

    /// Publish one frame: exactly [`FRAME_BYTES`] of BGRA, row 0 first. Returns the new `seq`.
    pub fn publish(&mut self, bgra: &[u8]) -> Result<u32> {
        if bgra.len() != FRAME_BYTES {
            return Err(Error::BadFrameSize {
                expected: FRAME_BYTES,
                got: bgra.len(),
            });
        }
        Ok(self.region.publish(bgra, win::qpc_now()))
    }
}

impl Drop for FrameWriter {
    fn drop(&mut self) {
        self.deactivate();
    }
}

/// Input side of the app role.
pub struct InputReader {
    _map: Mapping,
    region: InputRegion,
    raw: Vec<RawEvent>,
    fresh: bool,
}

impl InputReader {
    fn create(name: &str) -> Result<InputReader> {
        let (map, _existed) = Mapping::create(name, INPUT_MAPPING_SIZE)?;
        // SAFETY: the view is INPUT_MAPPING_SIZE bytes, page aligned and writable; kept alive by `_map`.
        let region = unsafe { InputRegion::from_raw(map.as_ptr()) };
        let fresh = region.app_init();
        Ok(InputReader {
            _map: map,
            region,
            raw: Vec::with_capacity(RING_SLOTS),
            fresh,
        })
    }

    /// True if the mapping was newly initialised (false: reused after an app restart).
    pub fn was_fresh(&self) -> bool {
        self.fresh
    }
    /// `host_flags` written by the runner (0 if there is no runner or it is v0).
    pub fn host_flags(&self) -> u32 {
        self.region.host_flags()
    }
    /// Events waiting in the ring.
    pub fn pending(&self) -> u32 {
        self.region.pending()
    }
    /// Drop every event queued so far (3.5): `read_idx = write_idx`. Returns how many were dropped.
    pub fn discard_pending(&mut self) -> u32 {
        self.region.discard_pending()
    }
    /// Drain the ring as raw events (3.3 reader rules).
    pub fn drain_raw(&mut self, out: &mut Vec<RawEvent>) -> usize {
        self.region.drain(out)
    }
    /// Drain the ring as typed events, appended to `out`. Returns how many were added.
    pub fn drain(&mut self, out: &mut Vec<InputEvent>) -> usize {
        self.raw.clear();
        let mut scratch = std::mem::take(&mut self.raw);
        let n = self.region.drain(&mut scratch);
        out.extend(scratch.iter().map(|r| InputEvent::from_raw(*r)));
        self.raw = scratch;
        n
    }
}

/// Both app-side endpoints, created in the order the protocol requires.
pub struct PhoneApp {
    pub frames: FrameWriter,
    pub input: InputReader,
}

impl PhoneApp {
    /// Create the input mapping first, then the frame mapping (1: otherwise a runner can end up
    /// with frames and no input path for the rest of the session). Writes `proto_version`, pid,
    /// `app_flags = initial_app_flags`, stride 0 and pixel format 0 before the first frame.
    /// If the frame mapping already exists, attaches and continues `seq`.
    pub fn create(names: &Names, initial_app_flags: u32) -> Result<PhoneApp> {
        let input = InputReader::create(&names.input)?;
        let frames = FrameWriter::create(&names.fb, initial_app_flags)?;
        Ok(PhoneApp { frames, input })
    }
}

/// Frame side of the runner role: read-only view, seqlock read.
pub struct FrameReader {
    _map: Mapping,
    region: FbRegion,
    cursor: FrameCursor,
}

impl FrameReader {
    /// Open the existing frame mapping read-only. [`Error::NotFound`] if the app is not running.
    pub fn open(names: &Names) -> Result<FrameReader> {
        let map = Mapping::open(&names.fb, Access::Read, FB_MAPPING_SIZE)?;
        // SAFETY: view is FB_MAPPING_SIZE bytes, page aligned; only loads are performed through a
        // reader-role region. Kept alive by `_map`.
        let region = unsafe { FbRegion::from_raw(map.as_ptr()) };
        Ok(FrameReader {
            _map: map,
            region,
            cursor: FrameCursor::new(),
        })
    }
    /// Read the newest frame if it is new. See [`PollResult`]. `out` receives tightly packed BGRA.
    pub fn poll(&mut self, out: &mut Vec<u8>) -> PollResult {
        self.cursor.poll(&self.region, out)
    }
    /// Header snapshot.
    pub fn header(&self) -> HeaderSnapshot {
        self.region.snapshot()
    }
    /// Forget the last seq so the next poll returns the current frame again.
    pub fn reset(&mut self) {
        self.cursor.reset();
    }
    /// True if the writer process still exists (always true for a v0 writer, which has no pid).
    pub fn writer_alive(&self) -> bool {
        let h = self.region.snapshot();
        h.proto_version == 0 || win::process_alive(h.writer_pid)
    }
}

/// Input side of the runner role: read/write view, ring producer, owner of `host_flags`.
pub struct InputWriter {
    _map: Mapping,
    region: InputRegion,
}

impl InputWriter {
    /// Open the existing input mapping read/write.
    pub fn open(names: &Names) -> Result<InputWriter> {
        let map = Mapping::open(&names.input, Access::ReadWrite, INPUT_MAPPING_SIZE)?;
        // SAFETY: view is INPUT_MAPPING_SIZE bytes, page aligned, writable; kept alive by `_map`.
        let region = unsafe { InputRegion::from_raw(map.as_ptr()) };
        Ok(InputWriter { _map: map, region })
    }
    /// Push one event; dropped silently (reported as [`PushResult::Dropped`]) when the ring is full.
    pub fn push(&self, ev: InputEvent) -> PushResult {
        self.region.push(ev.to_raw())
    }
    /// Push a raw event.
    pub fn push_raw(&self, ev: RawEvent) -> PushResult {
        self.region.push(ev)
    }
    /// Replace `host_flags`.
    pub fn set_host_flags(&self, flags: u32) {
        self.region.set_host_flags(flags);
    }
    /// Current `host_flags`.
    pub fn host_flags(&self) -> u32 {
        self.region.host_flags()
    }
    /// Events not yet consumed by the app.
    pub fn pending(&self) -> u32 {
        self.region.pending()
    }
    /// True if the app has initialised the ring.
    pub fn magic_ok(&self) -> bool {
        self.region.magic_ok()
    }
}

/// Judge the frame mapping an app finds at start-up (protocol.md 7.2). [`OwnerVerdict::Free`] if it
/// does not exist or has no header. For a v0 header this watches `seq` for up to
/// [`owner::V0_STALE_AFTER_MS`] (returning early as soon as it moves), so it can block for 2 s.
pub fn inspect_existing_owner(names: &Names, own_pid: u32) -> Result<OwnerVerdict> {
    inspect_existing_owner_with(names, own_pid, std::time::Duration::from_millis(50))
}

/// As [`inspect_existing_owner`] with an explicit polling interval for the v0 watch.
pub fn inspect_existing_owner_with(
    names: &Names,
    own_pid: u32,
    poll: std::time::Duration,
) -> Result<OwnerVerdict> {
    let reader = match FrameReader::open(names) {
        Ok(r) => r,
        Err(e) if e.is_not_found() => return Ok(OwnerVerdict::Free),
        Err(e) => return Err(e),
    };
    let h = reader.header();
    let alive = win::process_alive(h.writer_pid);
    let first = owner::judge(&h, own_pid, alive, None);
    if first != OwnerVerdict::NeedsV0Observation {
        return Ok(first);
    }
    let t0 = std::time::Instant::now();
    let mut watch = StaleWatch::new();
    let first_seq = reader.header().seq;
    loop {
        let seq = reader.header().seq;
        if seq != first_seq {
            return Ok(owner::judge(&h, own_pid, alive, Some(false)));
        }
        if watch.observe(t0.elapsed().as_millis() as u64, seq) {
            return Ok(owner::judge(&h, own_pid, alive, Some(true)));
        }
        std::thread::sleep(poll);
    }
}

/// App side of the now-playing mapping (protocol.md 2.8). Separate from [`PhoneApp`]: the phone
/// works without it, and a failure to create it never stops the app.
pub struct NowPlayingWriter {
    _map: Mapping,
    region: NpRegion,
    last_track: Option<(String, String)>,
    last_cover: Option<u64>,
    last_playing: bool,
    published: bool,
}

impl NowPlayingWriter {
    /// Create the mapping (or reuse one an earlier run of the app left) and write the header.
    pub fn create(name: &str) -> Result<NowPlayingWriter> {
        let (map, existed) = Mapping::create(name, NP_MAPPING_SIZE)?;
        // SAFETY: the view is NP_MAPPING_SIZE bytes, page aligned and writable, and lives in
        // `map`, which this struct keeps as long as the region.
        let region = unsafe { NpRegion::from_raw(map.as_ptr()) };
        let pid = win::current_pid();
        if existed && region.read(false, 1).is_ok() {
            region.attach(pid);
        } else {
            region.init_fresh(pid);
        }
        Ok(NowPlayingWriter {
            _map: map,
            region,
            last_track: None,
            last_cover: None,
            last_playing: false,
            published: false,
        })
    }

    /// Publish the current state; does nothing when it is what was published last. `track` is
    /// `None` for an advertisement, no track or a logged-out app. `cover` is `(identity, RGBA)`:
    /// the bytes are copied only when the identity changed.
    pub fn update(
        &mut self,
        playing: bool,
        track: Option<(&str, &str)>,
        cover: Option<(u64, &[u8])>,
    ) {
        let key = track.map(|(t, a)| (crate::nowplaying::clean(t), crate::nowplaying::clean(a)));
        let cover = cover.filter(|(_, px)| px.len() == NP_COVER_BYTES && track.is_some());
        let cover_id = cover.map(|(id, _)| id);
        let new_track = key != self.last_track;
        let new_cover = cover_id != self.last_cover;
        if self.published && !new_track && !new_cover && playing == self.last_playing {
            return;
        }
        self.region.publish(
            playing,
            track,
            cover.map(|(_, px)| px),
            new_track,
            new_cover,
            new_cover,
        );
        self.last_track = key;
        self.last_cover = cover_id;
        self.last_playing = playing;
        self.published = true;
    }

    /// Empty state (the app is going away): no track, not playing.
    pub fn clear(&mut self) {
        self.update(false, None, None);
    }
}

/// Reader side (a runner; the viewer and the tests use it).
pub struct NowPlayingReader {
    _map: Mapping,
    region: NpRegion,
}

impl NowPlayingReader {
    pub fn open(name: &str) -> Result<NowPlayingReader> {
        let map = Mapping::open(name, Access::Read, NP_MAPPING_SIZE)?;
        // SAFETY: as above; the view is read-only and this type never writes.
        let region = unsafe { NpRegion::from_raw(map.as_ptr()) };
        Ok(NowPlayingReader { _map: map, region })
    }

    pub fn read(&self, want_cover: bool) -> core::result::Result<NpSnapshot, NpReadError> {
        self.region.read(want_cover, 4)
    }
}
