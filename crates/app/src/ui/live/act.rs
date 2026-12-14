//! Sending the player's presses to Spotify. One task owns the channel, so actions go out in the
//! order they were pressed; volume and seek are merged (only the last value matters), so a held
//! trigger does not queue up thirty requests.
//!
//! The result of an action is never assumed: success changes nothing here (the state hub sees the
//! change through its events and polls), failure becomes a notice.

use super::*;
use crate::player::PlayerError;
use tokio::sync::mpsc::UnboundedReceiver;

/// Where "Play now" on a queue row goes.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Jump {
    /// The row belongs to the playing album or playlist: play it inside that.
    Play { uri: String, ctx: String },
    /// No usable context: play the rest of the queue as a list.
    Tracks(Vec<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Action {
    Cmd {
        cmd: Cmd,
        what: &'static str,
    },
    Transfer {
        id: String,
        is_us: bool,
        name: String,
    },
    Jump(Jump),
    /// Liked Songs from the top: needs the first page of them.
    PlayLiked {
        from: usize,
    },
}

/// Merge runs of volume and seek: of several, only the last is sent.
pub(super) fn coalesce(batch: Vec<Action>) -> Vec<Action> {
    let last_vol = batch.iter().rposition(|a| {
        matches!(
            a,
            Action::Cmd {
                cmd: Cmd::Vol(_),
                ..
            }
        )
    });
    let last_seek = batch.iter().rposition(|a| {
        matches!(
            a,
            Action::Cmd {
                cmd: Cmd::Seek(_),
                ..
            }
        )
    });
    batch
        .into_iter()
        .enumerate()
        .filter(|(i, a)| match a {
            Action::Cmd {
                cmd: Cmd::Vol(_), ..
            } => Some(*i) == last_vol,
            Action::Cmd {
                cmd: Cmd::Seek(_), ..
            } => Some(*i) == last_seek,
            _ => true,
        })
        .map(|(_, a)| a)
        .collect()
}

pub(super) async fn worker(sh: Arc<Shared>, mut rx: UnboundedReceiver<Action>) {
    while let Some(first) = rx.recv().await {
        let mut batch = vec![first];
        while let Ok(a) = rx.try_recv() {
            batch.push(a);
        }
        for a in coalesce(batch) {
            run(&sh, a).await;
        }
    }
}

/// Run one command: the supervisor's player first; when it has nothing (the built-in player is not
/// running) and the command is not about this device, the Web API player drives whatever device is
/// active.
pub(super) async fn dispatch(deps: &Deps, cmd: &Cmd) -> Result<(), PlayerError> {
    match cmd.exec(&*deps.player).await {
        Err(PlayerError::Unavailable { .. }) if !matches!(cmd, Cmd::TransferHere) => {
            cmd.exec(&*deps.remote).await
        }
        r => r,
    }
}

/// Would this command have to make sound on this PC, while the built-in player is known to be
/// unable to? Then it is not sent: Spotify would refuse it again, so say why instead.
fn needs_audio_here(cmd: &Cmd) -> bool {
    matches!(
        cmd,
        Cmd::Play { .. } | Cmd::PlayTracks(_) | Cmd::Resume | Cmd::TransferHere
    )
}

async fn run(sh: &Arc<Shared>, a: Action) {
    let Some(deps) = sh.deps() else {
        // No login yet: the banner already says so.
        sh.bump();
        return;
    };
    let broken_here = {
        let d = sh.lock();
        d.status.as_ref().is_some_and(super::degraded)
    };
    let here = {
        let st = deps.hub.current();
        st.device.is_none() || st.is_ours()
    };
    let block = broken_here && here;
    let degraded_notice = || {
        let moved = sh.lock().status.as_ref().and_then(|s| s.moved_to.clone());
        notices::player_degraded(moved.as_deref())
    };
    match a {
        Action::Cmd { cmd, what } => {
            if block && needs_audio_here(&cmd) {
                sh.notify(degraded_notice());
                return;
            }
            if let Err(e) = dispatch(&deps, &cmd).await {
                clear_local_echo(sh, &cmd);
                sh.fail_player(&e, what);
            }
        }
        Action::Transfer { id, is_us, name } => {
            if is_us {
                if block {
                    sh.notify(degraded_notice());
                    return;
                }
                if let Err(e) = dispatch(&deps, &Cmd::TransferHere).await {
                    sh.fail_player(&e, "Couldn't move playback here");
                }
            } else {
                let play = deps.hub.current().is_playing;
                match deps.api.transfer_playback(&id, play).await {
                    Ok(()) => deps.hub.command_sent(),
                    Err(e) => {
                        let what = if name.is_empty() {
                            "Couldn't switch device".to_string()
                        } else {
                            format!("Couldn't switch to {}", data::short_name(&name, 18))
                        };
                        sh.fail_api(&e, &what);
                    }
                }
            }
            // The device list changes: look again on the next visit.
            sh.lock().devices.fetched = None;
        }
        Action::Jump(j) => {
            let cmds: Vec<Cmd> = match j {
                Jump::Play { uri, ctx } => vec![Cmd::Play {
                    uri,
                    ctx: Some(ctx),
                }],
                Jump::Tracks(uris) => vec![Cmd::PlayTracks(uris)],
            };
            for cmd in cmds {
                if let Err(e) = dispatch(&deps, &cmd).await {
                    sh.fail_player(&e, "Couldn't play that");
                    break;
                }
            }
        }
        Action::PlayLiked { from } => {
            if block {
                sh.notify(degraded_notice());
                return;
            }
            // Play the Liked Songs we already have, or fetch the first page of them.
            let have: Vec<String> = {
                let d = sh.lock();
                d.libs
                    .get(&LibraryTab::Liked)
                    .map(|l| {
                        l.entries
                            .iter()
                            .map(|e| data::track_uri(&e.item.id))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let uris: Vec<String> = if have.len() > from {
                have[from..].to_vec()
            } else {
                match deps.api.liked_tracks_page(from).await {
                    Ok(p) => p
                        .items
                        .iter()
                        .filter_map(|s| s.track.id.as_deref())
                        .map(data::track_uri)
                        .collect(),
                    Err(e) => {
                        sh.fail_api(&e, "Couldn't play Liked Songs");
                        return;
                    }
                }
            };
            let uris: Vec<String> = uris
                .into_iter()
                .take(crate::player::uri::MAX_TRACK_LIST)
                .collect();
            if uris.is_empty() {
                sh.notify(notices::info(
                    "No liked songs yet",
                    "Like a song in Spotify first",
                ));
                return;
            }
            if let Err(e) = dispatch(&deps, &Cmd::PlayTracks(uris)).await {
                sh.fail_player(&e, "Couldn't play that");
            }
        }
    }
}

/// A volume or seek that failed must not keep showing the value that was typed.
fn clear_local_echo(sh: &Arc<Shared>, cmd: &Cmd) {
    let mut d = sh.lock();
    match cmd {
        Cmd::Vol(_) => d.vol = None,
        Cmd::Seek(_) => d.seek = None,
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(cmd: Cmd) -> Action {
        Action::Cmd { cmd, what: "x" }
    }

    #[test]
    fn volume_and_seek_runs_keep_only_the_last() {
        let out = coalesce(vec![
            c(Cmd::Vol(10)),
            c(Cmd::Pause),
            c(Cmd::Vol(20)),
            c(Cmd::Seek(1000)),
            c(Cmd::Vol(30)),
            c(Cmd::Seek(2000)),
            c(Cmd::Next),
        ]);
        assert_eq!(
            out,
            vec![
                c(Cmd::Pause),
                c(Cmd::Vol(30)),
                c(Cmd::Seek(2000)),
                c(Cmd::Next)
            ]
        );
    }
}
