//! Memory-layout logic over a raw pointer: header fields, the frame seqlock and the input ring.
//!
//! Nothing here calls the OS, so it is unit-tested over ordinary heap memory. The Windows wrappers
//! in [`crate::endpoints`] hand these types a pointer to a mapped view.
//!
//! # Safety model
//! A region is a raw pointer plus the promise that it points to at least
//! [`FB_MAPPING_SIZE`] / [`INPUT_MAPPING_SIZE`] bytes, aligned to 8, valid for the region's life,
//! and (for methods that store) writable. Counters are accessed through atomics. Pixel and event
//! bytes are copied with plain copies ordered by those atomics; as with any cross-process shared
//! memory this is a data race in the Rust abstract machine, and is handled by the seqlock.

use crate::layout::*;
use crate::ring;
use std::ptr;
use std::sync::atomic::{fence, AtomicU32, AtomicU64, Ordering};

/// Most seqlock attempts per [`FrameCursor::poll`] before reporting [`PollResult::Torn`].
pub const MAX_READ_ATTEMPTS: usize = 3;

/// Next frame counter: wraps at 2^32 but never lands on 0, which means "no frame yet".
#[inline]
pub fn next_seq(seq: u32) -> u32 {
    match seq.wrapping_add(1) {
        0 => 1,
        n => n,
    }
}

/// Snapshot of the frame header fields (non-atomic across fields).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeaderSnapshot {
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
    pub frame_qpc: u64,
}

/// View of the frame mapping memory.
pub struct FbRegion {
    base: *mut u8,
}

// SAFETY: all shared state is accessed through atomics or ordered copies; the pointer is just an address.
unsafe impl Send for FbRegion {}
unsafe impl Sync for FbRegion {}

impl FbRegion {
    /// # Safety
    /// `base` must point to at least [`FB_MAPPING_SIZE`] bytes, 8-aligned, valid for as long as the
    /// returned value is used. Methods that store require the memory to be writable.
    pub unsafe fn from_raw(base: *mut u8) -> FbRegion {
        FbRegion { base }
    }

    #[inline]
    fn a32(&self, off: usize) -> &AtomicU32 {
        // SAFETY: offset is a header offset inside the region and 4-aligned (checked at compile time).
        unsafe { &*(self.base.add(off) as *const AtomicU32) }
    }

    #[inline]
    fn a64(&self, off: usize) -> &AtomicU64 {
        // SAFETY: as above, 8-aligned.
        unsafe { &*(self.base.add(off) as *const AtomicU64) }
    }

    #[inline]
    fn pixels(&self) -> *mut u8 {
        // SAFETY: the pixel area follows the 64-byte header inside the region.
        unsafe { self.base.add(FB_HEADER_SIZE) }
    }

    /// `magic` field (acquire).
    pub fn magic(&self) -> u32 {
        self.a32(OFF_MAGIC).load(Ordering::Acquire)
    }
    /// `seq` (acquire).
    pub fn seq(&self) -> u32 {
        self.a32(OFF_SEQ).load(Ordering::Acquire)
    }
    /// `seq_begin` (acquire).
    pub fn seq_begin(&self) -> u32 {
        self.a32(OFF_SEQ_BEGIN).load(Ordering::Acquire)
    }
    /// `app_flags`.
    pub fn app_flags(&self) -> u32 {
        self.a32(OFF_APP_FLAGS).load(Ordering::Acquire)
    }
    /// `writer_pid`.
    pub fn writer_pid(&self) -> u32 {
        self.a32(OFF_WRITER_PID).load(Ordering::Acquire)
    }
    /// `proto_version`.
    pub fn proto_version(&self) -> u32 {
        self.a32(OFF_PROTO_VERSION).load(Ordering::Acquire)
    }

    /// Read all header fields.
    pub fn snapshot(&self) -> HeaderSnapshot {
        HeaderSnapshot {
            magic: self.magic(),
            width: self.a32(OFF_WIDTH).load(Ordering::Relaxed),
            height: self.a32(OFF_HEIGHT).load(Ordering::Relaxed),
            seq: self.seq(),
            seq_begin: self.seq_begin(),
            proto_version: self.proto_version(),
            stride_bytes: self.a32(OFF_STRIDE).load(Ordering::Relaxed),
            pixel_format: self.a32(OFF_PIXEL_FORMAT).load(Ordering::Relaxed),
            app_flags: self.app_flags(),
            writer_pid: self.writer_pid(),
            orientation_deg: self.a32(OFF_ORIENTATION).load(Ordering::Relaxed),
            frame_qpc: self.a64(OFF_FRAME_QPC).load(Ordering::Relaxed),
        }
    }

    // ---- writer side (app role) ----

    /// Fresh creation (2.3 rules 2 and 4): zero bytes 0 to 63, set the v1 fields, then store the
    /// magic last.
    pub fn init_fresh(&self, pid: u32, app_flags: u32) {
        // SAFETY: header is inside the writable region.
        unsafe { ptr::write_bytes(self.base, 0, FB_HEADER_SIZE) };
        self.write_v1_fields(pid, app_flags);
        self.a32(OFF_MAGIC).store(FB_MAGIC, Ordering::Release);
    }

    /// Restart (2.5): the mapping already holds a valid header. Keep `seq` and continue from it.
    /// The first store sets `seq_begin = seq`, **before** any other field changes: a previous
    /// writer that died mid-frame left `seq_begin` ahead of `seq`, which would make every v1 reader
    /// discard every frame as torn. Then the v1 identity fields are rewritten. The pixel area may
    /// still hold a half-written frame, so the caller publishes a complete frame promptly.
    pub fn attach_continue(&self, pid: u32, app_flags: u32) {
        let seq = self.a32(OFF_SEQ).load(Ordering::Acquire);
        self.a32(OFF_SEQ_BEGIN).store(seq, Ordering::Release);
        self.write_v1_fields(pid, app_flags);
    }

    fn write_v1_fields(&self, pid: u32, app_flags: u32) {
        self.a32(OFF_STRIDE).store(0, Ordering::Relaxed);
        self.a32(OFF_PIXEL_FORMAT).store(0, Ordering::Relaxed);
        self.a32(OFF_ORIENTATION).store(0, Ordering::Relaxed);
        self.a32(OFF_APP_FLAGS).store(app_flags, Ordering::Release);
        self.a32(OFF_WRITER_PID).store(pid, Ordering::Release);
        self.a32(OFF_PROTO_VERSION)
            .store(PROTO_VERSION, Ordering::Release);
    }

    /// Replace `app_flags` as a whole.
    pub fn set_app_flags(&self, flags: u32) {
        self.a32(OFF_APP_FLAGS).store(flags, Ordering::Release);
    }
    /// Set bits in `app_flags`.
    pub fn app_flags_set(&self, bits: u32) {
        self.a32(OFF_APP_FLAGS).fetch_or(bits, Ordering::AcqRel);
    }
    /// Clear bits in `app_flags`.
    pub fn app_flags_clear(&self, bits: u32) {
        self.a32(OFF_APP_FLAGS).fetch_and(!bits, Ordering::AcqRel);
    }

    /// Publish one 512 x 1024 BGRA frame (v1 writer, 2.3): bump `seq_begin`, write pixels, store
    /// width, height and `frame_qpc`, then bump `seq` with release ordering. Returns the new `seq`.
    ///
    /// `bgra` must be exactly [`FRAME_BYTES`] long (the caller checks).
    pub fn publish(&self, bgra: &[u8], qpc: u64) -> u32 {
        assert_eq!(bgra.len(), FRAME_BYTES, "frame must be 512x1024 BGRA");
        let seq = self.a32(OFF_SEQ).load(Ordering::Relaxed);
        let n = next_seq(seq);
        self.a32(OFF_SEQ_BEGIN).store(n, Ordering::Release);
        // Order the seq_begin store before the pixel stores on every architecture.
        fence(Ordering::SeqCst);
        // SAFETY: pixel area is FB_MAX_PIXEL_BYTES >= FRAME_BYTES and writable.
        unsafe { ptr::copy_nonoverlapping(bgra.as_ptr(), self.pixels(), FRAME_BYTES) };
        self.a32(OFF_WIDTH).store(FRAME_WIDTH, Ordering::Relaxed);
        self.a32(OFF_HEIGHT).store(FRAME_HEIGHT, Ordering::Relaxed);
        self.a64(OFF_FRAME_QPC).store(qpc, Ordering::Relaxed);
        self.a32(OFF_SEQ).store(n, Ordering::Release);
        n
    }

    /// Test and diagnostic hook: begin a frame but do not finish it (simulates a writer that is
    /// mid-write or died mid-write).
    #[doc(hidden)]
    pub fn begin_frame_only(&self) -> u32 {
        let n = next_seq(self.a32(OFF_SEQ).load(Ordering::Relaxed));
        self.a32(OFF_SEQ_BEGIN).store(n, Ordering::Release);
        fence(Ordering::SeqCst);
        n
    }

    /// Test hook: rewrite the v1 fields as zero, as a v0 writer leaves them. `seq` stays.
    #[doc(hidden)]
    pub fn make_v0_header(&self) {
        for off in [
            OFF_SEQ_BEGIN,
            OFF_PROTO_VERSION,
            OFF_STRIDE,
            OFF_PIXEL_FORMAT,
            OFF_APP_FLAGS,
            OFF_WRITER_PID,
            OFF_ORIENTATION,
        ] {
            self.a32(off).store(0, Ordering::Release);
        }
        self.a64(OFF_FRAME_QPC).store(0, Ordering::Relaxed);
    }

    /// Test hook: increment `seq` (skipping 0) without touching `seq_begin` or pixels.
    #[doc(hidden)]
    pub fn bump_seq_only(&self) {
        let n = next_seq(self.a32(OFF_SEQ).load(Ordering::Relaxed));
        self.a32(OFF_SEQ).store(n, Ordering::Release);
    }

    /// The app's heartbeat (header word 44): store a counter that changes at least every 250 ms
    /// while the app runs. Never 0 (0 means "no heartbeat").
    pub fn set_heartbeat(&self, ms: u32) {
        self.a32(OFF_HEARTBEAT).store(ms.max(1), Ordering::Relaxed);
    }
    /// The heartbeat word.
    pub fn heartbeat(&self) -> u32 {
        self.a32(OFF_HEARTBEAT).load(Ordering::Relaxed)
    }

    /// Test hook: overwrite header words directly.
    #[doc(hidden)]
    pub fn raw_store(&self, off: usize, value: u32) {
        assert!(off.is_multiple_of(4) && off + 4 <= FB_HEADER_SIZE);
        self.a32(off).store(value, Ordering::Release);
    }

    /// Mutable pixel bytes for tests (not for production writers).
    #[doc(hidden)]
    pub fn pixel_ptr(&self) -> *mut u8 {
        self.pixels()
    }
}

/// Metadata of an accepted frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameInfo {
    pub seq: u32,
    pub width: u32,
    pub height: u32,
    pub frame_qpc: u64,
}

/// Outcome of [`FrameCursor::poll`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PollResult {
    /// Magic mismatch, or `seq` is 0: nothing to show yet.
    NoFrame,
    /// Same `seq` as the last accepted frame.
    Unchanged,
    /// Copies kept being overwritten; try again on the next tick.
    Torn,
    /// Zero or oversized dimensions or an impossible stride; frame discarded (as the runner does).
    Invalid,
    /// A new frame was copied into the output buffer.
    New(FrameInfo),
}

/// Reader-side state: last accepted `seq` and the writer pid it belongs to.
#[derive(Clone, Debug, Default)]
pub struct FrameCursor {
    last_seq: u32,
    last_pid: u32,
}

impl FrameCursor {
    pub fn new() -> FrameCursor {
        FrameCursor::default()
    }

    /// `seq` of the last accepted frame (0 = none).
    pub fn last_seq(&self) -> u32 {
        self.last_seq
    }

    /// Forget the last seq so the next poll accepts the current frame.
    pub fn reset(&mut self) {
        self.last_seq = 0;
    }

    /// One read attempt per 2.4: baseline reader for `proto_version == 0`, seqlock reader for v1.
    /// A change of `writer_pid` resets the last seq (2.5). On success `out` holds the pixels
    /// tightly packed (`width * 4` bytes per row, stride removed).
    pub fn poll(&mut self, region: &FbRegion, out: &mut Vec<u8>) -> PollResult {
        if region.magic() != FB_MAGIC {
            return PollResult::NoFrame;
        }
        let version = region.proto_version();
        if version >= 1 {
            let pid = region.writer_pid();
            if pid != self.last_pid {
                self.last_pid = pid;
                self.last_seq = 0;
            }
        }
        for _ in 0..MAX_READ_ATTEMPTS {
            let s1 = region.seq();
            if s1 == 0 {
                return PollResult::NoFrame;
            }
            if s1 == self.last_seq {
                return PollResult::Unchanged;
            }
            let snap = region.snapshot();
            let (w, h) = (snap.width as u64, snap.height as u64);
            if w == 0 || h == 0 {
                return PollResult::Invalid;
            }
            let row = w * 4;
            let pitch = if version >= 1 && snap.stride_bytes != 0 {
                snap.stride_bytes as u64
            } else {
                row
            };
            if pitch < row
                || pitch * h > FB_MAX_PIXEL_BYTES as u64
                || row * h > FB_MAX_PIXEL_BYTES as u64
            {
                return PollResult::Invalid;
            }
            let (row, pitch, h) = (row as usize, pitch as usize, h as usize);
            out.resize(row * h, 0);
            let src = region.pixels() as *const u8;
            // SAFETY: pitch * h <= FB_MAX_PIXEL_BYTES, so every row read stays inside the pixel area.
            unsafe {
                if pitch == row {
                    ptr::copy_nonoverlapping(src, out.as_mut_ptr(), row * h);
                } else {
                    for y in 0..h {
                        ptr::copy_nonoverlapping(
                            src.add(y * pitch),
                            out.as_mut_ptr().add(y * row),
                            row,
                        );
                    }
                }
            }
            if version >= 1 {
                fence(Ordering::Acquire);
                if region.seq_begin() != s1 {
                    continue; // a write started while copying: discard
                }
            }
            self.last_seq = s1;
            return PollResult::New(FrameInfo {
                seq: s1,
                width: snap.width,
                height: snap.height,
                frame_qpc: snap.frame_qpc,
            });
        }
        PollResult::Torn
    }
}

/// Outcome of [`InputRegion::push`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushResult {
    Pushed,
    /// The ring was full; the new event was dropped (3.3).
    Dropped,
    /// The input magic is not set; the writer must do nothing (3.3).
    NoMagic,
}

/// View of the input mapping memory.
pub struct InputRegion {
    base: *mut u8,
}

// SAFETY: see FbRegion.
unsafe impl Send for InputRegion {}
unsafe impl Sync for InputRegion {}

impl InputRegion {
    /// # Safety
    /// `base` must point to at least [`INPUT_MAPPING_SIZE`] bytes, 8-aligned, valid for as long as
    /// the returned value is used and writable for methods that store.
    pub unsafe fn from_raw(base: *mut u8) -> InputRegion {
        InputRegion { base }
    }

    #[inline]
    fn a32(&self, off: usize) -> &AtomicU32 {
        // SAFETY: header offset inside the region, 4-aligned.
        unsafe { &*(self.base.add(off) as *const AtomicU32) }
    }

    #[inline]
    fn slot_ptr(&self, idx: u32) -> *mut RawEvent {
        // SAFETY: slot index is masked below RING_SLOTS; slots follow the header.
        unsafe {
            self.base
                .add(INPUT_HEADER_SIZE + ring::slot(idx) * EVENT_SIZE) as *mut RawEvent
        }
    }

    pub fn magic_ok(&self) -> bool {
        self.a32(OFF_IN_MAGIC).load(Ordering::Acquire) == INPUT_MAGIC
    }
    pub fn write_idx(&self) -> u32 {
        self.a32(OFF_IN_WRITE).load(Ordering::Acquire)
    }
    pub fn read_idx(&self) -> u32 {
        self.a32(OFF_IN_READ).load(Ordering::Acquire)
    }
    pub fn host_flags(&self) -> u32 {
        self.a32(OFF_IN_HOST_FLAGS).load(Ordering::Acquire)
    }
    /// Events waiting to be read.
    pub fn pending(&self) -> u32 {
        ring::pending(self.write_idx(), self.read_idx())
    }

    /// App role, at start-up (3.1): zero the whole mapping and write the magic only if the magic is
    /// not already there. If it is (restart), leave `host_flags` and `write_idx` alone but discard
    /// the stale events queued for the previous process ([`discard_pending`](Self::discard_pending),
    /// section 3.5). Returns true if the mapping was (re)initialised.
    pub fn app_init(&self) -> bool {
        if self.magic_ok() {
            self.discard_pending();
            false
        } else {
            // SAFETY: whole region is writable.
            unsafe { ptr::write_bytes(self.base, 0, INPUT_MAPPING_SIZE) };
            self.a32(OFF_IN_MAGIC).store(INPUT_MAGIC, Ordering::Release);
            true
        }
    }

    /// App role, on every (re)attach (3.5): drop everything the runner queued before now by moving
    /// `read_idx` to `write_idx`. Returns how many events were discarded.
    pub fn discard_pending(&self) -> u32 {
        let w = self.write_idx();
        let r = self.a32(OFF_IN_READ).load(Ordering::Relaxed);
        self.a32(OFF_IN_READ).store(w, Ordering::Release);
        ring::pending(w, r)
    }

    /// Runner role: write `host_flags` (replaces the whole word).
    pub fn set_host_flags(&self, flags: u32) {
        self.a32(OFF_IN_HOST_FLAGS).store(flags, Ordering::Release);
    }

    /// Runner role, single producer (3.3 writer rules).
    pub fn push(&self, ev: RawEvent) -> PushResult {
        if !self.magic_ok() {
            return PushResult::NoMagic;
        }
        let w = self.a32(OFF_IN_WRITE).load(Ordering::Relaxed);
        let r = self.a32(OFF_IN_READ).load(Ordering::Acquire);
        if ring::is_full(w, r) {
            return PushResult::Dropped;
        }
        // SAFETY: slot pointer is inside the region; the slot is not visible to the reader until
        // write_idx is released below.
        unsafe { ptr::write(self.slot_ptr(w), ev) };
        self.a32(OFF_IN_WRITE)
            .store(w.wrapping_add(1), Ordering::Release);
        PushResult::Pushed
    }

    /// App role, single consumer (3.3 reader rules): append all pending events to `out`, then
    /// store `read_idx` with release ordering. A pending count above the capacity cannot come from
    /// a correct writer; it is treated as corruption and the ring is resynchronised (events
    /// discarded). Returns the number of events appended.
    pub fn drain(&self, out: &mut Vec<RawEvent>) -> usize {
        let r = self.a32(OFF_IN_READ).load(Ordering::Relaxed);
        let w = self.a32(OFF_IN_WRITE).load(Ordering::Acquire);
        if ring::is_empty(w, r) {
            return 0;
        }
        if ring::is_corrupt(w, r) {
            log::warn!("input ring indices inconsistent (write {w}, read {r}); resynchronising");
            self.a32(OFF_IN_READ).store(w, Ordering::Release);
            return 0;
        }
        let n = ring::pending(w, r) as usize;
        out.reserve(n);
        let mut i = r;
        while i != w {
            // SAFETY: slots between read_idx and write_idx were fully written before the release
            // store of write_idx that we acquired.
            out.push(unsafe { ptr::read(self.slot_ptr(i)) });
            i = i.wrapping_add(1);
        }
        self.a32(OFF_IN_READ).store(w, Ordering::Release);
        n
    }

    /// Test hook: set the free-running counters.
    #[doc(hidden)]
    pub fn set_indices(&self, write_idx: u32, read_idx: u32) {
        self.a32(OFF_IN_WRITE).store(write_idx, Ordering::Release);
        self.a32(OFF_IN_READ).store(read_idx, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    /// 8-aligned zeroed heap memory standing in for a mapped view.
    struct Mem {
        _buf: Vec<u64>,
        ptr: *mut u8,
    }
    unsafe impl Send for Mem {}
    unsafe impl Sync for Mem {}
    impl Mem {
        fn new(bytes: usize) -> Mem {
            let mut buf = vec![0u64; bytes.div_ceil(8)];
            let ptr = buf.as_mut_ptr() as *mut u8;
            Mem { _buf: buf, ptr }
        }
        fn fb(&self) -> FbRegion {
            unsafe { FbRegion::from_raw(self.ptr) }
        }
        fn input(&self) -> InputRegion {
            unsafe { InputRegion::from_raw(self.ptr) }
        }
    }

    fn frame(fill: u8) -> Vec<u8> {
        vec![fill; FRAME_BYTES]
    }

    #[test]
    fn the_heartbeat_and_the_playing_bit_live_where_protocol_md_says() {
        let m = Mem::new(FB_HEADER_SIZE + FRAME_BYTES);
        let fb = m.fb();
        fb.init_fresh(4242, app_flags::RAW_INPUT | app_flags::ACTIVE);
        assert_eq!(fb.heartbeat(), 0, "no heartbeat until the app stores one");
        fb.set_heartbeat(0);
        assert_eq!(fb.heartbeat(), 1, "never 0 once running");
        fb.set_heartbeat(7000);
        assert_eq!(fb.heartbeat(), 7000);
        let raw = unsafe { std::ptr::read(m.ptr.add(44).cast::<u32>()) };
        assert_eq!(raw, 7000, "header word at byte 44");
        fb.app_flags_set(app_flags::PLAYING);
        assert_eq!(fb.app_flags() & (1 << 3), 1 << 3);
        fb.app_flags_clear(app_flags::PLAYING);
        assert_eq!(fb.app_flags(), app_flags::RAW_INPUT | app_flags::ACTIVE);
        // A frame does not disturb either word.
        fb.set_heartbeat(9);
        fb.app_flags_set(app_flags::PLAYING);
        fb.publish(&frame(1), 5);
        assert_eq!(fb.heartbeat(), 9);
        assert_ne!(fb.app_flags() & app_flags::PLAYING, 0);
    }

    #[test]
    fn the_radio_bits_do_not_overlap_the_older_ones() {
        use crate::layout::host_flags as h;
        let all = [
            h::PHONE_UP,
            h::APP_VISIBLE,
            h::RAW_MODE_ACTIVE,
            h::LANDSCAPE,
            h::GAME_PAUSED,
            h::RADIO_TUNED,
            h::RADIO_LIST_OPEN,
            h::RADIO_INSERTED,
            h::RADIO_PICKED,
        ];
        let mut seen = 0u32;
        for b in all {
            assert_eq!(b.count_ones(), 1);
            assert_eq!(seen & b, 0);
            seen |= b;
        }
        assert_eq!(seen, h::KNOWN);
        assert_eq!(
            h::RADIO_TUNED | h::RADIO_LIST_OPEN | h::RADIO_INSERTED | h::RADIO_PICKED,
            0x1e0
        );
        assert_eq!(app_flags::KNOWN, 0b1111);
    }

    #[test]
    fn next_seq_skips_zero() {
        assert_eq!(next_seq(0), 1);
        assert_eq!(next_seq(41), 42);
        assert_eq!(next_seq(u32::MAX), 1);
    }

    #[test]
    fn fresh_header_has_v1_fields() {
        let m = Mem::new(FB_MAPPING_SIZE);
        let fb = m.fb();
        fb.init_fresh(1234, app_flags::RAW_INPUT | app_flags::ACTIVE);
        let h = fb.snapshot();
        assert_eq!(h.magic, FB_MAGIC);
        assert_eq!(h.proto_version, 1);
        assert_eq!(h.writer_pid, 1234);
        assert_eq!(h.app_flags, 3);
        assert_eq!(
            (h.stride_bytes, h.pixel_format, h.orientation_deg),
            (0, 0, 0)
        );
        assert_eq!((h.seq, h.seq_begin), (0, 0));
    }

    #[test]
    fn publish_and_read() {
        let m = Mem::new(FB_MAPPING_SIZE);
        let fb = m.fb();
        fb.init_fresh(1, 0);
        let mut cur = FrameCursor::new();
        let mut out = Vec::new();
        assert_eq!(cur.poll(&fb, &mut out), PollResult::NoFrame);
        let mut f = frame(0x10);
        f[0] = 1;
        f[FRAME_BYTES - 1] = 2;
        assert_eq!(fb.publish(&f, 777), 1);
        let h = fb.snapshot();
        assert_eq!(
            (h.seq, h.seq_begin, h.width, h.height, h.frame_qpc),
            (1, 1, 512, 1024, 777)
        );
        match cur.poll(&fb, &mut out) {
            PollResult::New(i) => {
                assert_eq!((i.seq, i.width, i.height, i.frame_qpc), (1, 512, 1024, 777))
            }
            r => panic!("{r:?}"),
        }
        assert_eq!(out, f);
        assert_eq!(cur.poll(&fb, &mut out), PollResult::Unchanged);
        fb.publish(&frame(0x20), 0);
        assert!(matches!(cur.poll(&fb, &mut out), PollResult::New(i) if i.seq == 2));
    }

    #[test]
    fn writer_in_progress_is_torn_then_recovers() {
        let m = Mem::new(FB_MAPPING_SIZE);
        let fb = m.fb();
        fb.init_fresh(1, 0);
        fb.publish(&frame(1), 0);
        let mut cur = FrameCursor::new();
        let mut out = Vec::new();
        assert!(matches!(cur.poll(&fb, &mut out), PollResult::New(_)));
        // new write starts but never finishes
        fb.begin_frame_only();
        assert_eq!(cur.poll(&fb, &mut out), PollResult::Unchanged);
        // a fresh reader sees seq=1 with seq_begin=2: every attempt is discarded
        let mut cur2 = FrameCursor::new();
        assert_eq!(cur2.poll(&fb, &mut out), PollResult::Torn);
    }

    #[test]
    fn writer_pid_change_resets_last_seq() {
        let m = Mem::new(FB_MAPPING_SIZE);
        let fb = m.fb();
        fb.init_fresh(100, 0);
        for _ in 0..5 {
            fb.publish(&frame(1), 0);
        }
        let mut cur = FrameCursor::new();
        let mut out = Vec::new();
        assert!(matches!(cur.poll(&fb, &mut out), PollResult::New(i) if i.seq == 5));
        assert_eq!(cur.poll(&fb, &mut out), PollResult::Unchanged);
        // a new writer whose counter is lower than the reader's last seq (e.g. v1 reader, zeroed header)
        fb.raw_store(OFF_SEQ, 2);
        fb.raw_store(OFF_SEQ_BEGIN, 2);
        assert_eq!(
            cur.poll(&fb, &mut out),
            PollResult::New(FrameInfo {
                seq: 2,
                width: 512,
                height: 1024,
                frame_qpc: 0
            })
        );
        // same pid, same seq: unchanged. New pid with the same seq: accepted again.
        assert_eq!(cur.poll(&fb, &mut out), PollResult::Unchanged);
        fb.raw_store(OFF_WRITER_PID, 101);
        assert!(matches!(cur.poll(&fb, &mut out), PollResult::New(i) if i.seq == 2));
    }

    #[test]
    fn attach_continues_seq() {
        let m = Mem::new(FB_MAPPING_SIZE);
        let fb = m.fb();
        fb.init_fresh(10, 3);
        for _ in 0..7 {
            fb.publish(&frame(9), 0);
        }
        fb.begin_frame_only(); // old writer died mid-frame: seq_begin = 8, seq = 7
        fb.attach_continue(11, 1);
        let h = fb.snapshot();
        assert_eq!(
            (
                h.seq,
                h.seq_begin,
                h.writer_pid,
                h.app_flags,
                h.proto_version
            ),
            (7, 7, 11, 1, 1)
        );
        assert_eq!(fb.publish(&frame(9), 0), 8);
    }

    #[test]
    fn v0_reader_baseline_and_stride() {
        let m = Mem::new(FB_MAPPING_SIZE);
        let fb = m.fb();
        // hand-made v0 header: 4x2 frame, no seq_begin, proto_version 0
        fb.raw_store(OFF_WIDTH, 4);
        fb.raw_store(OFF_HEIGHT, 2);
        unsafe {
            std::ptr::copy_nonoverlapping(
                (0u8..48).collect::<Vec<_>>().as_ptr(),
                fb.pixel_ptr(),
                48,
            )
        };
        fb.raw_store(OFF_SEQ, 9);
        fb.raw_store(OFF_MAGIC, FB_MAGIC);
        let mut cur = FrameCursor::new();
        let mut out = Vec::new();
        assert!(
            matches!(cur.poll(&fb, &mut out), PollResult::New(i) if i.seq == 9 && i.width == 4)
        );
        assert_eq!(out, (0u8..32).collect::<Vec<_>>());
        // v1 with a stride of 24 bytes per 16-byte row: padding removed
        fb.raw_store(OFF_PROTO_VERSION, 1);
        fb.raw_store(OFF_STRIDE, 24);
        fb.raw_store(OFF_SEQ_BEGIN, 10);
        fb.raw_store(OFF_SEQ, 10);
        assert!(matches!(cur.poll(&fb, &mut out), PollResult::New(_)));
        assert_eq!(&out[..16], &(0u8..16).collect::<Vec<_>>()[..]);
        assert_eq!(&out[16..], &(24u8..40).collect::<Vec<_>>()[..]);
    }

    #[test]
    fn invalid_dimensions_rejected() {
        let m = Mem::new(FB_MAPPING_SIZE);
        let fb = m.fb();
        fb.raw_store(OFF_WIDTH, 2048);
        fb.raw_store(OFF_HEIGHT, 2048);
        fb.raw_store(OFF_SEQ, 1);
        fb.raw_store(OFF_MAGIC, FB_MAGIC);
        let mut cur = FrameCursor::new();
        let mut out = Vec::new();
        assert_eq!(cur.poll(&fb, &mut out), PollResult::Invalid);
        fb.raw_store(OFF_WIDTH, 0);
        assert_eq!(cur.poll(&fb, &mut out), PollResult::Invalid);
        fb.raw_store(OFF_WIDTH, 1024);
        fb.raw_store(OFF_HEIGHT, 2048); // exactly 8 MiB: allowed
        assert!(matches!(cur.poll(&fb, &mut out), PollResult::New(_)));
    }

    #[test]
    fn seqlock_never_accepts_torn_frames() {
        let m = Arc::new(Mem::new(FB_MAPPING_SIZE));
        m.fb().init_fresh(1, 0);
        let stop = Arc::new(AtomicBool::new(false));
        let writer = {
            let (m, stop) = (m.clone(), stop.clone());
            std::thread::spawn(move || {
                let fb = m.fb();
                let mut n = 0u8;
                let mut buf = frame(0);
                while !stop.load(Ordering::Relaxed) {
                    n = n.wrapping_add(1);
                    buf.fill(n);
                    fb.publish(&buf, 0);
                    let t = std::time::Instant::now();
                    while t.elapsed() < std::time::Duration::from_micros(300) {
                        std::hint::spin_loop();
                    }
                }
            })
        };
        let fb = m.fb();
        let mut cur = FrameCursor::new();
        let mut out = Vec::new();
        let (mut accepted, mut torn) = (0, 0);
        let t0 = std::time::Instant::now();
        while t0.elapsed() < std::time::Duration::from_millis(600) {
            match cur.poll(&fb, &mut out) {
                PollResult::New(_) => {
                    accepted += 1;
                    let first = out[0];
                    assert!(out.iter().all(|&b| b == first), "torn frame accepted");
                }
                PollResult::Torn => torn += 1,
                _ => {}
            }
        }
        stop.store(true, Ordering::Relaxed);
        writer.join().unwrap();
        assert!(accepted > 0);
        eprintln!("seqlock stress: accepted {accepted}, torn-discarded {torn}");
    }

    // ---- v1 rule tests (protocol.md 2.3, 2.5, 3.5) ----

    #[test]
    fn rule_a_seq_wraps_past_zero_and_readers_follow() {
        // 2.3: `seq` skips 0 on wrap because 0 means "no frame yet".
        let m = Mem::new(FB_MAPPING_SIZE);
        let fb = m.fb();
        fb.init_fresh(1, 0);
        fb.raw_store(OFF_SEQ, u32::MAX - 1);
        fb.raw_store(OFF_SEQ_BEGIN, u32::MAX - 1);
        let mut cur = FrameCursor::new();
        let mut out = Vec::new();
        let mut seen = Vec::new();
        for i in 0..4u8 {
            let s = fb.publish(&frame(i + 1), 0);
            seen.push(s);
            assert_ne!(fb.seq(), 0, "seq is never 0 after a publish");
            assert_eq!(
                fb.seq_begin(),
                fb.seq(),
                "seq_begin follows seq through the wrap"
            );
            match cur.poll(&fb, &mut out) {
                PollResult::New(info) => assert_eq!(info.seq, s),
                r => panic!("frame {i} not accepted: {r:?}"),
            }
            assert_eq!(out[0], i + 1);
        }
        assert_eq!(seen, [u32::MAX, 1, 2, 3]);
    }

    #[test]
    fn rule_a_frame_after_wrap_is_not_mistaken_for_no_frame() {
        let m = Mem::new(FB_MAPPING_SIZE);
        let fb = m.fb();
        fb.init_fresh(1, 0);
        fb.publish(&frame(1), 0); // sets width and height
        fb.raw_store(OFF_SEQ, u32::MAX);
        fb.raw_store(OFF_SEQ_BEGIN, u32::MAX);
        let mut cur = FrameCursor::new();
        let mut out = Vec::new();
        assert!(matches!(cur.poll(&fb, &mut out), PollResult::New(i) if i.seq == u32::MAX));
        assert_eq!(fb.publish(&frame(7), 0), 1);
        assert!(matches!(cur.poll(&fb, &mut out), PollResult::New(i) if i.seq == 1));
        assert_eq!(cur.poll(&fb, &mut out), PollResult::Unchanged);
    }

    #[test]
    fn rule_d_attach_discards_stale_ring_events() {
        // 3.5: on (re)attach the app drops whatever the runner queued before: read_idx = write_idx.
        let m = Mem::new(INPUT_MAPPING_SIZE);
        let r = m.input();
        assert!(r.app_init());
        for i in 0..10u32 {
            r.push(RawEvent {
                kind: 3,
                id: i,
                x: 0.0,
                y: 0.0,
            });
        }
        assert_eq!(r.pending(), 10);
        assert!(!r.app_init(), "restart: no re-zeroing");
        assert_eq!(r.pending(), 0);
        assert_eq!(r.read_idx(), r.write_idx());
        let mut out = Vec::new();
        assert_eq!(r.drain(&mut out), 0);
        // events pushed after the attach are delivered
        r.push(RawEvent {
            kind: 2,
            id: 99,
            x: 0.0,
            y: 0.0,
        });
        assert_eq!(r.drain(&mut out), 1);
        assert_eq!(out[0].id, 99);
    }

    #[test]
    fn rule_d_discard_pending_counts_and_survives_wrap_and_full_ring() {
        let m = Mem::new(INPUT_MAPPING_SIZE);
        let r = m.input();
        r.app_init();
        r.set_indices(u32::MAX - 3, u32::MAX - 3);
        for i in 0..70u32 {
            r.push(RawEvent {
                kind: 2,
                id: i,
                x: 0.0,
                y: 0.0,
            });
        }
        assert_eq!(r.pending(), 63, "full ring");
        assert_eq!(r.discard_pending(), 63);
        assert_eq!(r.pending(), 0);
        assert_eq!(r.discard_pending(), 0);
        // the ring accepts events again
        assert_eq!(
            r.push(RawEvent {
                kind: 3,
                id: 1,
                x: 0.0,
                y: 0.0
            }),
            PushResult::Pushed
        );
    }

    #[test]
    fn rule_f_attach_after_mid_frame_crash_sets_seq_begin_to_seq() {
        // 2.5: the dead writer left seq_begin = seq + 1; every v1 reader would call every frame torn.
        let m = Mem::new(FB_MAPPING_SIZE);
        let fb = m.fb();
        fb.init_fresh(10, app_flags::ACTIVE);
        fb.publish(&frame(1), 0);
        fb.publish(&frame(2), 0);
        fb.begin_frame_only(); // seq = 2, seq_begin = 3
        let mut stuck = FrameCursor::new();
        let mut out = Vec::new();
        assert_eq!(
            stuck.poll(&fb, &mut out),
            PollResult::Torn,
            "before the attach"
        );

        fb.attach_continue(11, app_flags::ACTIVE | app_flags::RAW_INPUT);
        let h = fb.snapshot();
        assert_eq!(
            (h.seq, h.seq_begin),
            (2, 2),
            "seq_begin = seq right after attach"
        );
        assert_eq!((h.writer_pid, h.proto_version), (11, 1));

        // a reader that starts now no longer sees "torn" forever; the old frame 2 reads as valid
        let mut fresh = FrameCursor::new();
        assert!(matches!(fresh.poll(&fb, &mut out), PollResult::New(i) if i.seq == 2));
        // and the new writer continues the counter
        assert_eq!(fb.publish(&frame(3), 0), 3);
        assert_eq!((fb.seq(), fb.seq_begin()), (3, 3));
    }

    #[test]
    fn rule_f_attach_when_seq_is_zero_and_after_wrap() {
        let m = Mem::new(FB_MAPPING_SIZE);
        let fb = m.fb();
        fb.init_fresh(1, 0);
        fb.attach_continue(2, 0);
        assert_eq!((fb.seq(), fb.seq_begin()), (0, 0));
        assert_eq!(fb.publish(&frame(1), 0), 1);
        // dead writer at the wrap: seq = MAX, seq_begin = 1 (next_seq skipped zero)
        fb.raw_store(OFF_SEQ, u32::MAX);
        fb.begin_frame_only();
        assert_eq!(fb.seq_begin(), 1);
        fb.attach_continue(3, 0);
        assert_eq!((fb.seq(), fb.seq_begin()), (u32::MAX, u32::MAX));
        assert_eq!(fb.publish(&frame(2), 0), 1);
    }

    #[test]
    fn input_init_and_restart() {
        let m = Mem::new(INPUT_MAPPING_SIZE);
        let r = m.input();
        assert_eq!(r.push(RawEvent::default()), PushResult::NoMagic);
        assert!(r.app_init());
        assert_eq!(
            r.push(RawEvent {
                kind: 2,
                id: 4,
                x: 0.0,
                y: 0.0
            }),
            PushResult::Pushed
        );
        r.set_host_flags(3);
        // restart: magic present, so no zeroing; stale events discarded; host_flags kept
        assert!(!r.app_init());
        assert_eq!(r.pending(), 0);
        assert_eq!(r.host_flags(), 3);
        assert_eq!(r.write_idx(), 1);
    }

    #[test]
    fn ring_full_drops_newest() {
        let m = Mem::new(INPUT_MAPPING_SIZE);
        let r = m.input();
        r.app_init();
        let mut pushed = 0;
        let mut dropped = 0;
        for i in 0..70u32 {
            match r.push(RawEvent {
                kind: 2,
                id: i,
                x: 0.0,
                y: 0.0,
            }) {
                PushResult::Pushed => pushed += 1,
                PushResult::Dropped => dropped += 1,
                PushResult::NoMagic => unreachable!(),
            }
        }
        assert_eq!((pushed, dropped), (63, 7));
        let mut out = Vec::new();
        assert_eq!(r.drain(&mut out), 63);
        assert_eq!(out.first().map(|e| e.id), Some(0));
        assert_eq!(out.last().map(|e| e.id), Some(62)); // tail of the burst was lost
        assert_eq!(r.drain(&mut out), 0);
        assert_eq!(
            r.push(RawEvent {
                kind: 3,
                id: 99,
                x: 0.0,
                y: 0.0
            }),
            PushResult::Pushed
        );
    }

    #[test]
    fn ring_counters_wrap_past_u32_max() {
        let m = Mem::new(INPUT_MAPPING_SIZE);
        let r = m.input();
        r.app_init();
        let start = u32::MAX - 5;
        r.set_indices(start, start);
        let mut out = Vec::new();
        for i in 0..20u32 {
            assert_eq!(
                r.push(RawEvent {
                    kind: 3,
                    id: i,
                    x: 0.0,
                    y: 0.0
                }),
                PushResult::Pushed
            );
        }
        assert_eq!(r.drain(&mut out), 20);
        assert_eq!(
            out.iter().map(|e| e.id).collect::<Vec<_>>(),
            (0..20).collect::<Vec<_>>()
        );
        assert_eq!(r.write_idx(), start.wrapping_add(20));
        assert_eq!(r.read_idx(), r.write_idx());
    }

    #[test]
    fn corrupt_indices_resync() {
        let m = Mem::new(INPUT_MAPPING_SIZE);
        let r = m.input();
        r.app_init();
        r.set_indices(500, 10);
        let mut out = Vec::new();
        assert_eq!(r.drain(&mut out), 0);
        assert_eq!(r.read_idx(), 500);
    }
}
