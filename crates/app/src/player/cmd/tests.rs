//! Argument parsing of the playback commands.

use super::*;

fn args(s: &[&str]) -> Vec<String> {
    s.iter().map(|x| x.to_string()).collect()
}

fn cmd(name: &str, rest: &[&str]) -> Result<Option<Cmd>, String> {
    parse_cmd(name, &parse_opts(&args(rest))?)
}

#[test]
fn device_id_is_stable_and_40_hex() {
    let a = device_id("ViceTunes (GTA VI)");
    assert_eq!(a.len(), 40);
    assert!(a.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(a, device_id("ViceTunes (GTA VI)"));
    assert_ne!(a, device_id("Other"));
}

#[test]
fn playback_commands_parse() {
    assert_eq!(cmd("pause", &[]).unwrap(), Some(Cmd::Pause));
    assert_eq!(cmd("resume", &[]).unwrap(), Some(Cmd::Resume));
    assert_eq!(cmd("next", &[]).unwrap(), Some(Cmd::Next));
    assert_eq!(cmd("prev", &[]).unwrap(), Some(Cmd::Prev));
    assert_eq!(cmd("transfer-here", &[]).unwrap(), Some(Cmd::TransferHere));
    assert_eq!(cmd("seek", &["90.5"]).unwrap(), Some(Cmd::Seek(90_500)));
    assert_eq!(cmd("vol", &["0"]).unwrap(), Some(Cmd::Vol(0)));
    assert_eq!(cmd("vol", &["100"]).unwrap(), Some(Cmd::Vol(100)));
    assert_eq!(cmd("shuffle", &["on"]).unwrap(), Some(Cmd::Shuffle(true)));
    assert_eq!(
        cmd("repeat", &["context"]).unwrap(),
        Some(Cmd::Repeat(RepeatMode::Context))
    );
    assert_eq!(
        cmd(
            "play",
            &["spotify:track:abc", "--context", "spotify:playlist:p"]
        )
        .unwrap(),
        Some(Cmd::Play {
            uri: "spotify:track:abc".into(),
            ctx: Some("spotify:playlist:p".into())
        })
    );
    assert_eq!(
        cmd("queue", &["spotify:track:abc"]).unwrap(),
        Some(Cmd::Queue("spotify:track:abc".into()))
    );
    assert_eq!(cmd("whoami", &[]).unwrap(), None);
}

#[test]
fn bad_arguments_are_rejected_with_a_message() {
    for (name, rest) in [
        ("vol", vec!["101"]),
        ("vol", vec!["-1"]),
        ("vol", vec![]),
        ("seek", vec!["-3"]),
        ("seek", vec!["abc"]),
        ("seek", vec!["nan"]),
        ("shuffle", vec!["maybe"]),
        ("repeat", vec!["all"]),
        ("play", vec![]),
        ("pause", vec!["now"]),
    ] {
        assert!(cmd(name, &rest).is_err(), "{name} {rest:?}");
    }
    assert!(parse_opts(&args(&["--bogus"])).is_err());
    assert!(parse_opts(&args(&["--backend", "mpv"])).is_err());
    assert!(parse_opts(&args(&["--poll", "0"])).is_err());
    assert!(parse_opts(&args(&["--backend"])).is_err());
}

#[test]
fn options_parse() {
    let o = parse_opts(&args(&[
        "--backend",
        "librespot",
        "--poll",
        "2",
        "--discovery",
        "--for",
        "1.5",
    ]))
    .unwrap();
    assert_eq!(o.backend, Some(PlayerBackend::Librespot));
    assert_eq!(o.poll, Some(2));
    assert!(o.discovery);
    assert_eq!(o.run_for, Some(1.5));
}
