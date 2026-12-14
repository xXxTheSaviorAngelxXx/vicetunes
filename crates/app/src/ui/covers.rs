//! Real album art: fetched over HTTPS, decoded, resized, kept in a small LRU cache.
//!
//! The UI thread only ever calls [`CoverCache::get`], which answers from memory at once and, on a
//! miss, starts one background download. Everything that can go wrong with a download (a huge or
//! endless body, a decompression bomb, a broken image, a dead network) ends in a short-lived
//! "failed" entry and the placeholder gradient; nothing is retried in a tight loop.
//!
//! Memory (plan budget: 80 MB for the whole app):
//! * [`SMALL_CAP`] images of [`SMALL_PX`] x [`SMALL_PX`] RGBA = 100 KB each, 20 MB at most, for the
//!   list rows, queue, mini-player and up-next strip;
//! * [`LARGE_CAP`] images of [`LARGE_PX`] x [`LARGE_PX`] RGBA = 462 KB each, for Now Playing.
//!
//! Limits: [`MAX_DOWNLOAD`] bytes per image, [`MAX_DIMENSION`] pixels per side and
//! [`MAX_DECODE_ALLOC`] bytes of decoder memory, [`MAX_CONCURRENT`] downloads at a time and at most
//! [`MAX_PENDING`] requests outstanding (further ones are simply asked again on the next redraw).

use image::{imageops::FilterType, DynamicImage, ImageReader, Limits, RgbaImage};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

pub const SMALL_PX: u32 = 160;
pub const LARGE_PX: u32 = 340;
pub const SMALL_CAP: usize = 200;
pub const LARGE_CAP: usize = 2;
pub const MAX_DOWNLOAD: usize = 4 * 1024 * 1024;
pub const MAX_DIMENSION: u32 = 2048;
pub const MAX_DECODE_ALLOC: u64 = 32 * 1024 * 1024;
pub const MAX_CONCURRENT: usize = 3;
pub const MAX_PENDING: usize = 48;
/// A failed URL is not tried again for this long.
pub const RETRY_AFTER: Duration = Duration::from_secs(120);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(15);
/// Corner radius of the Now Playing cover (the design's 20 px at 340 px).
const LARGE_RADIUS: f32 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CoverSize {
    /// 160 px square, for rows (Slint rounds the corners).
    Small,
    /// 340 px square with rounded corners, for Now Playing.
    Large,
}

impl CoverSize {
    pub fn px(self) -> u32 {
        match self {
            CoverSize::Small => SMALL_PX,
            CoverSize::Large => LARGE_PX,
        }
    }
}

/// A decoded cover, ready to hand to Slint without copying (the buffer is shared).
#[derive(Clone, Debug)]
pub struct CoverImage {
    pub buf: SharedPixelBuffer<Rgba8Pixel>,
}

impl PartialEq for CoverImage {
    /// Same pixels in memory = same image; cheap, and exactly what "did the view change" needs.
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.buf.as_bytes().as_ptr(), other.buf.as_bytes().as_ptr())
    }
}

impl CoverImage {
    fn from_rgba(img: RgbaImage) -> CoverImage {
        let (w, h) = img.dimensions();
        let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(img.as_raw(), w, h);
        CoverImage { buf }
    }
    pub fn width(&self) -> u32 {
        self.buf.width()
    }
    pub fn height(&self) -> u32 {
        self.buf.height()
    }
    pub fn bytes(&self) -> usize {
        self.buf.as_bytes().len()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CoverError {
    #[error("not an https image address")]
    BadUrl,
    #[error("download failed: {0}")]
    Http(String),
    #[error("the server answered HTTP {0}")]
    Status(u16),
    #[error("the image is larger than {MAX_DOWNLOAD} bytes")]
    TooBig,
    #[error("cannot decode the image: {0}")]
    Decode(String),
}

/// Which addresses may be fetched. The default is "https only, to a named host".
#[derive(Clone, Debug, Default)]
pub struct Policy {
    /// Allow plain `http` and IP-literal hosts (tests talk to 127.0.0.1).
    pub allow_insecure: bool,
}

impl Policy {
    fn check(&self, raw: &str) -> Result<url::Url, CoverError> {
        let u = url::Url::parse(raw).map_err(|_| CoverError::BadUrl)?;
        if self.allow_insecure {
            return match u.scheme() {
                "http" | "https" => Ok(u),
                _ => Err(CoverError::BadUrl),
            };
        }
        let named_host =
            matches!(u.host(), Some(url::Host::Domain(d)) if d.contains('.') && d != "localhost");
        if u.scheme() == "https" && named_host && u.username().is_empty() && u.password().is_none()
        {
            Ok(u)
        } else {
            Err(CoverError::BadUrl)
        }
    }
}

type Key = (Arc<str>, CoverSize);

enum Slot {
    Pending,
    Ready { img: CoverImage, used: u64 },
    Failed { until: Instant },
}

#[derive(Default)]
struct Inner {
    map: HashMap<Key, Slot>,
    clock: u64,
    pending: usize,
}

/// What the cache holds right now (for tests and the memory report).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub small: usize,
    pub large: usize,
    pub bytes: usize,
    pub pending: usize,
    pub failed: usize,
}

pub struct CoverCache {
    inner: Mutex<Inner>,
    http: reqwest::Client,
    sem: Semaphore,
    handle: tokio::runtime::Handle,
    policy: Policy,
    caps: (usize, usize),
    /// Bumped whenever an image arrives or a download fails: the UI redraws and asks again.
    revision: AtomicU64,
}

impl CoverCache {
    pub fn new(handle: tokio::runtime::Handle, policy: Policy) -> Arc<CoverCache> {
        CoverCache::with_caps(handle, policy, SMALL_CAP, LARGE_CAP)
    }

    pub fn with_caps(
        handle: tokio::runtime::Handle,
        policy: Policy,
        small_cap: usize,
        large_cap: usize,
    ) -> Arc<CoverCache> {
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TOTAL_TIMEOUT)
            .redirect(reqwest::redirect::Policy::limited(3))
            .user_agent(concat!("ViceTunes/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("reqwest client");
        Arc::new(CoverCache {
            inner: Mutex::new(Inner::default()),
            http,
            sem: Semaphore::new(MAX_CONCURRENT),
            handle,
            policy,
            caps: (small_cap, large_cap),
            revision: AtomicU64::new(0),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    pub fn stats(&self) -> CacheStats {
        let g = self.lock();
        let mut s = CacheStats {
            pending: g.pending,
            ..CacheStats::default()
        };
        for ((_, size), slot) in &g.map {
            match slot {
                Slot::Ready { img, .. } => {
                    s.bytes += img.bytes();
                    match size {
                        CoverSize::Small => s.small += 1,
                        CoverSize::Large => s.large += 1,
                    }
                }
                Slot::Failed { .. } => s.failed += 1,
                Slot::Pending => {}
            }
        }
        s
    }

    /// The cover if it is in memory; otherwise `None` now and a download in the background.
    /// Never blocks, never does network I/O on the calling thread.
    pub fn get(self: &Arc<Self>, url: &str, size: CoverSize) -> Option<CoverImage> {
        let key: Key = (Arc::from(url), size);
        let mut g = self.lock();
        g.clock += 1;
        let now_tick = g.clock;
        match g.map.get_mut(&key) {
            Some(Slot::Ready { img, used }) => {
                *used = now_tick;
                return Some(img.clone());
            }
            Some(Slot::Pending) => return None,
            Some(Slot::Failed { until }) if *until > Instant::now() => return None,
            _ => {}
        }
        if g.pending >= MAX_PENDING {
            return None; // asked again when something finishes (the UI redraws then)
        }
        g.pending += 1;
        g.map.insert(key.clone(), Slot::Pending);
        drop(g);
        let this = self.clone();
        self.handle.spawn(async move {
            let res = this.fetch(&key.0, key.1).await;
            this.finish(key, res);
        });
        None
    }

    fn finish(&self, key: Key, res: Result<(CoverImage, Option<CoverImage>), CoverError>) {
        let mut g = self.lock();
        g.pending = g.pending.saturating_sub(1);
        match res {
            Ok((img, small)) => {
                g.clock += 1;
                let used = g.clock;
                g.map.insert(key.clone(), Slot::Ready { img, used });
                // A large cover was decoded anyway: its small version comes for free (the mini-player
                // and the "up next" strip show the same track).
                if let Some(small) = small {
                    let k = (key.0.clone(), CoverSize::Small);
                    if !matches!(g.map.get(&k), Some(Slot::Ready { .. })) {
                        g.map.insert(k, Slot::Ready { img: small, used });
                        evict(&mut g, CoverSize::Small, self.caps.0);
                    }
                }
                let cap = match key.1 {
                    CoverSize::Small => self.caps.0,
                    CoverSize::Large => self.caps.1,
                };
                evict(&mut g, key.1, cap);
            }
            Err(e) => {
                log::debug!("cover not loaded ({e})");
                g.map.insert(
                    key,
                    Slot::Failed {
                        until: Instant::now() + RETRY_AFTER,
                    },
                );
                // Failed entries are tiny, but a long session must not grow the map without bound.
                if g.map.len() > 4 * (self.caps.0 + self.caps.1) {
                    let now = Instant::now();
                    g.map
                        .retain(|_, s| !matches!(s, Slot::Failed { until } if *until <= now));
                }
            }
        }
        drop(g);
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    async fn fetch(
        &self,
        url: &str,
        size: CoverSize,
    ) -> Result<(CoverImage, Option<CoverImage>), CoverError> {
        let url = self.policy.check(url)?;
        let _permit = self
            .sem
            .acquire()
            .await
            .map_err(|_| CoverError::Http("shutting down".into()))?;
        let bytes = self.download(url).await?;
        // Decoding and resizing take a few milliseconds of CPU: not on an async worker.
        tokio::task::spawn_blocking(move || decode_with_small(&bytes, size))
            .await
            .map_err(|e| CoverError::Decode(e.to_string()))?
    }

    async fn download(&self, url: url::Url) -> Result<Vec<u8>, CoverError> {
        let mut resp = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| CoverError::Http(e.without_url().to_string()))?;
        if !resp.status().is_success() {
            return Err(CoverError::Status(resp.status().as_u16()));
        }
        if resp
            .content_length()
            .is_some_and(|n| n > MAX_DOWNLOAD as u64)
        {
            return Err(CoverError::TooBig);
        }
        let mut body: Vec<u8> = Vec::with_capacity(resp.content_length().unwrap_or(0) as usize);
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| CoverError::Http(e.without_url().to_string()))?
        {
            if body.len() + chunk.len() > MAX_DOWNLOAD {
                return Err(CoverError::TooBig);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }
}

/// Drop the least recently used ready images of `size` beyond its cap.
fn evict(g: &mut Inner, size: CoverSize, cap: usize) {
    loop {
        let mut count = 0usize;
        let mut oldest: Option<(u64, Key)> = None;
        for (k, s) in &g.map {
            if let (Slot::Ready { used, .. }, true) = (s, k.1 == size) {
                count += 1;
                if oldest.as_ref().is_none_or(|(u, _)| used < u) {
                    oldest = Some((*used, k.clone()));
                }
            }
        }
        match oldest {
            Some((_, k)) if count > cap => {
                g.map.remove(&k);
            }
            _ => return,
        }
    }
}

/// Decode (with limits), crop to a centred square, resize, and for the large size round the corners.
pub fn decode(bytes: &[u8], size: CoverSize) -> Result<CoverImage, CoverError> {
    decode_with_small(bytes, size).map(|(img, _)| img)
}

/// Like [`decode`]; for the large size the small version is returned too.
fn decode_with_small(
    bytes: &[u8],
    size: CoverSize,
) -> Result<(CoverImage, Option<CoverImage>), CoverError> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| CoverError::Decode(e.to_string()))?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let img: DynamicImage = reader
        .decode()
        .map_err(|e| CoverError::Decode(e.to_string()))?;
    let small = (size == CoverSize::Large)
        .then(|| CoverImage::from_rgba(square_resize(img.clone(), SMALL_PX)));
    let mut rgba = square_resize(img, size.px());
    if size == CoverSize::Large {
        round_corners(&mut rgba, LARGE_RADIUS);
    }
    Ok((CoverImage::from_rgba(rgba), small))
}

fn square_resize(img: DynamicImage, px: u32) -> RgbaImage {
    let (w, h) = (img.width(), img.height());
    let side = w.min(h).max(1);
    let (x, y) = ((w - side) / 2, (h - side) / 2);
    let cropped = img.crop_imm(x, y, side, side);
    let resized = if side == px {
        cropped
    } else {
        cropped.resize_exact(px, px, FilterType::CatmullRom)
    };
    resized.to_rgba8()
}

fn round_corners(img: &mut RgbaImage, radius: f32) {
    let (w, h) = img.dimensions();
    for y in 0..h {
        for x in 0..w {
            let k = super::art::rounded_alpha(
                x as f32 + 0.5,
                y as f32 + 0.5,
                w as f32,
                h as f32,
                radius,
            );
            if k < 1.0 {
                let p = img.get_pixel_mut(x, y);
                p.0[3] = (p.0[3] as f32 * k + 0.5) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests;
