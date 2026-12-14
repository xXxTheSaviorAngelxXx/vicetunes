//! Feeds the now-playing mapping (`docs/protocol.md` 2.8): the title, the artist and the album
//! cover the app already shows on its Now Playing screen, for a runner that shows them elsewhere.
//!
//! Nothing new is fetched: the cover comes from the cover cache the UI already uses (the same
//! address the page's media session gave), and is only scaled to 256 x 256 here. An
//! advertisement, no track and a logged-out app all publish "no track", so the runner shows only
//! its own name and icon.

use super::covers::CoverImage;
use super::model::Cover;
use std::time::{Duration, Instant};
use vphone_proto::nowplaying::{NP_COVER_BYTES, NP_COVER_SIDE};

/// What the backend says is playing: only a real track (not an advertisement, not nothing).
#[derive(Clone, Debug, PartialEq)]
pub struct RadioNow {
    pub title: String,
    pub artist: String,
    pub cover: Option<Cover>,
}

/// Where the state goes (the real mapping, or a recorder in the tests).
pub trait Sink {
    fn update(&mut self, playing: bool, track: Option<(&str, &str)>, cover: Option<(u64, &[u8])>);
}

impl Sink for vphone_proto::NowPlayingWriter {
    fn update(&mut self, playing: bool, track: Option<(&str, &str)>, cover: Option<(u64, &[u8])>) {
        vphone_proto::NowPlayingWriter::update(self, playing, track, cover);
    }
}

/// The cover of the current track, scaled, with an identity for change detection.
struct Scaled {
    url: Cover,
    id: u64,
    px: Vec<u8>,
}

pub struct Feed<S: Sink> {
    sink: S,
    scaled: Option<Scaled>,
    asked: Option<Instant>,
}

/// How often a missing cover is asked for again (the cache answers at once when it has it).
const ASK_EVERY: Duration = Duration::from_millis(300);

impl<S: Sink> Feed<S> {
    pub fn new(sink: S) -> Feed<S> {
        Feed {
            sink,
            scaled: None,
            asked: None,
        }
    }

    /// Call every 100 ms or so. `fetch` gives the cover when it is in memory (and starts its
    /// download when it is not); it is not called for a cover that is already scaled.
    pub fn tick(
        &mut self,
        now: Instant,
        playing: bool,
        track: Option<&RadioNow>,
        fetch: &dyn Fn(&str) -> Option<CoverImage>,
    ) {
        let Some(t) = track else {
            self.scaled = None;
            self.asked = None;
            self.sink.update(false, None, None);
            return;
        };
        match &t.cover {
            None => self.scaled = None,
            Some(url) => {
                if self.scaled.as_ref().is_none_or(|s| s.url != *url) {
                    self.scaled = None;
                    if self
                        .asked
                        .is_none_or(|a| now.duration_since(a) >= ASK_EVERY)
                    {
                        self.asked = Some(now);
                        if let Some(img) = fetch(url) {
                            if let Some(px) = scale(&img) {
                                self.scaled = Some(Scaled {
                                    url: url.clone(),
                                    id: hash(&px),
                                    px,
                                });
                            }
                        }
                    }
                }
            }
        }
        let cover = self.scaled.as_ref().map(|s| (s.id, s.px.as_slice()));
        self.sink
            .update(playing, Some((&t.title, &t.artist)), cover);
    }
}

fn hash(px: &[u8]) -> u64 {
    // FNV-1a over every 16th byte: enough to tell covers apart, cheap.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in px.iter().step_by(16) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h | 1
}

/// The middle square of a cover as 256 x 256 RGBA, opaque. `None` for a picture that is not a
/// usable cover (empty, absurdly thin).
pub fn scale(img: &CoverImage) -> Option<Vec<u8>> {
    let (w, h) = (img.width(), img.height());
    let px = img.buf.as_bytes();
    scale_rgba(px, w, h)
}

pub fn scale_rgba(px: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    if w == 0 || h == 0 || px.len() != w as usize * h as usize * 4 || w.max(h) > 4 * w.min(h) {
        return None;
    }
    let side = w.min(h);
    let (x, y) = ((w - side) / 2, (h - side) / 2);
    let full = image::RgbaImage::from_raw(w, h, px.to_vec())?;
    let square = image::imageops::crop_imm(&full, x, y, side, side).to_image();
    let out = if side == NP_COVER_SIDE as u32 {
        square
    } else {
        image::imageops::resize(
            &square,
            NP_COVER_SIDE as u32,
            NP_COVER_SIDE as u32,
            image::imageops::FilterType::Triangle,
        )
    };
    let mut v = out.into_raw();
    if v.len() != NP_COVER_BYTES {
        return None;
    }
    for a in v.iter_mut().skip(3).step_by(4) {
        *a = 255; // album covers stay opaque
    }
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::{Rgba8Pixel, SharedPixelBuffer};
    use std::cell::{Cell, RefCell};
    use std::sync::Arc;

    type Call = (bool, Option<(String, String)>, Option<u64>);

    #[derive(Default)]
    struct Rec {
        calls: Vec<Call>,
    }
    impl Sink for &RefCell<Rec> {
        fn update(
            &mut self,
            playing: bool,
            track: Option<(&str, &str)>,
            cover: Option<(u64, &[u8])>,
        ) {
            self.borrow_mut().calls.push((
                playing,
                track.map(|(a, b)| (a.to_string(), b.to_string())),
                cover.map(|(id, px)| {
                    assert_eq!(px.len(), NP_COVER_BYTES);
                    id
                }),
            ));
        }
    }

    fn img(w: u32, h: u32, fill: u8) -> CoverImage {
        let mut b = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
        for p in b.make_mut_slice() {
            *p = Rgba8Pixel {
                r: fill,
                g: fill,
                b: fill,
                a: 7,
            };
        }
        CoverImage { buf: b }
    }

    fn now(title: &str, cover: Option<&str>) -> RadioNow {
        RadioNow {
            title: title.into(),
            artist: "Artist".into(),
            cover: cover.map(Arc::from),
        }
    }

    #[test]
    fn a_cover_is_scaled_to_the_middle_square_and_made_opaque() {
        for (w, h) in [(340, 340), (256, 256), (600, 300), (300, 400), (64, 64)] {
            let v = scale(&img(w, h, 90)).expect("scaled");
            assert_eq!(v.len(), NP_COVER_BYTES);
            let (px4, rest) = v.as_chunks::<4>();
            assert!(
                rest.is_empty() && px4.iter().all(|p| *p == [90, 90, 90, 255]),
                "{w}x{h}"
            );
        }
        assert!(scale(&img(1000, 100, 0)).is_none(), "a strip is no cover");
        assert!(scale_rgba(&[0; 8], 4, 4).is_none(), "wrong buffer size");
        assert!(scale_rgba(&[], 0, 0).is_none());
    }

    #[test]
    fn the_song_goes_out_at_once_and_the_cover_when_it_arrives() {
        let rec = RefCell::new(Rec::default());
        let mut f = Feed::new(&rec);
        let calls = Cell::new(0);
        let have = Cell::new(false);
        let fetch = |_: &str| {
            calls.set(calls.get() + 1);
            have.get().then(|| img(340, 340, 50))
        };
        let t0 = Instant::now();
        let n = now("Song", Some("https://x/1"));
        f.tick(t0, true, Some(&n), &fetch);
        assert_eq!(rec.borrow().calls.last().unwrap().2, None, "no cover yet");
        assert_eq!(
            rec.borrow().calls.last().unwrap().1.as_ref().unwrap().0,
            "Song"
        );
        // asked again only every 300 ms
        f.tick(t0 + Duration::from_millis(100), true, Some(&n), &fetch);
        assert_eq!(calls.get(), 1);
        have.set(true);
        f.tick(t0 + Duration::from_millis(400), true, Some(&n), &fetch);
        let id = rec.borrow().calls.last().unwrap().2;
        assert!(id.is_some(), "the cover is out");
        // scaled once, not asked for again
        f.tick(t0 + Duration::from_millis(900), true, Some(&n), &fetch);
        assert_eq!(calls.get(), 2);
        assert_eq!(rec.borrow().calls.last().unwrap().2, id);
    }

    #[test]
    fn a_new_track_drops_the_old_cover_at_once() {
        let rec = RefCell::new(Rec::default());
        let mut f = Feed::new(&rec);
        let fetch = |u: &str| (u == "a").then(|| img(340, 340, 20));
        let t0 = Instant::now();
        f.tick(t0, true, Some(&now("One", Some("a"))), &fetch);
        assert!(rec.borrow().calls.last().unwrap().2.is_some());
        // the next song's cover is not there yet: never the old one under the new title
        f.tick(
            t0 + Duration::from_millis(50),
            true,
            Some(&now("Two", Some("b"))),
            &fetch,
        );
        let last = rec.borrow().calls.last().unwrap().clone();
        assert_eq!(last.1.unwrap().0, "Two");
        assert_eq!(last.2, None);
    }

    #[test]
    fn an_ad_a_missing_track_or_a_logout_publishes_no_track() {
        let rec = RefCell::new(Rec::default());
        let mut f = Feed::new(&rec);
        let fetch = |_: &str| Some(img(340, 340, 1));
        let t0 = Instant::now();
        f.tick(t0, true, Some(&now("Song", Some("a"))), &fetch);
        f.tick(t0 + Duration::from_millis(10), true, None, &fetch);
        let last = rec.borrow().calls.last().unwrap().clone();
        assert_eq!(last, (false, None, None));
        // and a song without any cover address has none
        f.tick(
            t0 + Duration::from_millis(20),
            true,
            Some(&now("Local", None)),
            &fetch,
        );
        assert_eq!(rec.borrow().calls.last().unwrap().2, None);
    }
}
