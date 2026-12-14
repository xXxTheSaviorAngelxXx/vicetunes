//! The now-playing mapping (`docs/protocol.md` 2.8): what the app is playing, for a runner that
//! shows it somewhere else (the game's radio wheel). Pure memory-layout logic over a raw pointer,
//! like [`crate::region`]: no OS calls, so both sides are testable.
//!
//! One writer (the app), any readers. A sequence counter guards everything: the writer makes it
//! odd, writes, makes it even; a reader copies and checks that the counter did not move. A reader
//! therefore never sees a title of one song with the artist or the cover of another.

use core::sync::atomic::{fence, AtomicU32, Ordering};

/// Mapping name (the `--instance` suffix is appended like the others).
pub const NP_NAME: &str = r"Local\GTA6_VPhone_NowPlaying";
/// `"VNPK"` in memory.
pub const NP_MAGIC: u32 = 0x4b50_4e56;
/// Layout version. A reader that sees another one ignores the mapping.
pub const NP_VERSION: u32 = 1;

pub const NP_OFF_MAGIC: usize = 0;
pub const NP_OFF_VERSION: usize = 4;
pub const NP_OFF_SEQ: usize = 8;
pub const NP_OFF_PID: usize = 12;
pub const NP_OFF_FLAGS: usize = 16;
pub const NP_OFF_TRACK_GEN: usize = 20;
pub const NP_OFF_COVER_GEN: usize = 24;
pub const NP_OFF_TITLE_LEN: usize = 28;
pub const NP_OFF_ARTIST_LEN: usize = 32;
pub const NP_OFF_COVER_W: usize = 36;
pub const NP_OFF_COVER_H: usize = 40;
pub const NP_OFF_TITLE: usize = 64;
pub const NP_OFF_ARTIST: usize = 320;
pub const NP_OFF_COVER: usize = 1024;

/// Longest title or artist in bytes (UTF-8, no NUL).
pub const NP_TEXT_MAX: usize = 255;
/// The cover is always this big: RGBA8, row-major, straight alpha, no padding.
pub const NP_COVER_SIDE: usize = 256;
pub const NP_COVER_BYTES: usize = NP_COVER_SIDE * NP_COVER_SIDE * 4;
/// Exact size of the mapping.
pub const NP_MAPPING_SIZE: usize = NP_OFF_COVER + NP_COVER_BYTES;

/// `flags` bit 0: the app is playing audibly on this machine (same as `app_flags` bit 3).
pub const NP_PLAYING: u32 = 1 << 0;
/// `flags` bit 1: a track is shown: `title` and `artist` are valid. Clear for an advertisement,
/// no track, or a logged-out app.
pub const NP_TRACK: u32 = 1 << 1;
/// `flags` bit 2: the cover image is valid for this track.
pub const NP_COVER: u32 = 1 << 2;
pub const NP_KNOWN: u32 = NP_PLAYING | NP_TRACK | NP_COVER;

const _: () = {
    assert!(NP_OFF_TITLE + NP_TEXT_MAX < NP_OFF_ARTIST);
    assert!(NP_OFF_ARTIST + NP_TEXT_MAX < NP_OFF_COVER);
    assert!(NP_OFF_COVER_H + 4 <= NP_OFF_TITLE);
    assert!(NP_MAPPING_SIZE == 1024 + 262_144);
};

/// What a reader got: a consistent copy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NpSnapshot {
    pub writer_pid: u32,
    pub playing: bool,
    pub track: bool,
    pub track_gen: u32,
    pub cover_gen: u32,
    pub title: String,
    pub artist: String,
    /// `NP_COVER_BYTES` of RGBA, or empty when the reader did not ask for it or there is none.
    pub cover: Vec<u8>,
    pub has_cover: bool,
}

/// Why a read gave nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NpReadError {
    /// Not a now-playing mapping of this version (magic, version).
    NotOurs,
    /// The writer kept writing for every attempt.
    Busy,
    /// A length or size field is out of range: the writer is broken, or this is not our data.
    Invalid,
}

/// A view of the mapping. `ptr` must point at `NP_MAPPING_SIZE` bytes, 4-aligned, valid for the
/// lifetime of the value (the endpoints keep the mapping alive).
#[derive(Clone, Copy)]
pub struct NpRegion {
    ptr: *mut u8,
}

// SAFETY: all access goes through atomics and plain byte copies guarded by the seqlock.
unsafe impl Send for NpRegion {}
unsafe impl Sync for NpRegion {}

impl NpRegion {
    /// # Safety
    /// `ptr` points at `NP_MAPPING_SIZE` bytes, aligned to 4, valid while this value is used.
    pub unsafe fn from_raw(ptr: *mut u8) -> NpRegion {
        NpRegion { ptr }
    }

    fn a32(&self, off: usize) -> &AtomicU32 {
        // SAFETY: in bounds and 4-aligned by the contract of `from_raw`.
        unsafe { &*(self.ptr.add(off) as *const AtomicU32) }
    }

    /// Writer: set up a fresh mapping (zero header, magic last).
    pub fn init_fresh(&self, pid: u32) {
        for off in (4..NP_OFF_TITLE).step_by(4) {
            self.a32(off).store(0, Ordering::Relaxed);
        }
        self.a32(NP_OFF_VERSION)
            .store(NP_VERSION, Ordering::Relaxed);
        self.a32(NP_OFF_PID).store(pid, Ordering::Relaxed);
        self.a32(NP_OFF_COVER_W)
            .store(NP_COVER_SIDE as u32, Ordering::Relaxed);
        self.a32(NP_OFF_COVER_H)
            .store(NP_COVER_SIDE as u32, Ordering::Relaxed);
        self.a32(NP_OFF_MAGIC).store(NP_MAGIC, Ordering::Release);
    }

    /// Writer: take over an existing mapping of ours (a restarted app): same as fresh, but the
    /// sequence continues (made even) and the generations keep counting so a reader sees a change.
    pub fn attach(&self, pid: u32) {
        let seq = self.a32(NP_OFF_SEQ).load(Ordering::Relaxed);
        let (t, c) = (
            self.a32(NP_OFF_TRACK_GEN).load(Ordering::Relaxed),
            self.a32(NP_OFF_COVER_GEN).load(Ordering::Relaxed),
        );
        self.init_fresh(pid);
        self.a32(NP_OFF_SEQ)
            .store((seq | 1).wrapping_add(1), Ordering::Relaxed);
        self.a32(NP_OFF_TRACK_GEN)
            .store(t.wrapping_add(1), Ordering::Relaxed);
        self.a32(NP_OFF_COVER_GEN)
            .store(c.wrapping_add(1), Ordering::Relaxed);
    }

    /// The generations as written now (writer side bookkeeping).
    pub fn generations(&self) -> (u32, u32) {
        (
            self.a32(NP_OFF_TRACK_GEN).load(Ordering::Relaxed),
            self.a32(NP_OFF_COVER_GEN).load(Ordering::Relaxed),
        )
    }

    /// Writer: publish one state. `title` and `artist` are cut to [`NP_TEXT_MAX`] bytes at a
    /// character boundary and stripped of control characters. `cover` is `NP_COVER_BYTES` of RGBA
    /// or `None`. `new_track` and `new_cover` say that the generation moves (the caller knows what
    /// changed; a cover that is only copied again keeps its generation).
    #[allow(clippy::too_many_arguments)]
    pub fn publish(
        &self,
        playing: bool,
        track: Option<(&str, &str)>,
        cover: Option<&[u8]>,
        new_track: bool,
        new_cover: bool,
        write_cover_bytes: bool,
    ) {
        let seq = self.a32(NP_OFF_SEQ).load(Ordering::Relaxed);
        self.a32(NP_OFF_SEQ).store(seq | 1, Ordering::Release);
        fence(Ordering::SeqCst);
        let (title, artist) = match track {
            Some((t, a)) => (clean(t), clean(a)),
            None => (String::new(), String::new()),
        };
        let cover = cover.filter(|c| c.len() == NP_COVER_BYTES && track.is_some());
        let mut flags = 0;
        if playing {
            flags |= NP_PLAYING;
        }
        if track.is_some() {
            flags |= NP_TRACK;
        }
        if cover.is_some() {
            flags |= NP_COVER;
        }
        // SAFETY: in bounds by the layout asserts; the writer is the only one that writes.
        unsafe {
            std::ptr::copy_nonoverlapping(title.as_ptr(), self.ptr.add(NP_OFF_TITLE), title.len());
            *self.ptr.add(NP_OFF_TITLE + title.len()) = 0;
            std::ptr::copy_nonoverlapping(
                artist.as_ptr(),
                self.ptr.add(NP_OFF_ARTIST),
                artist.len(),
            );
            *self.ptr.add(NP_OFF_ARTIST + artist.len()) = 0;
            if let (Some(c), true) = (cover, write_cover_bytes) {
                std::ptr::copy_nonoverlapping(c.as_ptr(), self.ptr.add(NP_OFF_COVER), c.len());
            }
        }
        self.a32(NP_OFF_TITLE_LEN)
            .store(title.len() as u32, Ordering::Relaxed);
        self.a32(NP_OFF_ARTIST_LEN)
            .store(artist.len() as u32, Ordering::Relaxed);
        self.a32(NP_OFF_FLAGS).store(flags, Ordering::Relaxed);
        if new_track {
            let g = self.a32(NP_OFF_TRACK_GEN);
            g.store(
                g.load(Ordering::Relaxed).wrapping_add(1).max(1),
                Ordering::Relaxed,
            );
        }
        if new_cover {
            let g = self.a32(NP_OFF_COVER_GEN);
            g.store(
                g.load(Ordering::Relaxed).wrapping_add(1).max(1),
                Ordering::Relaxed,
            );
        }
        fence(Ordering::SeqCst);
        self.a32(NP_OFF_SEQ)
            .store((seq | 1).wrapping_add(1), Ordering::Release);
    }

    /// Reader: a consistent copy. `want_cover` also copies the image (256 KiB) when the track
    /// has one. At most `attempts` tries while the writer is writing.
    pub fn read(&self, want_cover: bool, attempts: u32) -> Result<NpSnapshot, NpReadError> {
        if self.a32(NP_OFF_MAGIC).load(Ordering::Acquire) != NP_MAGIC
            || self.a32(NP_OFF_VERSION).load(Ordering::Relaxed) != NP_VERSION
        {
            return Err(NpReadError::NotOurs);
        }
        for _ in 0..attempts.max(1) {
            let s1 = self.a32(NP_OFF_SEQ).load(Ordering::Acquire);
            if s1 & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let flags = self.a32(NP_OFF_FLAGS).load(Ordering::Relaxed);
            let (tl, al) = (
                self.a32(NP_OFF_TITLE_LEN).load(Ordering::Relaxed) as usize,
                self.a32(NP_OFF_ARTIST_LEN).load(Ordering::Relaxed) as usize,
            );
            let (w, h) = (
                self.a32(NP_OFF_COVER_W).load(Ordering::Relaxed),
                self.a32(NP_OFF_COVER_H).load(Ordering::Relaxed),
            );
            let mut title = vec![0u8; tl.min(NP_TEXT_MAX)];
            let mut artist = vec![0u8; al.min(NP_TEXT_MAX)];
            // SAFETY: lengths are bounded above; the source is inside the mapping.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    self.ptr.add(NP_OFF_TITLE),
                    title.as_mut_ptr(),
                    title.len(),
                );
                std::ptr::copy_nonoverlapping(
                    self.ptr.add(NP_OFF_ARTIST),
                    artist.as_mut_ptr(),
                    artist.len(),
                );
            }
            let has_cover =
                flags & NP_COVER != 0 && w as usize == NP_COVER_SIDE && h as usize == NP_COVER_SIDE;
            let mut cover = Vec::new();
            if want_cover && has_cover {
                cover = vec![0u8; NP_COVER_BYTES];
                // SAFETY: inside the mapping.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        self.ptr.add(NP_OFF_COVER),
                        cover.as_mut_ptr(),
                        NP_COVER_BYTES,
                    );
                }
            }
            let snap = NpSnapshot {
                writer_pid: self.a32(NP_OFF_PID).load(Ordering::Relaxed),
                playing: flags & NP_PLAYING != 0,
                track: flags & NP_TRACK != 0,
                track_gen: self.a32(NP_OFF_TRACK_GEN).load(Ordering::Relaxed),
                cover_gen: self.a32(NP_OFF_COVER_GEN).load(Ordering::Relaxed),
                title: String::new(),
                artist: String::new(),
                cover,
                has_cover,
            };
            fence(Ordering::SeqCst);
            if self.a32(NP_OFF_SEQ).load(Ordering::Acquire) != s1 {
                continue;
            }
            // From here the copy is consistent; judge it.
            if tl > NP_TEXT_MAX || al > NP_TEXT_MAX {
                return Err(NpReadError::Invalid);
            }
            return Ok(NpSnapshot {
                title: lossy(&title),
                artist: lossy(&artist),
                ..snap
            });
        }
        Err(NpReadError::Busy)
    }
}

/// UTF-8 text from untrusted bytes: invalid sequences become U+FFFD, NULs and control characters
/// become spaces.
fn lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// A title or artist as written: control characters become spaces, then cut to
/// [`NP_TEXT_MAX`] bytes at a character boundary.
pub fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(NP_TEXT_MAX));
    for c in s.chars() {
        let c = if c.is_control() { ' ' } else { c };
        if out.len() + c.len_utf8() > NP_TEXT_MAX {
            break;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    struct Mem {
        _buf: Vec<u32>,
        ptr: *mut u8,
    }
    unsafe impl Send for Mem {}
    unsafe impl Sync for Mem {}
    impl Mem {
        fn new() -> Mem {
            let mut buf = vec![0u32; NP_MAPPING_SIZE / 4];
            let ptr = buf.as_mut_ptr() as *mut u8;
            Mem { _buf: buf, ptr }
        }
        fn region(&self) -> NpRegion {
            unsafe { NpRegion::from_raw(self.ptr) }
        }
    }

    fn cover(fill: u8) -> Vec<u8> {
        vec![fill; NP_COVER_BYTES]
    }

    #[test]
    fn a_published_song_reads_back() {
        let m = Mem::new();
        let r = m.region();
        r.init_fresh(77);
        let c = cover(9);
        r.publish(
            true,
            Some(("Test Song", "Test Artist")),
            Some(&c),
            true,
            true,
            true,
        );
        let s = r.read(true, 3).unwrap();
        assert_eq!(s.writer_pid, 77);
        assert!(s.playing && s.track && s.has_cover);
        assert_eq!(
            (s.title.as_str(), s.artist.as_str()),
            ("Test Song", "Test Artist")
        );
        assert_eq!(s.cover, c);
        assert_eq!((s.track_gen, s.cover_gen), (1, 1));
        // without the image bytes
        let s = r.read(false, 3).unwrap();
        assert!(s.has_cover && s.cover.is_empty());
    }

    #[test]
    fn generations_move_only_when_told() {
        let m = Mem::new();
        let r = m.region();
        r.init_fresh(1);
        r.publish(true, Some(("A", "B")), None, true, false, false);
        assert_eq!(r.generations(), (1, 0));
        r.publish(false, Some(("A", "B")), None, false, false, false);
        assert_eq!(r.generations(), (1, 0), "playing flipped, same song");
        let c = cover(1);
        r.publish(false, Some(("A", "B")), Some(&c), false, true, true);
        assert_eq!(r.generations(), (1, 1));
        assert!(!r.read(false, 1).unwrap().playing);
    }

    #[test]
    fn no_track_clears_everything() {
        let m = Mem::new();
        let r = m.region();
        r.init_fresh(1);
        let c = cover(5);
        r.publish(true, Some(("A", "B")), Some(&c), true, true, true);
        r.publish(false, None, Some(&c), true, true, false);
        let s = r.read(true, 1).unwrap();
        assert!(!s.track && !s.has_cover && s.title.is_empty() && s.artist.is_empty());
        assert!(
            s.cover.is_empty(),
            "a cover without a track is never published"
        );
    }

    #[test]
    fn long_and_odd_text_is_cut_cleanly() {
        let m = Mem::new();
        let r = m.region();
        r.init_fresh(1);
        // 100 two-byte letters then more: cut at a character boundary
        let long = "\u{15f}".repeat(300);
        r.publish(true, Some((&long, "a\nb\u{0}c")), None, true, false, false);
        let s = r.read(false, 1).unwrap();
        assert!(s.title.len() <= NP_TEXT_MAX && s.title.chars().all(|c| c == '\u{15f}'));
        assert_eq!(s.title.chars().count(), 127);
        assert_eq!(s.artist, "a b c", "control characters become spaces");
        assert_eq!(clean(&"x".repeat(1000)).len(), NP_TEXT_MAX);
    }

    #[test]
    fn a_wrong_or_half_written_mapping_is_not_read() {
        let m = Mem::new();
        let r = m.region();
        assert_eq!(r.read(false, 3), Err(NpReadError::NotOurs), "zero memory");
        r.init_fresh(1);
        r.publish(true, Some(("A", "B")), None, true, false, false);
        // a writer stuck in the middle of a write: the sequence stays odd
        let seq = r.a32(NP_OFF_SEQ).load(Ordering::Relaxed);
        r.a32(NP_OFF_SEQ).store(seq | 1, Ordering::Relaxed);
        assert_eq!(r.read(false, 5), Err(NpReadError::Busy));
        r.a32(NP_OFF_SEQ).store((seq | 1) + 1, Ordering::Relaxed);
        assert!(r.read(false, 5).is_ok());
        // another version
        r.a32(NP_OFF_VERSION).store(2, Ordering::Relaxed);
        assert_eq!(r.read(false, 1), Err(NpReadError::NotOurs));
    }

    #[test]
    fn oversized_lengths_from_a_broken_writer_are_not_trusted() {
        let m = Mem::new();
        let r = m.region();
        r.init_fresh(1);
        r.publish(true, Some(("Hello", "World")), None, true, false, false);
        r.a32(NP_OFF_TITLE_LEN).store(u32::MAX, Ordering::Relaxed);
        r.a32(NP_OFF_ARTIST_LEN).store(100_000, Ordering::Relaxed);
        assert_eq!(r.read(false, 1), Err(NpReadError::Invalid));
        // invalid UTF-8 and NULs are repaired, not trusted
        r.a32(NP_OFF_TITLE_LEN).store(4, Ordering::Relaxed);
        r.a32(NP_OFF_ARTIST_LEN).store(0, Ordering::Relaxed);
        unsafe {
            std::ptr::copy_nonoverlapping(
                [0xffu8, b'a', 0, b'b'].as_ptr(),
                m.ptr.add(NP_OFF_TITLE),
                4,
            )
        };
        let s = r.read(false, 1).unwrap();
        assert_eq!(s.title, "\u{fffd}a b");
        // a cover with a wrong size is not a cover
        r.a32(NP_OFF_FLAGS)
            .store(NP_TRACK | NP_COVER, Ordering::Relaxed);
        r.a32(NP_OFF_COVER_W).store(4096, Ordering::Relaxed);
        assert!(!r.read(true, 1).unwrap().has_cover);
    }

    #[test]
    fn a_restarted_writer_moves_the_generations() {
        let m = Mem::new();
        let r = m.region();
        r.init_fresh(1);
        let c = cover(2);
        r.publish(true, Some(("A", "B")), Some(&c), true, true, true);
        let before = r.read(false, 1).unwrap();
        r.attach(2);
        let after = r.read(false, 1).unwrap();
        assert_eq!(after.writer_pid, 2);
        assert_ne!(after.track_gen, before.track_gen);
        assert_ne!(after.cover_gen, before.cover_gen);
    }

    /// A writer that changes songs as fast as it can while a reader copies: every copy is whole.
    #[test]
    fn a_reader_never_sees_a_torn_song_or_cover() {
        let m = Arc::new(Mem::new());
        let r = m.region();
        r.init_fresh(1);
        let stop = Arc::new(AtomicBool::new(false));
        let w = {
            let (m, stop) = (m.clone(), stop.clone());
            std::thread::spawn(move || {
                let r = m.region();
                let mut n = 0u32;
                while !stop.load(Ordering::Relaxed) {
                    n += 1;
                    let fill = (n % 250) as u8 + 1;
                    let c = cover(fill);
                    let name = format!("song {fill}");
                    r.publish(
                        n.is_multiple_of(2),
                        Some((&name, &format!("artist {fill}"))),
                        Some(&c),
                        true,
                        true,
                        true,
                    );
                }
            })
        };
        let mut seen = 0;
        let t0 = std::time::Instant::now();
        while t0.elapsed() < std::time::Duration::from_millis(400) {
            if let Ok(s) = m.region().read(true, 4) {
                if s.track_gen == 0 {
                    continue;
                }
                let fill: u8 = s.title.trim_start_matches("song ").parse().unwrap();
                assert_eq!(s.artist, format!("artist {fill}"));
                assert!(s.cover.iter().all(|&b| b == fill), "cover of another song");
                seen += 1;
            }
        }
        stop.store(true, Ordering::Relaxed);
        w.join().unwrap();
        assert!(seen > 10, "the reader got {seen} consistent copies");
    }
}
