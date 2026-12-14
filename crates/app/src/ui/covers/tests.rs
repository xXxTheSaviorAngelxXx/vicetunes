//! The cover cache against a scripted HTTP server: sizes, LRU limits, bounded downloads, decode
//! limits, concurrency, failure handling. No real network.

use super::*;
use crate::testutil::{serve, Reply};
use image::{ImageFormat, Rgb, RgbImage};

fn jpeg(w: u32, h: u32) -> Vec<u8> {
    let img = RgbImage::from_fn(w, h, |x, y| Rgb([(x % 255) as u8, (y % 255) as u8, 120]));
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(img)
        .write_to(&mut out, ImageFormat::Jpeg)
        .unwrap();
    out.into_inner()
}

fn test_cache(small: usize, large: usize) -> Arc<CoverCache> {
    CoverCache::with_caps(
        tokio::runtime::Handle::current(),
        Policy {
            allow_insecure: true,
        },
        small,
        large,
    )
}

/// Ask until the image is there (the cache answers instantly, the download is in the background).
async fn wait_for(c: &Arc<CoverCache>, url: &str, size: CoverSize) -> Option<CoverImage> {
    for _ in 0..200 {
        if let Some(i) = c.get(url, size) {
            return Some(i);
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    None
}

async fn wait_idle(c: &Arc<CoverCache>) {
    for _ in 0..400 {
        if c.stats().pending == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    panic!("downloads did not finish");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn miss_answers_at_once_then_the_resized_image_arrives() {
    let m = serve(|_, _| Reply::bytes(200, "image/jpeg", jpeg(640, 480))).await;
    let c = test_cache(10, 2);
    let url = format!("{}/a.jpg", m.base);
    let t = Instant::now();
    assert!(c.get(&url, CoverSize::Small).is_none());
    assert!(
        t.elapsed() < Duration::from_millis(50),
        "get() must not wait for the network"
    );
    let rev = c.revision();
    let img = wait_for(&c, &url, CoverSize::Small).await.expect("arrives");
    assert_eq!((img.width(), img.height()), (160, 160));
    assert!(c.revision() > rev, "the UI is told to redraw");
    assert_eq!(m.count(), 1);
    // A second ask is served from memory.
    assert!(c.get(&url, CoverSize::Small).is_some());
    assert_eq!(m.count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn large_cover_is_340_px_with_rounded_corners() {
    let m = serve(|_, _| Reply::bytes(200, "image/jpeg", jpeg(640, 640))).await;
    let c = test_cache(10, 2);
    let url = format!("{}/a.jpg", m.base);
    let img = wait_for(&c, &url, CoverSize::Large).await.unwrap();
    assert_eq!((img.width(), img.height()), (340, 340));
    let px = img.buf.as_bytes();
    assert_eq!(px[3], 0, "the corner is transparent");
    let mid = (170 * 340 + 170) * 4;
    assert_eq!(px[mid + 3], 255, "the middle is opaque");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn least_recently_used_images_are_evicted_beyond_the_cap() {
    let m = serve(|_, _| Reply::bytes(200, "image/jpeg", jpeg(64, 64))).await;
    let c = test_cache(3, 1);
    let url = |i: usize| format!("{}/{i}.jpg", m.base);
    for i in 0..3 {
        wait_for(&c, &url(i), CoverSize::Small).await.unwrap();
    }
    // Touch 0 so that 1 is the least recently used, then add a fourth.
    assert!(c.get(&url(0), CoverSize::Small).is_some());
    wait_for(&c, &url(3), CoverSize::Small).await.unwrap();
    assert_eq!(c.stats().small, 3);
    assert!(
        c.get(&url(0), CoverSize::Small).is_some(),
        "recently used stays"
    );
    assert!(c.get(&url(2), CoverSize::Small).is_some());
    // 1 was evicted: asking again starts a new download.
    let before = m.count();
    assert!(c.get(&url(1), CoverSize::Small).is_none());
    wait_idle(&c).await;
    assert_eq!(m.count(), before + 1);
    // The large class has its own cap.
    wait_for(&c, &url(0), CoverSize::Large).await.unwrap();
    wait_for(&c, &url(1), CoverSize::Large).await.unwrap();
    assert_eq!(c.stats().large, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn memory_is_bounded_by_the_two_caps() {
    let m = serve(|_, _| Reply::bytes(200, "image/jpeg", jpeg(32, 32))).await;
    let c = test_cache(5, 1);
    for i in 0..12 {
        let u = format!("{}/{i}.jpg", m.base);
        wait_for(&c, &u, CoverSize::Small).await.unwrap();
        wait_for(&c, &u, CoverSize::Large).await.unwrap();
    }
    let s = c.stats();
    assert_eq!((s.small, s.large), (5, 1));
    assert_eq!(s.bytes, 5 * 160 * 160 * 4 + 340 * 340 * 4);
    // And the production caps stay inside the plan's budget with room to spare.
    let worst = SMALL_CAP * (SMALL_PX * SMALL_PX * 4) as usize
        + LARGE_CAP * (LARGE_PX * LARGE_PX * 4) as usize;
    assert!(worst < 25 * 1024 * 1024, "{worst}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_oversized_download_is_refused_and_not_retried_at_once() {
    let big = vec![0u8; MAX_DOWNLOAD + 1024];
    let m = serve(move |_, _| Reply::bytes(200, "image/jpeg", big.clone())).await;
    let c = test_cache(10, 2);
    let url = format!("{}/big.jpg", m.base);
    assert!(c.get(&url, CoverSize::Small).is_none());
    wait_idle(&c).await;
    assert_eq!(c.stats().small, 0);
    assert_eq!(c.stats().failed, 1);
    // The failure is remembered: asking again does not hit the server.
    assert!(c.get(&url, CoverSize::Small).is_none());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(m.count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_decompression_bomb_and_garbage_are_refused_before_decoding() {
    // 5000 x 2 pixels: tiny on the wire, beyond the width limit.
    let mut wide = Cursor::new(Vec::new());
    image::GrayImage::new(MAX_DIMENSION + 1000, 2)
        .write_to(&mut wide, ImageFormat::Png)
        .unwrap();
    let wide = wide.into_inner();
    assert!(decode(&wide, CoverSize::Small).is_err());
    assert!(matches!(
        decode(b"definitely not an image", CoverSize::Small),
        Err(CoverError::Decode(_))
    ));
    assert!(matches!(
        decode(&[], CoverSize::Large),
        Err(CoverError::Decode(_))
    ));

    let bodies = [wide.clone(), b"<html>nope</html>".to_vec()];
    let m = serve(move |n, _| Reply::bytes(200, "image/png", bodies[n % 2].clone())).await;
    let c = test_cache(10, 2);
    for i in 0..2 {
        assert!(c
            .get(&format!("{}/{i}.png", m.base), CoverSize::Small)
            .is_none());
    }
    wait_idle(&c).await;
    let s = c.stats();
    assert_eq!((s.small, s.failed), (0, 2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_errors_fail_quietly() {
    let m = serve(|_, _| Reply::empty(404)).await;
    let c = test_cache(10, 2);
    assert!(c
        .get(&format!("{}/x.jpg", m.base), CoverSize::Small)
        .is_none());
    wait_idle(&c).await;
    assert_eq!(c.stats().failed, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn strict_policy_only_fetches_https_to_named_hosts() {
    let m = serve(|_, _| Reply::bytes(200, "image/jpeg", jpeg(32, 32))).await;
    let c = CoverCache::new(tokio::runtime::Handle::current(), Policy::default());
    for bad in [
        format!("{}/a.jpg", m.base),
        "http://i.scdn.co/image/abc".to_string(),
        "https://127.0.0.1/a.jpg".to_string(),
        "https://localhost/a.jpg".to_string(),
        "https://user:pw@i.scdn.co/a.jpg".to_string(),
        "file:///c:/windows/win.ini".to_string(),
        "not a url".to_string(),
    ] {
        assert!(c.get(&bad, CoverSize::Small).is_none());
    }
    wait_idle(&c).await;
    assert_eq!(m.count(), 0, "nothing was requested");
    assert!(Policy::default()
        .check("https://i.scdn.co/image/ab67616d00001e02")
        .is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn downloads_run_at_most_three_at_a_time() {
    // Each answer takes 250 ms; nine of them through three slots cannot finish in under 750 ms.
    let m = serve(|_, _| {
        Reply::bytes(200, "image/jpeg", jpeg(16, 16)).delayed(Duration::from_millis(250))
    })
    .await;
    let c = test_cache(20, 2);
    let t = Instant::now();
    for i in 0..9 {
        assert!(c
            .get(&format!("{}/{i}.jpg", m.base), CoverSize::Small)
            .is_none());
    }
    wait_idle(&c).await;
    assert_eq!(c.stats().small, 9);
    assert!(
        t.elapsed() >= Duration::from_millis(700),
        "{:?}",
        t.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outstanding_requests_are_capped() {
    let m = serve(|_, _| {
        Reply::bytes(200, "image/jpeg", jpeg(16, 16)).delayed(Duration::from_millis(300))
    })
    .await;
    let c = test_cache(200, 2);
    for i in 0..(MAX_PENDING + 30) {
        c.get(&format!("{}/{i}.jpg", m.base), CoverSize::Small);
    }
    assert_eq!(c.stats().pending, MAX_PENDING);
    wait_idle(&c).await;
    // The ones that were turned away are accepted when asked again.
    let last = format!("{}/{}.jpg", m.base, MAX_PENDING + 29);
    assert!(wait_for(&c, &last, CoverSize::Small).await.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_large_cover_also_fills_the_small_slot_without_a_second_download() {
    let m = serve(|_, _| Reply::bytes(200, "image/jpeg", jpeg(640, 640))).await;
    let c = test_cache(10, 2);
    let url = format!("{}/a.jpg", m.base);
    wait_for(&c, &url, CoverSize::Large).await.unwrap();
    let small = c.get(&url, CoverSize::Small).expect("already there");
    assert_eq!((small.width(), small.height()), (160, 160));
    assert_eq!(m.count(), 1);
}
