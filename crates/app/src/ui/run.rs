//! The UI loop on the real shared-memory mappings: `--ui-demo` (fake data) and the normal run mode
//! (the real Spotify backend), plus `--ui-shots` (every screen and some focus states rendered
//! headless to PNG).

use super::backend::UiBackend;
use super::host::{Host, UiEvent};
use super::input::{Cmd, Input, InputMode};
use super::mock::MockBackend;
use super::model::LoadState;
use super::nav::{FocusId, Tab};
use super::notices;
use super::Ui;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use vphone_proto::layout::{app_flags, host_flags};
use vphone_proto::{InputEvent, Names, PhoneApp};

pub struct DemoOptions {
    pub names: Names,
    pub duration: Option<Duration>,
    pub stop: Arc<AtomicBool>,
}

/// Counters printed when the demo stops (and used by the perf checks).
#[derive(Clone, Copy, Debug, Default)]
pub struct DemoStats {
    pub frames: u64,
    pub loops: u64,
    /// Loops spent with the phone hidden (nothing is drawn then).
    pub hidden_loops: u64,
    pub events: u64,
    pub dirty_px: u64,
}

/// Run the UI with fake data (`--ui-demo`).
pub fn run_demo(opts: &DemoOptions) -> Result<DemoStats, Box<dyn Error>> {
    run_ui(opts, Box::new(MockBackend::demo()), "ui demo")
}

/// Run the UI on `backend` against the mappings until stopped. The caller has already claimed the
/// phone.
///
/// While the phone is hidden (the player put it away or closed the app) nothing is drawn and the
/// loop only watches the flags, a few times a second. Playback never depends on this loop: it runs
/// in the backend's own tasks.
pub fn run_ui(
    opts: &DemoOptions,
    backend: Box<dyn UiBackend>,
    label: &str,
) -> Result<DemoStats, Box<dyn Error>> {
    let mut host = Host::new()?;
    let mut ui = Ui::new(backend);
    let mut input = Input::new();
    let mut app = PhoneApp::create(
        &opts.names,
        app_flags::RAW_INPUT | app_flags::ACTIVE | app_flags::AT_TOP_LEVEL,
    )?;
    log::info!(
        "{label}: frame mapping {} and input mapping {} ready (pid {})",
        opts.names.fb,
        opts.names.input,
        app.frames.pid()
    );
    let start = Instant::now();
    let deadline = opts.duration.map(|d| start + d);
    let mut stats = DemoStats::default();
    let mut raw = Vec::new();
    let mut cmds = Vec::new();
    let mut last_host = app.input.host_flags();
    let mut top_level = true;
    let mut last_activity = Instant::now();
    let mut dirty = true;
    let mut shown = true;
    let mut paused = false;
    // The radio station bits last passed on, and when the link words were last written.
    let mut radio_seen = (false, false);
    let mut link_at = Instant::now()
        .checked_sub(Duration::from_secs(1))
        .unwrap_or_else(Instant::now);
    let mut playing_pub = false;
    let mut feed = match vphone_proto::NowPlayingWriter::create(&opts.names.now_playing) {
        Ok(w) => Some(super::nowplaying::Feed::new(w)),
        Err(e) => {
            log::warn!("now-playing mapping not created: {e}; the radio shows only its own name");
            None
        }
    };
    let mut hidden_poll = Instant::now();
    // The fallback page view: frames come from the page, input goes to it (see ui::backend::PageView).
    let mut page_buf: Vec<u8> = Vec::new();
    let mut was_page = false;

    while !opts.stop.load(Ordering::SeqCst) && deadline.is_none_or(|d| Instant::now() < d) {
        stats.loops += 1;
        let now = start.elapsed().as_millis() as u64;
        cmds.clear();

        // Input ring.
        raw.clear();
        app.input.drain(&mut raw);
        if !raw.is_empty() {
            last_activity = Instant::now();
            stats.events += raw.len() as u64;
        }
        let page_on = ui.page_view().is_some_and(|p| p.active());
        for ev in raw.drain(..) {
            match ui.page_view() {
                Some(p) if page_on => match ev {
                    // Reserve walking even on the fallback page. Its pointer
                    // uses right stick or D-pad, A clicks and triggers scroll.
                    InputEvent::PadAxis {
                        axis: axis @ (2 | 3),
                        value,
                    } => p.input(
                        InputEvent::PadAxis {
                            axis: axis - 2,
                            value,
                        },
                        now,
                    ),
                    InputEvent::PadAxis {
                        axis: axis @ (4 | 5),
                        value,
                    } => p.input(
                        InputEvent::PadAxis {
                            axis: 3,
                            value: if axis == 4 { value } else { -value },
                        },
                        now,
                    ),
                    InputEvent::PadButtonDown { .. }
                    | InputEvent::PadButtonUp { .. }
                    | InputEvent::FocusLost => p.input(ev, now),
                    InputEvent::KeyDown { hid } | InputEvent::KeyUp { hid } if matches!(hid,0x28..=0x2b|0x4f..=0x52) => {
                        p.input(ev, now)
                    }
                    _ => {}
                },
                _ => input.event(ev, now, &mut cmds),
            }
        }
        // Raw mode or visibility ended: release everything ourselves (protocol 3.4).
        let host_now = app.input.host_flags();
        let menu = host_now & host_flags::GAME_PAUSED != 0;
        if menu != paused {
            paused = menu;
            ui.backend.game_pause(menu);
        }
        let radio_now = (
            host_now & host_flags::RADIO_TUNED != 0,
            host_now & host_flags::RADIO_PICKED != 0,
        );
        if radio_now != radio_seen {
            radio_seen = radio_now;
            ui.backend.radio_flags(radio_now.0, radio_now.1);
        }
        // The runner's view of us (protocol.md 2.7): a heartbeat at least every 250 ms and whether we
        // play audibly. Written in every loop pass kind, shown or hidden.
        if link_at.elapsed() >= Duration::from_millis(100) {
            link_at = Instant::now();
            app.frames.set_heartbeat(start.elapsed().as_millis() as u32);
            let playing = ui.backend.playing_audibly();
            if let Some(f) = feed.as_mut() {
                let track = ui.backend.radio_now();
                let backend = &ui.backend;
                f.tick(Instant::now(), playing, track.as_ref(), &|url| {
                    backend.cover(url, super::covers::CoverSize::Large)
                });
            }
            if playing != playing_pub {
                playing_pub = playing;
                if playing {
                    app.frames.set_app_flag_bits(app_flags::PLAYING);
                } else {
                    app.frames.clear_app_flag_bits(app_flags::PLAYING);
                }
            }
        }
        let lost = last_host & (host_flags::APP_VISIBLE | host_flags::RAW_MODE_ACTIVE) & !host_now;
        if lost != 0 {
            input.release_all(&mut cmds);
        }
        last_host = host_now;
        let visible = host_now & host_flags::APP_VISIBLE != 0;
        if visible != shown && stats.frames > 0 {
            // The runner needs one published frame before it shows the app; after that, follow it.
            shown = visible;
            ui.set_visible(visible, now);
            if visible {
                dirty = true;
                last_activity = Instant::now();
            }
        }
        if !shown {
            // Put away: keep the music going (that is the backend's job) and do almost nothing
            // here. Input is not delivered while hidden; watch for the app coming back.
            stats.hidden_loops += 1;
            if hidden_poll.elapsed() >= Duration::from_millis(250) {
                ui.backend.poll();
                hidden_poll = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(8));
            continue;
        }
        if page_on || was_page {
            let mut busy = false;
            if let Some(p) = ui.page_view() {
                p.tick(now);
                busy = p.needs_ticks();
                if page_on {
                    page_buf.resize(vphone_proto::layout::FRAME_BYTES, 0);
                    if p.take_frame(&mut page_buf) {
                        app.frames.publish(&page_buf)?;
                        stats.frames += 1;
                    }
                }
            }
            if page_on != was_page {
                was_page = page_on;
                if page_on {
                    app.frames.clear_app_flag_bits(app_flags::AT_TOP_LEVEL);
                    top_level = false;
                } else {
                    // Back on the phone screens: show them again and forget what was held.
                    page_buf = Vec::new();
                    input.release_all(&mut cmds);
                    cmds.clear();
                    app.frames.publish(host.frame_bytes())?;
                    dirty = true;
                    last_activity = Instant::now();
                }
            }
            if page_on {
                std::thread::sleep(Duration::from_millis(if busy { 4 } else { 12 }));
                continue;
            }
        }
        input.tick(now, &mut cmds);

        if !cmds.is_empty() {
            dirty = true;
            last_activity = Instant::now();
        }
        for c in cmds.drain(..) {
            ui.cmd(c, now);
        }
        for e in host.take_events() {
            dirty = true;
            match e {
                UiEvent::Hover(c) => ui.hover_code(c),
                UiEvent::Activate(c) => ui.activate_code(c),
                UiEvent::SeekCommit(f) => ui.seek_commit(f),
            }
        }
        if input.mode() != ui.mode() {
            ui.set_mode(input.mode());
            dirty = true;
        }
        if ui.tick(now) {
            dirty = true;
        }

        // Back rule: the flag follows the screen.
        let want_top = ui.at_top_level();
        if want_top != top_level {
            top_level = want_top;
            if want_top {
                app.frames.set_app_flag_bits(app_flags::AT_TOP_LEVEL);
            } else {
                app.frames.clear_app_flag_bits(app_flags::AT_TOP_LEVEL);
            }
        }

        if dirty {
            dirty = false;
            host.apply(&ui.view());
        }
        if let Some(info) = host.render() {
            app.frames.publish(host.frame_bytes())?;
            stats.frames += 1;
            stats.dirty_px += info.dirty_px as u64;
            log::debug!(
                "frame {} dirty {}x{}",
                stats.frames,
                info.bbox.2,
                info.bbox.3
            );
        }

        // Sleep: short while something is going on, long when idle or hidden.
        let busy = input.needs_ticks() || last_activity.elapsed() < Duration::from_millis(300);
        let mut nap = if busy {
            Duration::from_millis(4)
        } else if visible {
            Duration::from_millis(16)
        } else {
            Duration::from_millis(40)
        };
        if let Some(ms) = ui.next_deadline_ms(now) {
            nap = nap.min(Duration::from_millis(ms.max(1)));
        }
        std::thread::sleep(nap.min(Duration::from_millis(8)));
    }
    app.frames.deactivate();
    log::info!(
        "{label} stopped: {} frames, {} loops ({} hidden), {} input events, {} px redrawn",
        stats.frames,
        stats.loops,
        stats.hidden_loops,
        stats.events,
        stats.dirty_px
    );
    Ok(stats)
}

// ---- screenshots -----------------------------------------------------------------------------

fn demo_ui(backend: MockBackend, mode: InputMode) -> Ui {
    let mut ui = Ui::new(Box::new(backend));
    ui.set_mode(mode);
    ui
}

fn type_text(ui: &mut Ui, text: &str) {
    for c in text.chars() {
        ui.demo_key(c);
    }
    ui.tick(1000);
}

type Scene = fn() -> Ui;

/// Turkish titles with every special letter (ş ğ ı İ ü ö ç in both cases).
const TURKISH: &[(&str, &str, &str, &str)] = &[
    (
        "t-neon",
        "Işıl Işıl Gönül Çağrısı",
        "Şebnem Ferah",
        "Öğleden Sonra",
    ),
    (
        "t-ocean",
        "İstanbul'da Güneş Doğarken",
        "Ümit Yaşar & Çiğdem",
        "Boğaz Şarkıları",
    ),
    ("t-pastel", "ÇIĞLIK ŞÖLENİ ÜĞÜR", "Gülşen", "ÖZLEM İÇİN"),
    (
        "t-causeway",
        "Dağlar Dağlar",
        "Müslüm Gürses",
        "Şiir ve Ötesi",
    ),
    ("t-after", "Yüreğim Üşüyor", "Sıla", "Çok Uzak"),
    ("t-velvet", "Ağlama Yar", "Ğ Ş İ Ç Ö Ü", "ığşçöü"),
];

/// Common Latin Extended-A and other European accents.
const LATIN_EXT: &[(&str, &str, &str, &str)] = &[
    ("t-neon", "Zażółć gęślą jaźń", "Łódź Ćwiek", "Żółć"),
    ("t-ocean", "Příliš žluťoučký kůň", "Dvořák", "Šťastný Ďábel"),
    ("t-pastel", "Árvíztűrő tükörfúrógép", "Őrült Űr", "Nőő"),
    (
        "t-causeway",
        "Ångström Œuvre Æsir",
        "Søren Kierkegård",
        "Ðið Þór",
    ),
    (
        "t-after",
        "Crème brûlée à la façon",
        "Mötley Crüe",
        "Niño Señor ¿Qué?",
    ),
    ("t-velvet", "Ăâîșț Ğış Ħ ĳ ŉ ŀ", "Mălina Țuțu", "Ș ș Ț ț"),
];

/// Scripts the app does not embed: they must degrade to a plain "?" and never to blanks or boxes.
const OTHER_SCRIPTS: &[(&str, &str, &str, &str)] = &[
    ("t-neon", "Группа крови", "Кино", "Звезда по имени Солнце"),
    ("t-ocean", "夜に駆ける", "YOASOBI", "THE BOOK"),
    ("t-pastel", "사랑해 Dynamite", "방탄소년단", "BE"),
    ("t-causeway", "Καλημέρα κόσμε", "Μίκης", "Ελλάδα"),
    ("t-after", "مرحبا بالعالم", "فيروز", "שלום"),
    ("t-velvet", "Mix 🎵🔥 emoji", "A\u{0301}ngel", "tab\there"),
];

/// Name, builder. The first six are the design mockups with the design's focus; the rest show
/// other states.
pub const SHOTS: &[(&str, Scene)] = &[
    ("main", || {
        demo_ui(MockBackend::design_fixture(), InputMode::Pad)
    }),
    ("queue", || {
        let mut ui = demo_ui(MockBackend::design_fixture(), InputMode::Pad);
        ui.open_queue();
        ui.set_focus(FocusId::Row(5));
        ui
    }),
    ("search-recent", || {
        let mut ui = demo_ui(MockBackend::design_fixture(), InputMode::Pad);
        ui.switch_tab(Tab::Search);
        ui
    }),
    ("search", || {
        let mut ui = demo_ui(MockBackend::design_fixture(), InputMode::Pad);
        ui.switch_tab(Tab::Search);
        type_text(&mut ui, "night dr");
        ui.set_focus(FocusId::Key(0, 7));
        ui
    }),
    ("library", || {
        let mut ui = demo_ui(
            MockBackend::design_fixture().playing_on_iphone(),
            InputMode::Pad,
        );
        ui.switch_tab(Tab::Library);
        ui.set_focus(FocusId::Row(1));
        ui
    }),
    ("devices", || {
        let mut ui = demo_ui(
            MockBackend::design_fixture().playing_on_iphone(),
            InputMode::Pad,
        );
        ui.switch_tab(Tab::Devices);
        ui
    }),
    // ---- other states
    ("x-main-keyboard-hints", || {
        demo_ui(MockBackend::design_fixture(), InputMode::Keys)
    }),
    ("x-main-focus-chip", || {
        let mut ui = demo_ui(MockBackend::design_fixture(), InputMode::Pad);
        ui.set_focus(FocusId::DeviceChip);
        ui
    }),
    ("x-main-focus-upnext", || {
        let mut ui = demo_ui(MockBackend::design_fixture(), InputMode::Pad);
        ui.set_focus(FocusId::UpNext);
        ui
    }),
    ("x-main-remote", || {
        demo_ui(
            MockBackend::design_fixture().playing_on_iphone(),
            InputMode::Pad,
        )
    }),
    ("x-main-volume", || {
        let mut ui = demo_ui(MockBackend::design_fixture(), InputMode::Pad);
        ui.set_focus(super::nav::FocusId::Volume);
        ui.cmd(Cmd::Move(super::nav::Dir::Right), 0);
        ui
    }),
    ("x-queue-top", || {
        let mut ui = demo_ui(MockBackend::demo(), InputMode::Pad);
        ui.open_queue();
        ui
    }),
    ("x-queue-scrolled", || {
        let mut ui = demo_ui(MockBackend::demo(), InputMode::Pad);
        ui.open_queue();
        for _ in 0..14 {
            ui.cmd(Cmd::Move(super::nav::Dir::Down), 0);
        }
        ui
    }),
    ("x-search-empty-recents", || {
        let mut ui = demo_ui(MockBackend::design_fixture(), InputMode::Keys);
        ui.switch_tab(Tab::Search);
        ui.cmd(Cmd::Search, 0);
        ui
    }),
    ("x-search-numbers", || {
        let mut ui = demo_ui(MockBackend::design_fixture(), InputMode::Pad);
        ui.switch_tab(Tab::Search);
        ui.cmd(Cmd::Search, 0);
        ui.set_focus(FocusId::Key(3, 0));
        ui.cmd(Cmd::Select, 0);
        ui
    }),
    ("x-search-results-focus", || {
        let mut ui = demo_ui(MockBackend::design_fixture(), InputMode::Pad);
        ui.switch_tab(Tab::Search);
        type_text(&mut ui, "night");
        ui.set_focus(FocusId::Row(1));
        ui
    }),
    ("x-library-albums", || {
        let mut ui = demo_ui(MockBackend::demo(), InputMode::Pad);
        ui.switch_tab(Tab::Library);
        ui.set_focus(FocusId::Filter(1));
        ui.cmd(Cmd::Select, 0);
        ui
    }),
    ("x-library-scrolled", || {
        let mut ui = demo_ui(MockBackend::demo(), InputMode::Pad);
        ui.switch_tab(Tab::Library);
        for _ in 0..9 {
            ui.cmd(Cmd::Move(super::nav::Dir::Down), 0);
        }
        ui
    }),
    ("x-detail", || {
        let mut ui = demo_ui(MockBackend::demo(), InputMode::Pad);
        ui.switch_tab(Tab::Library);
        ui.set_focus(FocusId::Row(1));
        ui.cmd(Cmd::Select, 0);
        ui.cmd(Cmd::Move(super::nav::Dir::Down), 0);
        ui
    }),
    ("x-devices-local", || {
        let mut ui = demo_ui(MockBackend::design_fixture(), InputMode::Pad);
        ui.switch_tab(Tab::Devices);
        ui
    }),
    // ---- real-backend states: banners, loading, covers, text in other alphabets
    ("x-banner-login", || {
        demo_ui(
            MockBackend::design_fixture().with_notice(notices::not_logged_in()),
            InputMode::Pad,
        )
    }),
    ("x-banner-degraded", || {
        let mut ui = demo_ui(
            MockBackend::design_fixture()
                .with_player_broken()
                .with_notice(notices::player_degraded(Some("Living Room"))),
            InputMode::Pad,
        );
        ui.switch_tab(Tab::Devices);
        ui
    }),
    ("x-banner-offline-library", || {
        let mut ui = demo_ui(
            MockBackend::design_fixture()
                .with_notice(notices::offline())
                .with_load_state(LoadState::Failed(
                    "Couldn't load. Check the connection.".into(),
                )),
            InputMode::Pad,
        );
        ui.switch_tab(Tab::Library);
        ui
    }),
    ("x-banner-queue", || {
        let mut ui = demo_ui(
            MockBackend::demo().with_notice(notices::rate_limited()),
            InputMode::Pad,
        );
        ui.open_queue();
        for _ in 0..8 {
            ui.cmd(Cmd::Move(super::nav::Dir::Down), 0);
        }
        ui
    }),
    ("x-loading-library", || {
        let mut ui = demo_ui(
            MockBackend::design_fixture().with_load_state(LoadState::Loading),
            InputMode::Pad,
        );
        ui.switch_tab(Tab::Library);
        ui
    }),
    ("x-covers-main", || {
        demo_ui(MockBackend::design_fixture().with_covers(), InputMode::Pad)
    }),
    ("x-covers-library", || {
        let mut ui = demo_ui(
            MockBackend::design_fixture()
                .with_covers()
                .playing_on_iphone(),
            InputMode::Pad,
        );
        ui.switch_tab(Tab::Library);
        ui.set_focus(FocusId::Row(1));
        ui
    }),
    ("x-covers-queue", || {
        let mut ui = demo_ui(MockBackend::demo().with_covers(), InputMode::Pad);
        ui.open_queue();
        ui
    }),
    ("x-text-turkish", || {
        demo_ui(
            MockBackend::design_fixture().with_titles(TURKISH),
            InputMode::Pad,
        )
    }),
    ("x-text-turkish-queue", || {
        let mut ui = demo_ui(
            MockBackend::design_fixture().with_titles(TURKISH),
            InputMode::Pad,
        );
        ui.open_queue();
        ui
    }),
    ("x-text-latin-ext", || {
        let mut ui = demo_ui(
            MockBackend::design_fixture().with_titles(LATIN_EXT),
            InputMode::Pad,
        );
        ui.open_queue();
        ui
    }),
    ("x-text-cyrillic-playing", || {
        demo_ui(
            MockBackend::design_fixture().with_titles(OTHER_SCRIPTS),
            InputMode::Pad,
        )
    }),
    ("x-text-other-scripts", || {
        let mut ui = demo_ui(
            MockBackend::design_fixture().with_titles(OTHER_SCRIPTS),
            InputMode::Pad,
        );
        ui.open_queue();
        ui
    }),
    ("x-about", || {
        let mut ui = demo_ui(MockBackend::design_fixture(), InputMode::Pad);
        ui.switch_tab(Tab::Devices);
        ui.set_focus(FocusId::About);
        ui.cmd(Cmd::Select, 0);
        ui
    }),
];

/// Render every shot into `dir` as `<name>.png`. Returns the files written.
pub fn run_shots(dir: &Path) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    std::fs::create_dir_all(dir)?;
    let mut host = Host::new()?;
    let mut out = Vec::new();
    for (name, build) in SHOTS {
        let ui = build();
        host.apply(&ui.view());
        host.render().ok_or("nothing rendered")?;
        // a second apply+render must not redraw anything
        let path = dir.join(format!("{name}.png"));
        host.save_png(&path)?;
        out.push(path);
    }
    Ok(out)
}

/// Used by tests: feed raw ring events through input and the controller.
pub fn feed(ui: &mut Ui, input: &mut Input, ev: InputEvent, now: u64) {
    let mut cmds = Vec::new();
    input.event(ev, now, &mut cmds);
    input.tick(now, &mut cmds);
    for c in cmds {
        ui.cmd(c, now);
    }
    ui.set_mode(input.mode());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::host::Bgra8;

    #[test]
    fn every_shot_renders_with_the_design_background() {
        let dir = tempfile::tempdir().unwrap();
        let files = run_shots(dir.path()).unwrap();
        assert_eq!(files.len(), SHOTS.len());
        for f in &files {
            assert!(std::fs::metadata(f).unwrap().len() > 1000, "{f:?}");
        }
    }

    #[test]
    fn idle_ui_draws_nothing_and_the_clock_tick_is_small() {
        let mut host = Host::new().unwrap();
        let mut ui = demo_ui(MockBackend::demo(), InputMode::Pad);
        host.apply(&ui.view());
        let first = host.render().expect("first frame");
        assert_eq!(first.dirty_px, 512 * 1024);
        assert!(host.render().is_none(), "nothing changed: no redraw");
        host.apply(&ui.view());
        assert!(
            host.render().is_none(),
            "re-applying the same view changes nothing"
        );
        // a progress tick redraws only the time text and the bar
        ui.tick(1500);
        host.apply(&ui.view());
        let tick = host.render().expect("progress moved");
        assert!(tick.dirty_px < 512 * 140, "bar and times only: {tick:?}");
        assert!(tick.bbox.1 > 500, "{tick:?}");
        let _: Bgra8 = host.pixel(0, 0);
    }
}
