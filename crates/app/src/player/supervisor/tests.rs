//! Backend switching with fakes: the pure `Selector` and the async `Supervisor` (paused clock).

use super::*;
use crate::state::OurDevice;
use std::collections::VecDeque;
use std::sync::Mutex;

fn s(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn err(kind: FailKind, msg: &str) -> StartError {
    StartError {
        kind,
        message: msg.into(),
    }
}

// ---- Selector -------------------------------------------------------------------------------

#[test]
fn backoff_doubles_and_is_capped() {
    assert_eq!(backoff(FailKind::ServiceUnavailable, 1), s(30));
    assert_eq!(backoff(FailKind::ServiceUnavailable, 2), s(60));
    assert_eq!(backoff(FailKind::ServiceUnavailable, 3), s(120));
    assert_eq!(backoff(FailKind::ServiceUnavailable, 10), s(900));
    assert_eq!(backoff(FailKind::ServiceUnavailable, 1000), s(900)); // no overflow
    assert_eq!(backoff(FailKind::NotPremium, 1), s(600));
    assert_eq!(backoff(FailKind::NotPremium, 9), s(3600));
    assert_eq!(backoff(FailKind::NoCredentials, 9), s(300));
    assert_eq!(backoff(FailKind::Network, 1), s(10));
}

#[test]
fn auto_falls_back_records_why_and_retries_with_backoff() {
    let t0 = Instant::now();
    let mut sel = Selector::new(PlayerBackend::Auto);
    assert_eq!(
        sel.status().active,
        Some(BackendKind::Connect),
        "commands work while librespot starts"
    );
    assert!(sel.should_start(t0));

    let d = sel.failed(&err(FailKind::ServiceUnavailable, "login5: HTTP 503"), t0);
    assert_eq!(d, s(30));
    let st = sel.status();
    assert_eq!(st.active, Some(BackendKind::Connect));
    assert!(st.fallback_reason.as_deref().unwrap().contains("503"));
    assert!(!sel.should_start(t0 + s(29)));
    assert!(sel.should_start(t0 + s(30)));
    assert_eq!(sel.next_wake(), Some(t0 + s(30)));

    // Second failure: twice as long.
    let d = sel.failed(&err(FailKind::ServiceUnavailable, "again"), t0 + s(30));
    assert_eq!(d, s(60));
    assert_eq!(sel.status().attempts, 2);

    // Success clears everything.
    sel.started();
    let st = sel.status();
    assert_eq!(st.active, Some(BackendKind::Librespot));
    assert_eq!(st.fallback_reason, None);
    assert_eq!(st.attempts, 0);
    assert!(!sel.should_start(t0 + s(10_000)));
    assert_eq!(sel.next_wake(), None);

    // Session lost later: back to the fallback, quick first retry for network problems.
    let d = sel.failed(&err(FailKind::Network, "session ended"), t0 + s(500));
    assert_eq!(d, s(10));
    assert_eq!(sel.status().active, Some(BackendKind::Connect));
}

#[test]
fn connect_mode_never_starts_librespot_and_librespot_mode_never_falls_back() {
    let t0 = Instant::now();
    let c = Selector::new(PlayerBackend::Connect);
    assert!(!c.should_start(t0));
    assert!(!c.wants_librespot());
    assert_eq!(c.status().active, Some(BackendKind::Connect));
    assert_eq!(c.next_wake(), None);

    let mut l = Selector::new(PlayerBackend::Librespot);
    assert_eq!(l.status().active, None);
    l.failed(&err(FailKind::NotPremium, "free account"), t0);
    assert_eq!(
        l.status().active,
        None,
        "no silent fallback when librespot was demanded"
    );
    assert!(l.status().fallback_reason.unwrap().contains("Premium"));
    assert!(!l.should_start(t0 + s(599)));
    assert!(l.should_start(t0 + s(600)));
}

// ---- Supervisor -----------------------------------------------------------------------------

struct FakePlayer {
    kind: BackendKind,
    log: Arc<Mutex<Vec<String>>>,
    /// The device `hand_over` moves playback to (None = no other device online).
    device: Option<&'static str>,
}

impl FakePlayer {
    fn new(kind: BackendKind, log: &Arc<Mutex<Vec<String>>>) -> Arc<FakePlayer> {
        Arc::new(FakePlayer {
            kind,
            log: log.clone(),
            device: Some("Desktop app"),
        })
    }
    fn rec(&self, what: &str) -> Result<(), PlayerError> {
        self.log
            .lock()
            .unwrap()
            .push(format!("{}:{what}", self.kind.as_str()));
        Ok(())
    }
}

#[async_trait]
impl Player for FakePlayer {
    fn kind(&self) -> BackendKind {
        self.kind
    }
    async fn play(&self, uri: &str, _: Option<&str>) -> Result<(), PlayerError> {
        self.rec(&format!("play {uri}"))
    }
    async fn pause(&self) -> Result<(), PlayerError> {
        self.rec("pause")
    }
    async fn resume(&self) -> Result<(), PlayerError> {
        self.rec("resume")
    }
    async fn seek(&self, ms: u64) -> Result<(), PlayerError> {
        self.rec(&format!("seek {ms}"))
    }
    async fn next(&self) -> Result<(), PlayerError> {
        self.rec("next")
    }
    async fn prev(&self) -> Result<(), PlayerError> {
        self.rec("prev")
    }
    async fn volume(&self, p: u8) -> Result<(), PlayerError> {
        self.rec(&format!("vol {p}"))
    }
    async fn shuffle(&self, on: bool) -> Result<(), PlayerError> {
        self.rec(&format!("shuffle {on}"))
    }
    async fn repeat(&self, m: RepeatMode) -> Result<(), PlayerError> {
        self.rec(&format!("repeat {}", m.as_str()))
    }
    async fn add_to_queue(&self, u: &str) -> Result<(), PlayerError> {
        self.rec(&format!("queue {u}"))
    }
    async fn transfer_here(&self) -> Result<(), PlayerError> {
        self.rec("transfer")
    }
    async fn hand_over(&self) -> Result<HandOver, PlayerError> {
        self.rec("hand_over")?;
        Ok(self
            .device
            .map_or(HandOver::NoDevice, |d| HandOver::Transferred(d.into())))
    }
}

/// Scripted outcomes; each successful start hands out the sender that ends that session.
struct FakeFactory {
    script: Mutex<VecDeque<Result<(), StartError>>>,
    log: Arc<Mutex<Vec<String>>>,
    starts: Mutex<Vec<Instant>>,
    enders: Mutex<Vec<oneshot::Sender<StartError>>>,
}

impl FakeFactory {
    fn new(script: Vec<Result<(), StartError>>, log: &Arc<Mutex<Vec<String>>>) -> Arc<FakeFactory> {
        Arc::new(FakeFactory {
            script: Mutex::new(script.into()),
            log: log.clone(),
            starts: Mutex::new(Vec::new()),
            enders: Mutex::new(Vec::new()),
        })
    }
    fn starts(&self) -> usize {
        self.starts.lock().unwrap().len()
    }
}

#[async_trait]
impl LibrespotFactory for FakeFactory {
    async fn start(
        &self,
        _hub: Arc<StateHub>,
        _stop: watch::Receiver<bool>,
    ) -> Result<RunningBackend, StartError> {
        self.starts.lock().unwrap().push(Instant::now());
        let next = self
            .script
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Err(err(FailKind::Other, "script exhausted")));
        next.map(|()| {
            let (tx, rx) = oneshot::channel();
            self.enders.lock().unwrap().push(tx);
            RunningBackend {
                player: FakePlayer::new(BackendKind::Librespot, &self.log),
                exited: rx,
            }
        })
    }
}

type Log = Arc<Mutex<Vec<String>>>;
type Setup = (SupervisorHandle, Arc<FakeFactory>, Log, watch::Sender<bool>);

fn setup(mode: PlayerBackend, script: Vec<Result<(), StartError>>) -> Setup {
    setup_with(mode, script, Some("Desktop app"))
}

fn setup_with(
    mode: PlayerBackend,
    script: Vec<Result<(), StartError>>,
    device: Option<&'static str>,
) -> Setup {
    let log = Arc::new(Mutex::new(Vec::new()));
    let factory = FakeFactory::new(script, &log);
    let fallback = Arc::new(FakePlayer {
        kind: BackendKind::Connect,
        log: log.clone(),
        device,
    });
    let hub = StateHub::new(OurDevice {
        id: "id".into(),
        name: "n".into(),
    });
    let (stop_tx, stop_rx) = watch::channel(false);
    let h = Supervisor::spawn(mode, factory.clone(), fallback, hub, stop_rx);
    (h, factory, log, stop_tx)
}

fn last(log: &Arc<Mutex<Vec<String>>>) -> String {
    log.lock().unwrap().last().cloned().unwrap_or_default()
}

#[tokio::test(start_paused = true)]
async fn auto_mode_503_falls_back_then_librespot_recovers() {
    let (h, factory, log, stop) = setup(
        PlayerBackend::Auto,
        vec![
            Err(err(
                FailKind::ServiceUnavailable,
                "login5 503 (librespot#1771)",
            )),
            Ok(()),
        ],
    );
    // First start fails at once; commands go to the Connect player and the reason is recorded.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(factory.starts(), 1);
    h.player.pause().await.unwrap();
    assert_eq!(last(&log), "connect:pause");
    let st = h.status.borrow().clone();
    assert_eq!(st.active, Some(BackendKind::Connect));
    assert!(st.fallback_reason.unwrap().contains("503"));
    assert!(st.retry_at.is_some());
    assert_eq!(h.player.kind(), BackendKind::Connect);

    // Not retried early ...
    tokio::time::sleep(s(25)).await;
    assert_eq!(factory.starts(), 1);
    // ... retried after the backoff, and now librespot takes the commands.
    tokio::time::sleep(s(6)).await;
    assert_eq!(factory.starts(), 2);
    h.player.next().await.unwrap();
    assert_eq!(last(&log), "librespot:next");
    assert_eq!(h.status.borrow().active, Some(BackendKind::Librespot));
    assert_eq!(h.status.borrow().fallback_reason, None);

    // The session dies: back to the fallback with a recorded reason, then another retry.
    let ender = factory.enders.lock().unwrap().pop().unwrap();
    ender.send(err(FailKind::Network, "session ended")).unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    h.player.pause().await.unwrap();
    assert_eq!(last(&log), "connect:pause");
    assert!(h
        .status
        .borrow()
        .fallback_reason
        .clone()
        .unwrap()
        .contains("session ended"));

    stop.send(true).unwrap();
    h.task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn repeated_failures_back_off_exponentially() {
    let (h, factory, _log, stop) = setup(
        PlayerBackend::Auto,
        vec![
            Err(err(FailKind::ServiceUnavailable, "1")),
            Err(err(FailKind::ServiceUnavailable, "2")),
            Err(err(FailKind::ServiceUnavailable, "3")),
        ],
    );
    tokio::time::sleep(s(1)).await;
    assert_eq!(factory.starts(), 1);
    tokio::time::sleep(s(30)).await; // 30 s after the first failure
    assert_eq!(factory.starts(), 2);
    tokio::time::sleep(s(59)).await; // second wait is 60 s
    assert_eq!(factory.starts(), 2);
    tokio::time::sleep(s(2)).await;
    assert_eq!(factory.starts(), 3);
    assert_eq!(h.status.borrow().attempts, 3);
    stop.send(true).unwrap();
    h.task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn librespot_only_mode_reports_unavailable_instead_of_falling_back() {
    let (h, _f, log, stop) = setup(
        PlayerBackend::Librespot,
        vec![Err(err(FailKind::NotPremium, "free account"))],
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    let e = h.player.pause().await.unwrap_err();
    assert!(e.backend_down(), "{e}");
    assert!(log.lock().unwrap().is_empty());
    assert_eq!(h.status.borrow().active, None);
    stop.send(true).unwrap();
    h.task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn connect_only_mode_never_touches_librespot() {
    let (h, factory, log, stop) = setup(PlayerBackend::Connect, vec![Ok(())]);
    tokio::time::sleep(s(3600)).await;
    assert_eq!(factory.starts(), 0);
    h.player.resume().await.unwrap();
    assert_eq!(last(&log), "connect:resume");
    stop.send(true).unwrap();
    h.task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn auto_mode_serves_commands_through_the_fallback_while_librespot_is_starting() {
    // A factory that takes a long time to log in: the fallback is usable meanwhile.
    struct Slow;
    #[async_trait]
    impl LibrespotFactory for Slow {
        async fn start(
            &self,
            _: Arc<StateHub>,
            _: watch::Receiver<bool>,
        ) -> Result<RunningBackend, StartError> {
            tokio::time::sleep(s(20)).await;
            Err(err(FailKind::Rejected, "bad credentials"))
        }
    }
    let log = Arc::new(Mutex::new(Vec::new()));
    let hub = StateHub::new(OurDevice {
        id: "i".into(),
        name: "n".into(),
    });
    let (stop_tx, stop_rx) = watch::channel(false);
    let h = Supervisor::spawn(
        PlayerBackend::Auto,
        Arc::new(Slow),
        FakePlayer::new(BackendKind::Connect, &log),
        hub,
        stop_rx,
    );
    tokio::time::sleep(s(1)).await;
    h.player.pause().await.unwrap();
    assert_eq!(last(&log), "connect:pause");
    stop_tx.send(true).unwrap();
    h.task.await.unwrap();
}

#[test]
fn status_text_mentions_mode_backend_and_reason() {
    let t0 = Instant::now();
    let mut sel = Selector::new(PlayerBackend::Auto);
    sel.failed(&err(FailKind::Rejected, "bad credentials"), t0);
    let text = sel.status().describe(t0);
    assert!(text.contains("connect"), "{text}");
    assert!(text.contains("login rejected"), "{text}");
    assert!(text.contains("retry in 120s"), "{text}");
}

// ---- Degraded librespot (refused audio key): stop, hand over, never skip ---------------------

fn refused() -> StartError {
    err(
        FailKind::KeyRefused,
        "Spotify refused the audio key for this track",
    )
}

#[test]
fn degraded_kinds_are_marked_and_back_off_long() {
    assert!(FailKind::KeyRefused.is_degraded());
    assert!(FailKind::LoadFailures.is_degraded());
    assert!(!FailKind::ServiceUnavailable.is_degraded());
    assert_eq!(
        FailKind::KeyRefused.as_str(),
        "Spotify refused the audio key"
    );
    assert_eq!(backoff(FailKind::KeyRefused, 1), s(900));
    assert_eq!(backoff(FailKind::KeyRefused, 9), s(7200));
    assert_eq!(backoff(FailKind::LoadFailures, 1), s(300));
}

#[test]
fn degraded_status_says_what_happened() {
    let t0 = Instant::now();
    let mut sel = Selector::new(PlayerBackend::Auto);
    sel.failed(&refused(), t0);
    sel.set_note(
        "playback paused here and moved to \"Desktop app\"".into(),
        Some("Desktop app".into()),
    );
    let st = sel.status();
    assert!(st.degraded);
    let text = st.describe(t0);
    assert!(
        text.starts_with("DEGRADED: librespot cannot play"),
        "{text}"
    );
    assert!(text.contains("Spotify refused the audio key"), "{text}");
    assert!(text.contains("moved to \"Desktop app\""), "{text}");
    // A later successful start clears it.
    sel.started();
    assert!(!sel.status().degraded);
    assert_eq!(sel.status().note, None);
}

#[tokio::test(start_paused = true)]
async fn auto_mode_hands_playback_to_the_other_device_when_the_key_is_refused() {
    let (h, factory, log, stop) = setup(PlayerBackend::Auto, vec![Ok(()), Ok(())]);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(h.player.kind(), BackendKind::Librespot);

    let ender = factory.enders.lock().unwrap().pop().unwrap();
    ender.send(refused()).unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Playback was handed to the fallback; nothing was skipped (no next/prev anywhere).
    let entries = log.lock().unwrap().clone();
    assert_eq!(entries, vec!["connect:hand_over".to_string()]);
    let st = h.status.borrow().clone();
    assert!(st.degraded);
    assert_eq!(st.active, Some(BackendKind::Connect));
    assert!(st.fallback_reason.clone().unwrap().contains("audio key"));
    assert!(st.note.clone().unwrap().contains("Desktop app"));
    h.player.pause().await.unwrap();
    assert_eq!(last(&log), "connect:pause");

    // Librespot is tried again only after the long backoff (15 min), and then clears the flag.
    tokio::time::sleep(s(14 * 60)).await;
    assert_eq!(factory.starts(), 1);
    tokio::time::sleep(s(61)).await;
    assert_eq!(factory.starts(), 2);
    assert!(!h.status.borrow().degraded);
    assert_eq!(h.player.kind(), BackendKind::Librespot);

    stop.send(true).unwrap();
    h.task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn auto_mode_without_another_device_just_pauses_and_reports() {
    let (h, factory, log, stop) = setup_with(PlayerBackend::Auto, vec![Ok(())], None);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let ender = factory.enders.lock().unwrap().pop().unwrap();
    ender
        .send(err(
            FailKind::LoadFailures,
            "2 tracks in a row could not be loaded",
        ))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        log.lock().unwrap().clone(),
        vec!["connect:hand_over".to_string()]
    );
    let st = h.status.borrow().clone();
    assert!(st.degraded);
    assert!(st.note.unwrap().contains("no other Spotify device"));
    stop.send(true).unwrap();
    h.task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn librespot_only_mode_pauses_without_a_fallback() {
    let (h, factory, log, stop) = setup(PlayerBackend::Librespot, vec![Ok(())]);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let ender = factory.enders.lock().unwrap().pop().unwrap();
    ender.send(refused()).unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(log.lock().unwrap().is_empty(), "no hand-over, no commands");
    let st = h.status.borrow().clone();
    assert!(st.degraded);
    assert_eq!(st.active, None);
    assert!(st.note.unwrap().contains("librespot-only"));
    assert!(h.player.pause().await.is_err());
    stop.send(true).unwrap();
    h.task.await.unwrap();
}
