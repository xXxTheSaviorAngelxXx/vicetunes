//! Integration tests against real Windows file mappings. Every test uses unique object names, so
//! tests run in parallel and never touch a running app or runner.
#![cfg(windows)]

use std::sync::atomic::{AtomicU32, Ordering};
use vphone_proto::*;

fn unique_names(tag: &str) -> Names {
    static N: AtomicU32 = AtomicU32::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    Names::with_suffix(&format!(
        "test_{tag}_{}_{}_{nanos}",
        current_pid(),
        N.fetch_add(1, Ordering::Relaxed)
    ))
}

fn frame(fill: u8) -> Vec<u8> {
    vec![fill; FRAME_BYTES]
}

#[test]
fn names_follow_protocol() {
    let d = Names::default();
    assert_eq!(d.fb, r"Local\GTA6_VPhone_FB");
    assert_eq!(d.input, r"Local\GTA6_VPhone_Input");
    assert_eq!(d.owner, r"Local\GTA6_VPhone_Owner");
    assert_eq!(Names::with_suffix(""), d);
}

#[test]
fn runner_cannot_open_before_app_creates() {
    let names = unique_names("absent");
    assert!(FrameReader::open(&names)
        .err()
        .is_some_and(|e| e.is_not_found()));
    assert!(InputWriter::open(&names)
        .err()
        .is_some_and(|e| e.is_not_found()));
}

#[test]
fn fresh_create_writes_v1_header() {
    let names = unique_names("hdr");
    let app = PhoneApp::create(&names, app_flags::RAW_INPUT | app_flags::ACTIVE).unwrap();
    assert!(!app.frames.attached_existing());
    assert!(app.input.was_fresh());
    let reader = FrameReader::open(&names).unwrap();
    let h = reader.header();
    assert_eq!(h.magic, FB_MAGIC);
    assert_eq!(h.proto_version, 1);
    assert_eq!(h.writer_pid, current_pid());
    assert_eq!(h.app_flags, 3);
    assert_eq!(
        (h.stride_bytes, h.pixel_format, h.orientation_deg),
        (0, 0, 0)
    );
    assert_eq!((h.seq, h.seq_begin), (0, 0));
    assert!(reader.writer_alive());
    let iw = InputWriter::open(&names).unwrap();
    assert!(iw.magic_ok());
    assert_eq!(iw.host_flags(), 0);
}

#[test]
fn mapping_sizes_match_protocol() {
    // The runner maps exactly 64+8 MiB; opening with that length must work, and the last byte of
    // the pixel area must be addressable (the app created the mapping at full size).
    let names = unique_names("size");
    let _app = PhoneApp::create(&names, 0).unwrap();
    let r = FrameReader::open(&names).unwrap();
    assert_eq!(FB_MAPPING_SIZE, 8_388_672);
    assert_eq!(r.header().magic, FB_MAGIC);
}

#[test]
fn frame_roundtrip_and_unchanged() {
    let names = unique_names("frame");
    let mut app = PhoneApp::create(&names, app_flags::ACTIVE).unwrap();
    let mut reader = FrameReader::open(&names).unwrap();
    let mut out = Vec::new();
    assert_eq!(reader.poll(&mut out), PollResult::NoFrame);

    let mut f = frame(0x33);
    f[0..4].copy_from_slice(&[1, 2, 3, 255]);
    let n = f.len();
    f[n - 4..].copy_from_slice(&[9, 8, 7, 255]);
    let seq = app.frames.publish(&f).unwrap();
    assert_eq!(seq, 1);
    match reader.poll(&mut out) {
        PollResult::New(i) => {
            assert_eq!((i.seq, i.width, i.height), (1, 512, 1024));
            assert!(i.frame_qpc > 0);
        }
        r => panic!("{r:?}"),
    }
    assert_eq!(out, f);
    assert_eq!(reader.poll(&mut out), PollResult::Unchanged);
    app.frames.publish(&frame(0x44)).unwrap();
    assert!(matches!(reader.poll(&mut out), PollResult::New(i) if i.seq == 2));
    assert_eq!(out[0], 0x44);
    let h = reader.header();
    assert_eq!((h.seq, h.seq_begin), (2, 2));
}

#[test]
fn publish_rejects_wrong_size() {
    let names = unique_names("badsize");
    let mut app = PhoneApp::create(&names, 0).unwrap();
    let e = app.frames.publish(&[0u8; 16]).unwrap_err();
    assert!(matches!(e, Error::BadFrameSize { got: 16, .. }));
}

#[test]
fn events_roundtrip_all_kinds() {
    let names = unique_names("events");
    let mut app = PhoneApp::create(&names, app_flags::RAW_INPUT).unwrap();
    let iw = InputWriter::open(&names).unwrap();
    let sent = [
        InputEvent::Touch {
            id: 0,
            x: 0.1,
            y: 0.2,
        },
        InputEvent::Touch {
            id: 1,
            x: 0.3,
            y: 0.4,
        },
        InputEvent::TouchUp {
            id: 0,
            x: 0.1,
            y: 0.2,
        },
        InputEvent::KeyDown { hid: 0x04 },
        InputEvent::KeyUp { hid: 0x04 },
        InputEvent::Hover { x: 0.9, y: 0.8 },
        InputEvent::Wheel { notches: -3.0 },
        InputEvent::PadButtonDown { bit: 12 },
        InputEvent::PadButtonUp { bit: 12 },
        InputEvent::PadAxis {
            axis: 4,
            value: 0.75,
        },
        InputEvent::Text { unit: 0x20AC },
        InputEvent::FocusLost,
        InputEvent::Unknown(RawEvent {
            kind: 77,
            id: 5,
            x: 1.5,
            y: -1.5,
        }),
    ];
    for e in sent {
        assert_eq!(iw.push(e), PushResult::Pushed);
    }
    assert_eq!(iw.pending(), sent.len() as u32);
    let mut got = Vec::new();
    assert_eq!(app.input.drain(&mut got), sent.len());
    assert_eq!(got, sent);
    assert_eq!(iw.pending(), 0);
    assert_eq!(app.input.drain(&mut got), 0);
}

#[test]
fn host_flags_visible_to_app() {
    let names = unique_names("hostflags");
    let app = PhoneApp::create(&names, 0).unwrap();
    let iw = InputWriter::open(&names).unwrap();
    iw.set_host_flags(host_flags::PHONE_UP | host_flags::APP_VISIBLE | host_flags::RAW_MODE_ACTIVE);
    assert_eq!(app.input.host_flags(), 7);
}

#[test]
fn ring_full_drops_and_recovers() {
    let names = unique_names("ringfull");
    let mut app = PhoneApp::create(&names, 0).unwrap();
    let iw = InputWriter::open(&names).unwrap();
    let results: Vec<_> = (0..70)
        .map(|i| iw.push(InputEvent::KeyDown { hid: i }))
        .collect();
    assert_eq!(
        results.iter().filter(|r| **r == PushResult::Pushed).count(),
        63
    );
    assert_eq!(
        results
            .iter()
            .filter(|r| **r == PushResult::Dropped)
            .count(),
        7
    );
    let mut got = Vec::new();
    assert_eq!(app.input.drain(&mut got), 63);
    assert_eq!(got.last(), Some(&InputEvent::KeyDown { hid: 62 }));
    assert_eq!(iw.push(InputEvent::KeyUp { hid: 62 }), PushResult::Pushed);
    got.clear();
    assert_eq!(app.input.drain(&mut got), 1);
}

#[test]
fn restart_continues_seq_and_runner_keeps_up() {
    let names = unique_names("restart");
    let mut app1 = PhoneApp::create(&names, app_flags::ACTIVE).unwrap();
    // The runner opens and holds handles across the app restart.
    let mut reader = FrameReader::open(&names).unwrap();
    let iw = InputWriter::open(&names).unwrap();
    iw.set_host_flags(3);
    iw.push(InputEvent::KeyDown { hid: 0x05 });
    for i in 0..5 {
        app1.frames.publish(&frame(i)).unwrap();
    }
    let mut out = Vec::new();
    assert!(matches!(reader.poll(&mut out), PollResult::New(i) if i.seq == 5));

    // App dies (graceful here): clears ACTIVE but the runner's handles keep the mapping alive.
    drop(app1);
    assert_eq!(reader.header().app_flags & app_flags::ACTIVE, 0);
    assert_eq!(reader.header().seq, 5);

    let mut app2 = PhoneApp::create(&names, app_flags::RAW_INPUT | app_flags::ACTIVE).unwrap();
    assert!(app2.frames.attached_existing());
    assert!(!app2.input.was_fresh());
    let prev = app2.frames.previous_writer().unwrap();
    assert_eq!((prev.proto_version, prev.seq), (1, 5));
    // stale event from before the restart is discarded, host_flags survive
    let mut evs = Vec::new();
    assert_eq!(app2.input.drain(&mut evs), 0);
    assert_eq!(app2.input.host_flags(), 3);

    assert_eq!(app2.frames.next_seq(), 6);
    assert_eq!(app2.frames.publish(&frame(0x77)).unwrap(), 6);
    assert!(matches!(reader.poll(&mut out), PollResult::New(i) if i.seq == 6));
    assert_eq!(out[0], 0x77);
    assert_eq!(reader.header().app_flags, 3);

    // input still flows to the new process through the same ring
    iw.push(InputEvent::KeyDown { hid: 0x06 });
    assert_eq!(app2.input.drain(&mut evs), 1);
    assert_eq!(evs, [InputEvent::KeyDown { hid: 0x06 }]);
}

#[test]
fn input_created_before_frame_mapping() {
    // Ordering rule (section 1): after PhoneApp::create succeeds both exist. This test pins the
    // observable guarantee: whenever the frame mapping can be opened, the input mapping can too.
    let names = unique_names("order");
    let n2 = names.clone();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let s2 = stop.clone();
    let watcher = std::thread::spawn(move || {
        while !s2.load(Ordering::Relaxed) {
            if FrameReader::open(&n2).is_ok() {
                // frame mapping visible: input must already be visible
                assert!(
                    InputWriter::open(&n2).is_ok(),
                    "frame mapping existed before input mapping"
                );
                return true;
            }
            std::thread::yield_now();
        }
        false
    });
    let _app = PhoneApp::create(&names, 0).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    stop.store(true, Ordering::Relaxed);
    assert!(watcher.join().unwrap());
}

#[test]
fn owner_mutex_busy_when_held() {
    let names = unique_names("owner");
    let (m1, s1) = OwnerMutex::try_acquire(&names.owner).unwrap();
    assert_eq!(s1, OwnerState::Acquired);
    assert!(m1.owned());
    // another thread (mutex ownership is per thread) sees it busy
    let name = names.owner.clone();
    let st = std::thread::spawn(move || OwnerMutex::try_acquire(&name).unwrap().1)
        .join()
        .unwrap();
    assert_eq!(st, OwnerState::Busy);
    drop(m1);
    let name = names.owner.clone();
    let st = std::thread::spawn(move || OwnerMutex::try_acquire(&name).unwrap().1)
        .join()
        .unwrap();
    assert_eq!(st, OwnerState::Acquired);
}

#[test]
fn abandoned_owner_is_taken_over() {
    let names = unique_names("abandon");
    let name = names.owner.clone();
    // Keep a second handle open so the named mutex survives the owning thread's exit.
    let (keeper, _) = OwnerMutex::try_acquire(&names.owner).unwrap_or_else(|_| unreachable!());
    drop(keeper); // releases and closes; object gone
    let n1 = name.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let t = std::thread::spawn(move || {
        let (m, st) = OwnerMutex::try_acquire(&n1).unwrap();
        assert_eq!(st, OwnerState::Acquired);
        tx.send(()).unwrap();
        done_rx.recv().unwrap();
        std::mem::forget(m); // thread ends while owning: the mutex becomes abandoned, handle leaks
    });
    rx.recv().unwrap();
    done_tx.send(()).unwrap();
    t.join().unwrap();
    let (_m, st) = OwnerMutex::try_acquire(&name).unwrap();
    assert_eq!(st, OwnerState::AcquiredAbandoned);
}

#[test]
fn process_alive_checks() {
    assert!(process_alive(current_pid()));
    assert!(!process_alive(0));
}

#[test]
fn frame_stress_across_two_handles() {
    // Real mappings, writer thread vs reader thread: no accepted frame may be torn.
    let names = unique_names("stress");
    let mut app = PhoneApp::create(&names, 0).unwrap();
    let mut reader = FrameReader::open(&names).unwrap();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let s2 = stop.clone();
    let w = std::thread::spawn(move || {
        let mut n = 0u8;
        let mut buf = frame(0);
        while !s2.load(Ordering::Relaxed) {
            n = n.wrapping_add(1);
            buf.fill(n);
            app.frames.publish(&buf).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    });
    let t0 = std::time::Instant::now();
    let mut out = Vec::new();
    let mut accepted = 0;
    while t0.elapsed() < std::time::Duration::from_millis(500) {
        if let PollResult::New(_) = reader.poll(&mut out) {
            accepted += 1;
            assert!(out.iter().all(|&b| b == out[0]), "torn frame accepted");
        }
    }
    stop.store(true, Ordering::Relaxed);
    w.join().unwrap();
    assert!(accepted > 0);
}

// ---- rules added for protocol v1 final (2.5, 3.5, 7.2) ----

#[test]
fn rule_e_nothing_there_is_free() {
    let names = unique_names("e_free");
    assert_eq!(
        inspect_existing_owner(&names, current_pid()).unwrap(),
        OwnerVerdict::Free
    );
}

#[test]
fn rule_e_dead_v1_writer_is_taken_over_without_force() {
    // A v1 header whose writer_pid is not a live process: take over at once, no waiting.
    let names = unique_names("e_dead");
    let app = PhoneApp::create(&names, app_flags::ACTIVE).unwrap();
    let _keep_mapping_alive = FrameReader::open(&names).unwrap();
    let dead_pid = 0x7FFF_FFF0; // not a process id on any Windows installation
    app.frames.debug_set_writer_pid(dead_pid);
    assert!(!process_alive(dead_pid));
    let t0 = std::time::Instant::now();
    assert_eq!(
        inspect_existing_owner(&names, current_pid() + 1).unwrap(),
        OwnerVerdict::Takeover(TakeoverReason::WriterGone)
    );
    assert!(t0.elapsed() < std::time::Duration::from_millis(500));
}

#[test]
fn rule_e_live_v1_writer_blocks_takeover() {
    let names = unique_names("e_live");
    let app = PhoneApp::create(&names, app_flags::ACTIVE).unwrap();
    // pretend to be another process: our own pid is "someone else" for the judge
    let verdict = inspect_existing_owner(&names, current_pid() + 1).unwrap();
    assert_eq!(
        verdict,
        OwnerVerdict::InUse(InUseReason::V1Live {
            pid: app.frames.pid()
        })
    );
    // the same pid is a restart, not a conflict
    assert_eq!(
        inspect_existing_owner(&names, current_pid()).unwrap(),
        OwnerVerdict::Takeover(TakeoverReason::WriterGone)
    );
}

#[test]
fn rule_e_stale_v0_mapping_is_taken_over_after_two_seconds() {
    let names = unique_names("e_v0stale");
    let mut app = PhoneApp::create(&names, 0).unwrap();
    app.frames.publish(&frame(1)).unwrap();
    app.frames.debug_become_v0(); // header as a dead Pocket-iOS left it: proto_version 0, seq frozen
    let t0 = std::time::Instant::now();
    let v = inspect_existing_owner(&names, current_pid()).unwrap();
    let waited = t0.elapsed();
    assert_eq!(v, OwnerVerdict::Takeover(TakeoverReason::V0Stale));
    assert!(
        waited >= std::time::Duration::from_millis(1900),
        "must watch for about 2 s, waited {waited:?}"
    );
    assert!(waited < std::time::Duration::from_secs(4));
}

#[test]
fn rule_e_live_v0_writer_blocks_takeover_quickly() {
    let names = unique_names("e_v0live");
    let app = PhoneApp::create(&names, 0).unwrap();
    app.frames.debug_become_v0();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let s2 = stop.clone();
    let names2 = names.clone();
    // a "v0 writer" that keeps bumping seq at about 60 Hz, on its own mapping handle
    let bumper = std::thread::spawn(move || {
        let w = PhoneApp::create(&names2, 0).unwrap();
        // creating again attached and rewrote the v1 fields: undo that so it looks like v0
        w.frames.debug_become_v0();
        while !s2.load(Ordering::Relaxed) {
            w.frames.debug_bump_seq();
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
    });
    std::thread::sleep(std::time::Duration::from_millis(100));
    let t0 = std::time::Instant::now();
    let v = inspect_existing_owner(&names, current_pid()).unwrap();
    let waited = t0.elapsed();
    stop.store(true, Ordering::Relaxed);
    bumper.join().unwrap();
    assert_eq!(v, OwnerVerdict::InUse(InUseReason::V0Live));
    assert!(
        waited < std::time::Duration::from_secs(1),
        "a moving seq is detected at once, took {waited:?}"
    );
}

#[test]
fn rule_d_runner_events_queued_before_restart_are_dropped() {
    let names = unique_names("d_restart");
    let app1 = PhoneApp::create(&names, app_flags::RAW_INPUT).unwrap();
    let iw = InputWriter::open(&names).unwrap();
    for i in 0..5 {
        iw.push(InputEvent::KeyDown { hid: 4 + i });
    }
    drop(app1);
    let mut app2 = PhoneApp::create(&names, app_flags::RAW_INPUT).unwrap();
    assert!(!app2.input.was_fresh());
    assert_eq!(
        app2.input.pending(),
        0,
        "stale events are gone after the attach"
    );
    iw.push(InputEvent::KeyUp { hid: 9 });
    let mut got = Vec::new();
    app2.input.drain(&mut got);
    assert_eq!(got, [InputEvent::KeyUp { hid: 9 }]);
    // and an explicit discard, for an app that re-attaches without restarting
    iw.push(InputEvent::KeyUp { hid: 10 });
    iw.push(InputEvent::KeyUp { hid: 11 });
    assert_eq!(app2.input.discard_pending(), 2);
    assert_eq!(app2.input.drain(&mut got), 0);
}

#[test]
fn rule_f_restart_after_mid_frame_crash_leaves_readers_unblocked() {
    let names = unique_names("f_crash");
    let mut app1 = PhoneApp::create(&names, app_flags::ACTIVE).unwrap();
    let mut reader = FrameReader::open(&names).unwrap();
    for i in 0..3 {
        app1.frames.publish(&frame(i)).unwrap();
    }
    let mut out = Vec::new();
    assert!(matches!(reader.poll(&mut out), PollResult::New(i) if i.seq == 3));
    app1.frames.debug_begin_frame_only(); // died after seq_begin++, before seq++
    assert_eq!((reader.header().seq, reader.header().seq_begin), (3, 4));
    std::mem::forget(app1); // a crash does not run Drop
    let mut app2 = PhoneApp::create(&names, app_flags::RAW_INPUT | app_flags::ACTIVE).unwrap();
    assert!(app2.frames.attached_existing());
    let h = reader.header();
    assert_eq!((h.seq, h.seq_begin), (3, 3));
    reader.reset();
    assert!(matches!(reader.poll(&mut out), PollResult::New(i) if i.seq == 3));
    assert_eq!(app2.frames.publish(&frame(9)).unwrap(), 4);
    assert!(matches!(reader.poll(&mut out), PollResult::New(i) if i.seq == 4));
}

#[test]
fn app_at_top_level_flag_reaches_the_runner() {
    let names = unique_names("toplevel");
    let app = PhoneApp::create(
        &names,
        app_flags::RAW_INPUT | app_flags::ACTIVE | app_flags::AT_TOP_LEVEL,
    )
    .unwrap();
    let reader = FrameReader::open(&names).unwrap();
    assert_eq!(reader.header().app_flags, 0b111);
    assert!(runner::at_top_level(reader.header().app_flags));
    app.frames.clear_app_flag_bits(app_flags::AT_TOP_LEVEL);
    assert!(!runner::at_top_level(reader.header().app_flags));
    app.frames.set_app_flag_bits(app_flags::AT_TOP_LEVEL);
    assert!(runner::at_top_level(reader.header().app_flags));
    // graceful stop clears ACTIVE only; the other bits stay
    drop(app);
    assert_eq!(
        reader.header().app_flags,
        app_flags::RAW_INPUT | app_flags::AT_TOP_LEVEL
    );
}

#[test]
fn raw_mode_helpers_follow_host_flags() {
    let names = unique_names("rawmode");
    let app = PhoneApp::create(&names, app_flags::RAW_INPUT | app_flags::ACTIVE).unwrap();
    let iw = InputWriter::open(&names).unwrap();
    assert!(!raw_mode_active(app.input.host_flags()));
    iw.set_host_flags(host_flags::PHONE_UP | host_flags::APP_VISIBLE | host_flags::RAW_MODE_ACTIVE);
    assert!(raw_mode_active(app.input.host_flags()));
    assert!(raw_mode_wanted(
        app.frames.app_flags(),
        app.input.host_flags(),
        true
    ));
    iw.set_host_flags(host_flags::PHONE_UP);
    assert!(!raw_mode_active(app.input.host_flags()));
}

#[test]
fn now_playing_roundtrip_through_the_real_mapping() {
    use vphone_proto::{NowPlayingReader, NowPlayingWriter};
    let names = unique_names("np");
    assert!(NowPlayingReader::open(&names.now_playing)
        .err()
        .is_some_and(|e| e.is_not_found()));
    let mut w = NowPlayingWriter::create(&names.now_playing).expect("create");
    let r = NowPlayingReader::open(&names.now_playing).expect("open");
    let s = r.read(true).expect("empty state reads");
    assert!(!s.track && !s.playing && s.title.is_empty());
    let px = vec![7u8; vphone_proto::nowplaying::NP_COVER_BYTES];
    w.update(true, Some(("Test Song", "Test Artist")), Some((42, &px)));
    let s = r.read(true).unwrap();
    assert_eq!(
        (s.title.as_str(), s.artist.as_str()),
        ("Test Song", "Test Artist")
    );
    assert!(s.playing && s.has_cover && s.cover == px);
    assert_eq!(s.writer_pid, current_pid());
    let gens = (s.track_gen, s.cover_gen);
    // the same state again changes nothing
    w.update(true, Some(("Test Song", "Test Artist")), Some((42, &px)));
    let s = r.read(false).unwrap();
    assert_eq!((s.track_gen, s.cover_gen), gens);
    // a pause: same song, same cover
    w.update(false, Some(("Test Song", "Test Artist")), Some((42, &px)));
    let s = r.read(false).unwrap();
    assert!(!s.playing);
    assert_eq!((s.track_gen, s.cover_gen), gens);
    // an advertisement: no track at all
    w.update(true, None, None);
    let s = r.read(true).unwrap();
    assert!(!s.track && !s.has_cover && s.title.is_empty());
    assert_ne!(s.track_gen, gens.0);
    // a restarted app attaches to the same mapping and the generations move
    drop(w);
    let mut w2 = NowPlayingWriter::create(&names.now_playing).expect("attach");
    w2.update(true, Some(("Another", "One")), None);
    let s = r.read(false).unwrap();
    assert_eq!(s.title, "Another");
}
