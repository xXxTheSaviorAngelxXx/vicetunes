//! Developer/test commands: `login`, `logout`, `whoami`, `playlists`, `search`, `devices`, `now`.
//! They exercise the auth and API layers without any UI.

use crate::api::{Api, ApiError, Playable, PlaybackState, Premium, SearchType};
use crate::auth::{setup, Session};
use crate::config::{self, Config};
use crate::tokenstore::{DpapiFileStore, TokenStore};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

pub const COMMANDS: &[&str] = &[
    "login",
    "logout",
    "whoami",
    "playlists",
    "search",
    "devices",
    "now",
    "connect",
    "play",
    "pause",
    "resume",
    "next",
    "prev",
    "seek",
    "vol",
    "shuffle",
    "repeat",
    "queue",
    "transfer-here",
    "librespot-login",
    "librespot-logout",
    "audio-check",
];

pub const USAGE: &str = "\
COMMANDS (Spotify, M2):
    login [--no-browser]       open the setup page in your browser and log in (once)
    logout                     forget the stored login
    whoami                     show the logged-in account
    playlists                  list your playlists
    search <text> [--limit N]  search tracks, albums, artists, playlists (N per type, default 10)
    devices                    list Spotify Connect devices
    now                        show what is playing

COMMANDS (playback, M3):
    connect [opts]             run as the Connect device and print every state change
    play <uri> [--context <uri>]   play a track/episode (in a context) or an album/playlist/artist
    pause | resume | next | prev
    seek <seconds>             jump within the track
    vol <0-100>                set the volume
    shuffle <on|off>           shuffle on or off
    repeat <off|track|context> repeat mode
    queue <track uri>          add to the queue
    transfer-here              move playback to the ViceTunes device
    librespot-login [--device|--zeroconf|--own-token]   one-time login for the built-in player
    librespot-logout           forget it
    audio-check [--for <s>]    open the audio output and idle (diagnostic)
  options: --backend auto|librespot|connect  --poll <secs>  --discovery  --for <secs>
  One-shot commands drive the active device through the Web API (the running `connect`, the
  phone, the official app); with --backend librespot|auto they start the built-in player instead.";

/// Run a subcommand on a fresh tokio runtime.
pub fn run(args: &[String]) -> ExitCode {
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("error: cannot start the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    match rt.block_on(dispatch(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

pub(crate) fn api_err(e: ApiError) -> String {
    let m = e.to_string();
    if e.needs_login() && !m.contains("vicetunes login") {
        format!("{m}\nrun `vicetunes login`")
    } else {
        m
    }
}

pub(crate) fn cfg_err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub(crate) fn store() -> Result<(std::path::PathBuf, Arc<dyn TokenStore>), String> {
    let dir = config::app_dir().map_err(cfg_err)?;
    let store: Arc<dyn TokenStore> = Arc::new(DpapiFileStore::new(&dir));
    Ok((dir, store))
}

/// Build an API client from the saved Client ID and stored tokens.
pub(crate) fn api() -> Result<(Api, Arc<Session>), String> {
    let (dir, store) = store()?;
    let cfg = Config::load_from(&dir).map_err(cfg_err)?;
    let Some(client_id) = cfg.client_id else {
        return Err("no Client ID saved yet; run `vicetunes login`".into());
    };
    let session = Arc::new(Session::new(&client_id, store));
    Ok((Api::new(session.clone()), session))
}

async fn dispatch(args: &[String]) -> Result<(), String> {
    let cmd = args[0].as_str();
    let rest = &args[1..];
    match cmd {
        "login" => login(rest).await,
        "logout" => logout().await,
        "whoami" => whoami().await,
        "playlists" => playlists().await,
        "search" => search(rest).await,
        "devices" => devices().await,
        "now" => now().await,
        c => crate::player::cmd::run(c, rest).await,
    }
}

async fn login(rest: &[String]) -> Result<(), String> {
    let mut open = true;
    for a in rest {
        match a.as_str() {
            "--no-browser" => open = false,
            other => return Err(format!("unknown option {other}")),
        }
    }
    let (dir, store) = store()?;
    setup::login_interactive(
        setup::SetupOptions::new(dir.clone(), store),
        open,
        Duration::from_secs(15 * 60),
    )
    .await?;
    println!("Logged in. Verifying with Spotify...");
    let (api, _) = api()?;
    let me = api.me().await.map_err(api_err)?;
    println!("Hello, {} ({}).", me.name(), me.id);
    println!("Token file: {}", dir.join("tokens.bin").display());
    Ok(())
}

async fn logout() -> Result<(), String> {
    let (_, store) = store()?;
    store.clear().map_err(|e| e.to_string())?;
    println!("Logged out (token file removed). Your Client ID stays in the config.");
    Ok(())
}

async fn whoami() -> Result<(), String> {
    let (api, _) = api()?;
    let me = api.me().await.map_err(api_err)?;
    println!("Name:     {}", me.name());
    println!("User id:  {}", me.id);
    match me.premium() {
        Premium::Yes => println!("Premium:  yes"),
        Premium::No => println!("Premium:  no (playback needs Premium)"),
        Premium::Unknown => println!(
            "Premium:  unknown (Spotify no longer tells Development Mode apps; playback commands report it)"
        ),
    }
    Ok(())
}

async fn playlists() -> Result<(), String> {
    let (api, _) = api()?;
    let list = api.my_playlists(usize::MAX).await.map_err(api_err)?;
    println!("{} playlists", list.len());
    for p in &list {
        let n = p.track_count().map_or("?".to_string(), |n| n.to_string());
        let owner = p
            .owner
            .as_ref()
            .and_then(|o| o.display_name.as_deref().or(o.id.as_deref()))
            .unwrap_or("?");
        println!("{n:>5} tracks  {}  (by {owner})  [{}]", p.name, p.id);
    }
    Ok(())
}

async fn search(rest: &[String]) -> Result<(), String> {
    let mut limit = 10usize;
    let mut words: Vec<&str> = Vec::new();
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        if a == "--limit" {
            limit = it
                .next()
                .and_then(|v| v.parse().ok())
                .filter(|n| (1..=100).contains(n))
                .ok_or("--limit needs a number from 1 to 100")?;
        } else {
            words.push(a);
        }
    }
    let q = words.join(" ");
    if q.trim().is_empty() {
        return Err("usage: vicetunes search <text> [--limit N]".into());
    }
    let (api, _) = api()?;
    let r = api
        .search(&q, &SearchType::ALL, limit)
        .await
        .map_err(api_err)?;
    if let Some(p) = &r.tracks {
        println!("Tracks ({} total)", p.total);
        for t in p.present() {
            println!(
                "  {} - {}  [{}]",
                t.name,
                t.artist_names(),
                fmt_ms(t.duration_ms)
            );
        }
    }
    if let Some(p) = &r.albums {
        println!("Albums ({} total)", p.total);
        for a in p.present() {
            let by = a.artists.first().map_or("", |x| x.name.as_str());
            println!("  {} - {}", a.name, by);
        }
    }
    if let Some(p) = &r.artists {
        println!("Artists ({} total)", p.total);
        for a in p.present() {
            println!("  {}", a.name);
        }
    }
    if let Some(p) = &r.playlists {
        println!("Playlists ({} total)", p.total);
        for pl in p.present() {
            println!("  {}", pl.name);
        }
    }
    Ok(())
}

async fn devices() -> Result<(), String> {
    let (api, _) = api()?;
    let d = api.devices().await.map_err(api_err)?;
    if d.is_empty() {
        println!("No Spotify devices are online. Start Spotify on a device first.");
    }
    for x in d {
        let vol = x
            .volume_percent
            .map_or(String::new(), |v| format!("  vol {v}%"));
        println!(
            "{} {}  ({}){}{}  [{}]",
            if x.is_active { "*" } else { " " },
            x.name,
            x.kind,
            vol,
            if x.is_restricted { "  restricted" } else { "" },
            x.id.as_deref().unwrap_or("no id"),
        );
    }
    Ok(())
}

pub fn fmt_ms(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

pub fn describe_playing(p: &PlaybackState) -> String {
    let what = match &p.item {
        Some(Playable::Track(t)) => format!(
            "{} - {}  [{} / {}]",
            t.name,
            t.artist_names(),
            fmt_ms(p.progress_ms.unwrap_or(0)),
            fmt_ms(t.duration_ms)
        ),
        Some(Playable::Episode(e)) => format!("{} (episode)", e.name),
        _ => "(nothing loaded)".to_string(),
    };
    let dev = p.device.as_ref().map_or("?", |d| d.name.as_str());
    format!(
        "{} {what}\n  on {dev}, shuffle {}, repeat {}",
        if p.is_playing { "Playing:" } else { "Paused: " },
        if p.shuffle_state { "on" } else { "off" },
        p.repeat_state.as_str()
    )
}

async fn now() -> Result<(), String> {
    let (api, _) = api()?;
    match api.player_state().await.map_err(api_err)? {
        Some(p) => println!("{}", describe_playing(&p)),
        None => println!("Nothing is playing and no device is active."),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_time() {
        assert_eq!(fmt_ms(0), "0:00");
        assert_eq!(fmt_ms(61_500), "1:01");
        assert_eq!(fmt_ms(3_599_000), "59:59");
    }

    #[test]
    fn commands_listed_in_usage() {
        for c in COMMANDS {
            assert!(USAGE.contains(c), "{c}");
        }
    }
}
