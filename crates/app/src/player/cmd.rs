//! CLI commands for playback: `connect`, `play`, `pause`, `resume`, `next`, `prev`, `seek`, `vol`,
//! `shuffle`, `repeat`, `queue`, `transfer-here`, `librespot-login`, `librespot-logout`,
//! `audio-check`.

use super::connect::{ApiPoller, ConnectPlayer};
use super::supervisor::{BackendStatus, LibrespotFactory, Supervisor};
use super::{BackendKind, Player};
use crate::api::{Api, RepeatMode};
use crate::cli::{api, cfg_err};
use crate::config::{self, Config, PlayerBackend};
use crate::state::{OurDevice, Poller, StateHub};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

/// Stable device id for a device name (Spotify uses 40 hex characters).
pub fn device_id(name: &str) -> String {
    let h = Sha256::digest(name.as_bytes());
    h.iter().take(20).map(|b| format!("{b:02x}")).collect()
}

pub fn our_device(name: &str) -> OurDevice {
    OurDevice {
        id: device_id(name),
        name: name.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Play {
        uri: String,
        ctx: Option<String>,
    },
    /// A loose list of tracks (Liked Songs, an artist's top songs), at most 100.
    PlayTracks(Vec<String>),
    Pause,
    Resume,
    Next,
    Prev,
    Seek(u64),
    Vol(u8),
    Shuffle(bool),
    Repeat(RepeatMode),
    Queue(String),
    TransferHere,
}

impl Cmd {
    pub async fn exec(&self, p: &dyn Player) -> Result<(), super::PlayerError> {
        match self {
            Cmd::Play { uri, ctx } => p.play(uri, ctx.as_deref()).await,
            Cmd::PlayTracks(uris) => p.play_tracks(uris).await,
            Cmd::Pause => p.pause().await,
            Cmd::Resume => p.resume().await,
            Cmd::Next => p.next().await,
            Cmd::Prev => p.prev().await,
            Cmd::Seek(ms) => p.seek(*ms).await,
            Cmd::Vol(v) => p.volume(*v).await,
            Cmd::Shuffle(on) => p.shuffle(*on).await,
            Cmd::Repeat(m) => p.repeat(*m).await,
            Cmd::Queue(u) => p.add_to_queue(u).await,
            Cmd::TransferHere => p.transfer_here().await,
        }
    }
}

#[derive(Debug, Default)]
pub struct Opts {
    pub backend: Option<PlayerBackend>,
    pub poll: Option<u64>,
    pub discovery: bool,
    pub run_for: Option<f64>,
    pub context: Option<String>,
    pub device: bool,
    pub zeroconf: bool,
    pub own_token: bool,
    pub positional: Vec<String>,
}

pub fn parse_opts(rest: &[String]) -> Result<Opts, String> {
    let mut o = Opts::default();
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        let mut val = |name: &str| it.next().cloned().ok_or(format!("{name} needs a value"));
        match a.as_str() {
            "--backend" => {
                o.backend = Some(match val("--backend")?.as_str() {
                    "auto" => PlayerBackend::Auto,
                    "librespot" => PlayerBackend::Librespot,
                    "connect" => PlayerBackend::Connect,
                    x => {
                        return Err(format!(
                            "--backend must be auto, librespot or connect, not {x}"
                        ))
                    }
                })
            }
            "--poll" => {
                o.poll = Some(
                    val("--poll")?
                        .parse::<u64>()
                        .ok()
                        .filter(|n| *n >= 1)
                        .ok_or("--poll needs whole seconds, 1 or more")?,
                )
            }
            "--for" => {
                o.run_for = Some(
                    val("--for")?
                        .parse::<f64>()
                        .ok()
                        .filter(|n| *n >= 0.0)
                        .ok_or("--for needs a number of seconds")?,
                )
            }
            "--context" => o.context = Some(val("--context")?),
            "--discovery" => o.discovery = true,
            "--device" => o.device = true,
            "--zeroconf" => o.zeroconf = true,
            "--own-token" => o.own_token = true,
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            _ => o.positional.push(a.clone()),
        }
    }
    Ok(o)
}

/// Turn a command word plus arguments into a [`Cmd`]; `None` for commands that are not playback commands.
pub fn parse_cmd(name: &str, o: &Opts) -> Result<Option<Cmd>, String> {
    let one = |what: &str| -> Result<&str, String> {
        match o.positional.as_slice() {
            [x] => Ok(x.as_str()),
            _ => Err(format!("usage: vicetunes {name} <{what}>")),
        }
    };
    let none = || -> Result<(), String> {
        if o.positional.is_empty() {
            Ok(())
        } else {
            Err(format!("`{name}` takes no arguments"))
        }
    };
    Ok(Some(match name {
        "play" => Cmd::Play {
            uri: one("spotify uri")?.to_string(),
            ctx: o.context.clone(),
        },
        "pause" => {
            none()?;
            Cmd::Pause
        }
        "resume" => {
            none()?;
            Cmd::Resume
        }
        "next" => {
            none()?;
            Cmd::Next
        }
        "prev" => {
            none()?;
            Cmd::Prev
        }
        "transfer-here" => {
            none()?;
            Cmd::TransferHere
        }
        "seek" => {
            let s: f64 = one("seconds")?
                .parse()
                .ok()
                .filter(|s: &f64| *s >= 0.0 && s.is_finite())
                .ok_or("seek needs a number of seconds, 0 or more")?;
            Cmd::Seek((s * 1000.0).round() as u64)
        }
        "vol" => Cmd::Vol(
            one("0-100")?
                .parse::<u8>()
                .ok()
                .filter(|v| *v <= 100)
                .ok_or("vol needs a number from 0 to 100")?,
        ),
        "shuffle" => Cmd::Shuffle(match one("on|off")? {
            "on" => true,
            "off" => false,
            _ => return Err("shuffle needs on or off".into()),
        }),
        "repeat" => Cmd::Repeat(match one("off|track|context")? {
            "off" => RepeatMode::Off,
            "track" => RepeatMode::Track,
            "context" => RepeatMode::Context,
            _ => return Err("repeat needs off, track or context".into()),
        }),
        "queue" => Cmd::Queue(one("track uri")?.to_string()),
        _ => return Ok(None),
    }))
}

fn ts() -> String {
    vphone_proto::local_timestamp()
}

pub async fn run(cmd: &str, rest: &[String]) -> Result<(), String> {
    let o = parse_opts(rest)?;
    match cmd {
        "connect" => {
            if !o.positional.is_empty() {
                return Err("`connect` takes no arguments".into());
            }
            run_hub(&o, None).await
        }
        "librespot-login" => librespot_login(&o).await,
        "librespot-logout" => librespot_logout().await,
        "audio-check" => audio_check(&o).await,
        other => match parse_cmd(other, &o)? {
            Some(c) => match o.backend {
                // Explicit in-process backend: start it, run the command once, stay up.
                Some(PlayerBackend::Librespot | PlayerBackend::Auto) => run_hub(&o, Some(c)).await,
                _ => one_shot(c).await,
            },
            None => Err(format!("unknown command {other}")),
        },
    }
}

fn load_config() -> Result<(PathBuf, Config), String> {
    let dir = config::app_dir().map_err(cfg_err)?;
    let cfg = Config::load_from(&dir).map_err(cfg_err)?;
    Ok((dir, cfg))
}

/// `pause`, `next`, ... through the Web API: controls whatever device is active.
async fn one_shot(c: Cmd) -> Result<(), String> {
    let (_, cfg) = load_config()?;
    let (api, _) = api()?;
    let api = Arc::new(api);
    let our = our_device(&cfg.player.device_name);
    let hub = StateHub::new(our.clone());
    let player = ConnectPlayer::new(api.clone(), hub.clone());
    c.exec(&player).await.map_err(|e| e.to_string())?;
    println!("{} sent: {c:?}", ts());
    // The Web API lags a little behind the player; show what it says after a moment.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let poller = ApiPoller::new(api, our);
    let started = Instant::now();
    match poller.poll().await {
        Ok(snap) => {
            let received = Instant::now();
            hub.apply_poll(snap, started, received);
            println!("{} now: {}", ts(), hub.current().describe(Instant::now()));
            Ok(())
        }
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(feature = "librespot-backend")]
pub(crate) fn make_factory(
    dir: PathBuf,
    cfg: &config::PlayerSection,
    api: Arc<Api>,
) -> Arc<dyn LibrespotFactory> {
    Arc::new(super::librespot::RealLibrespot {
        dir,
        cfg: cfg.clone(),
        api,
    })
}

#[cfg(not(feature = "librespot-backend"))]
pub(crate) fn make_factory(
    _dir: PathBuf,
    _cfg: &config::PlayerSection,
    _api: Arc<Api>,
) -> Arc<dyn LibrespotFactory> {
    struct Missing;
    #[async_trait::async_trait]
    impl LibrespotFactory for Missing {
        async fn start(
            &self,
            _: Arc<StateHub>,
            _: watch::Receiver<bool>,
        ) -> Result<super::supervisor::RunningBackend, super::supervisor::StartError> {
            Err(super::supervisor::StartError {
                kind: super::supervisor::FailKind::Other,
                message: "this build has no librespot player (built without the `librespot-backend` feature)".into(),
            })
        }
    }
    Arc::new(Missing)
}

/// First few queue entries on one line (names when known, URIs otherwise).
fn queue_line(q: &[crate::state::QueueItem]) -> String {
    if q.is_empty() {
        return "(empty)".into();
    }
    let names: Vec<String> = q
        .iter()
        .take(5)
        .map(|i| i.name.clone().unwrap_or_else(|| i.uri.clone()))
        .collect();
    let more = q.len().saturating_sub(5);
    format!(
        "{} item(s): {}{}",
        q.len(),
        names.join(" | "),
        if more > 0 {
            format!(" | +{more} more")
        } else {
            String::new()
        }
    )
}

/// The long-running part: the state hub, the reconciler, the supervisor and a console printer.
async fn run_hub(o: &Opts, initial: Option<Cmd>) -> Result<(), String> {
    let (dir, mut cfg) = load_config()?;
    if o.discovery {
        cfg.player.discovery = true;
    }
    let mode = o.backend.unwrap_or(cfg.player.backend);
    let interval = Duration::from_secs(o.poll.unwrap_or(cfg.player.poll_interval_secs).max(1));
    let (api, _) = api()?;
    let api = Arc::new(api);
    let our = our_device(&cfg.player.device_name);
    let hub = StateHub::new(our.clone());
    let (stop_tx, stop_rx) = watch::channel(false);

    let poller: Arc<dyn Poller> = Arc::new(ApiPoller::new(api.clone(), our.clone()));
    let reconciler = tokio::spawn(
        hub.clone()
            .run_reconciler(poller, interval, stop_rx.clone()),
    );

    let fallback = Arc::new(ConnectPlayer::new(api.clone(), hub.clone()));
    let factory = make_factory(dir, &cfg.player, api.clone());
    let sup = Supervisor::spawn(mode, factory, fallback, hub.clone(), stop_rx.clone());

    println!(
        "{} vicetunes connect: device \"{}\", backend mode {:?}, poll every {}s. Ctrl+C to stop.",
        ts(),
        our.name,
        mode,
        interval.as_secs()
    );

    // Console printer: one line per state change, one per backend change.
    let printer = {
        let mut st = hub.subscribe();
        let mut status = sup.status.clone();
        let mut stop = stop_rx.clone();
        tokio::spawn(async move {
            println!(
                "{} backend: {}",
                ts(),
                status.borrow().describe(Instant::now())
            );
            let mut last_queue = String::new();
            loop {
                tokio::select! {
                    r = st.changed() => {
                        if r.is_err() { return; }
                        let (line, queue) = {
                            let s = st.borrow_and_update();
                            (s.describe(Instant::now()), queue_line(&s.queue))
                        };
                        println!("{} state: {line}", ts());
                        if queue != last_queue {
                            println!("{} queue: {queue}", ts());
                            last_queue = queue;
                        }
                    }
                    r = status.changed() => {
                        if r.is_err() { return; }
                        let s: BackendStatus = status.borrow_and_update().clone();
                        println!("{} backend: {}", ts(), s.describe(Instant::now()));
                    }
                    _ = stop.changed() => return,
                }
            }
        })
    };

    // An initial command waits until the wanted backend has decided (up or fallen back).
    if let Some(c) = initial {
        let mut status = sup.status.clone();
        let want_librespot = mode != PlayerBackend::Connect;
        let ready = async {
            loop {
                {
                    let s = status.borrow();
                    let decided = s.active == Some(BackendKind::Librespot)
                        || (s.fallback_reason.is_some() && s.active.is_some());
                    if !want_librespot || decided {
                        return;
                    }
                }
                if status.changed().await.is_err() {
                    return;
                }
            }
        };
        if tokio::time::timeout(Duration::from_secs(45), ready)
            .await
            .is_err()
        {
            eprintln!(
                "warning: the player did not come up within 45 s; sending the command anyway"
            );
        }
        match c.exec(&*sup.player).await {
            Ok(()) => println!(
                "{} sent: {c:?} (via {})",
                ts(),
                super::Player::kind(&*sup.player).as_str()
            ),
            Err(e) => eprintln!("error: {e}"),
        }
    }

    let sleep = async {
        match o.run_for {
            Some(s) => tokio::time::sleep(Duration::from_secs_f64(s)).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => println!("{} Ctrl+C: shutting down ...", ts()),
        _ = sleep => println!("{} --for elapsed: shutting down ...", ts()),
    }
    let _ = stop_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(10), sup.task).await;
    let _ = tokio::time::timeout(Duration::from_secs(2), reconciler).await;
    printer.abort();
    println!("{} bye", ts());
    Ok(())
}

#[cfg(feature = "librespot-backend")]
async fn librespot_login(o: &Opts) -> Result<(), String> {
    use super::login::{login, LoginMethod};
    let (dir, cfg) = load_config()?;
    let our = our_device(&cfg.player.device_name);
    let method = if o.own_token {
        let (_, session) = api()?;
        let cid = cfg
            .client_id
            .clone()
            .ok_or("no Client ID saved yet; run `vicetunes login`")?;
        let token = session
            .access_token()
            .await
            .map_err(|e| crate::cli::api_err(e.into()))?;
        LoginMethod::OwnToken {
            access_token: token,
            client_id: cid,
        }
    } else if o.zeroconf {
        LoginMethod::Zeroconf
    } else if o.device {
        LoginMethod::Device
    } else {
        LoginMethod::Browser
    };
    let user = login(&dir, method, &our.id, &our.name).await?;
    println!(
        "Logged librespot in as {user}. Stored (encrypted) in {}",
        super::login::LoginStore::new(&dir).path().display()
    );
    println!("Now run `vicetunes connect`.");
    Ok(())
}

#[cfg(not(feature = "librespot-backend"))]
async fn librespot_login(_: &Opts) -> Result<(), String> {
    Err("this build has no librespot player".into())
}

#[cfg(feature = "librespot-backend")]
async fn librespot_logout() -> Result<(), String> {
    let (dir, _) = load_config()?;
    super::login::LoginStore::new(&dir).clear()?;
    println!("Forgot the stored librespot login.");
    Ok(())
}

#[cfg(not(feature = "librespot-backend"))]
async fn librespot_logout() -> Result<(), String> {
    Err("this build has no librespot player".into())
}

/// Open the audio output the way the player does and idle: checks the device and lets the idle
/// CPU and memory cost be measured without a Spotify login.
#[cfg(feature = "librespot-backend")]
async fn audio_check(o: &Opts) -> Result<(), String> {
    super::librespot::audio_check(o.run_for.unwrap_or(10.0)).await
}

#[cfg(not(feature = "librespot-backend"))]
async fn audio_check(_: &Opts) -> Result<(), String> {
    Err("this build has no librespot player".into())
}

#[cfg(test)]
mod tests;
