//! Invented screens for `--ui-shots` (the pictures for the project page) and for the tests that
//! check every page's wording. Every path and name here is made up; nothing is read from the PC.
//! The pages are reached the way a player reaches them: by feeding the model real events.

use crate::doctor::{Check, Verdict};
use crate::install::{Level, Line};
use crate::mask::Masker;
use crate::wizard::{
    Action, Applied, Candidate, DetailRow, DoctorView, Event, Item, Model, PlanKind, PlanView,
    StatusInfo, Support, Tone, UninstallView, View,
};
use std::path::PathBuf;

const VERSION: &str = "0.9.0";
const APP: &str = "C:\\Users\\Alex\\AppData\\Local\\ViceTunes";

fn cand(dir: &str, name: &str, how: &str, support: Support) -> Candidate {
    Candidate {
        dir: PathBuf::from(dir),
        name: name.into(),
        family: "LarpCity family".into(),
        how: how.into(),
        support,
        installed_here: false,
    }
}

fn status(version: Option<&str>, runners: &[&str]) -> StatusInfo {
    StatusInfo {
        installed_version: version.map(Into::into),
        runners: runners.iter().map(PathBuf::from).collect(),
        record_error: None,
    }
}

fn row(name: &str, place: &str, action: &str, tone: Tone) -> DetailRow {
    DetailRow {
        name: name.into(),
        place: place.into(),
        action: action.into(),
        tone,
    }
}

fn plan(kind: PlanKind) -> PlanView {
    let replace = if kind == PlanKind::Update {
        "Replaces the older ViceTunes copy"
    } else {
        "New"
    };
    PlanView {
        kind,
        summary: vec![
            Item {
                tone: Tone::Plain,
                title: "The ViceTunes app".into(),
                text: format!("3 files are copied to {APP}"),
                fix: String::new(),
            },
            Item {
                tone: Tone::Plain,
                title: "The plugin, for Vodka".into(),
                text: "ViceTunes.asi is added to D:\\Games\\Vodka\\mods".into(),
                fix: String::new(),
            },
            Item {
                tone: Tone::Plain,
                title: "Two Windows settings for your account".into(),
                text: "They tell the game to show ViceTunes on the phone. Uninstall turns them off again.".into(),
                fix: String::new(),
            },
        ],
        details: vec![
            row("vicetunes.exe", &format!("{APP}\\vicetunes.exe"), replace, Tone::Plain),
            row(
                "LICENSES\\ViceTunes-LICENSE.txt",
                &format!("{APP}\\LICENSES\\ViceTunes-LICENSE.txt"),
                replace,
                Tone::Plain,
            ),
            row(
                "LICENSES\\THIRD-PARTY.txt",
                &format!("{APP}\\LICENSES\\THIRD-PARTY.txt"),
                replace,
                Tone::Plain,
            ),
            row("ViceTunes.asi", "D:\\Games\\Vodka\\mods\\ViceTunes.asi", replace, Tone::Plain),
            row(
                "LARP_PHONE_SHM = 1",
                "Windows setting for your account",
                "Will be turned on",
                Tone::Plain,
            ),
            row(
                "LARP_PHONE_LAUNCHER = 1",
                "Windows setting for your account",
                "Will be turned on",
                Tone::Plain,
            ),
        ],
        blockers: vec![],
        problems: vec![],
        changes_something: true,
    }
}

fn done_lines() -> Vec<Line> {
    vec![Line {
        level: Level::Done,
        text: "Added the plugin.".into(),
    }]
}

fn checks() -> Vec<Check> {
    let c = |verdict, title: &str, detail: &str, fix: Option<&str>| Check {
        verdict,
        title: title.into(),
        detail: detail.into(),
        fix: fix.map(Into::into),
    };
    vec![
        c(
            Verdict::Ok,
            "Install record",
            "installed by installer 0.9.0, last changed 2026-12-12 21:40; 1 game folder(s) set up",
            None,
        ),
        c(
            Verdict::Ok,
            "ViceTunes app",
            &format!("{APP}\\vicetunes.exe (9.8 MB)"),
            None,
        ),
        c(
            Verdict::Fail,
            "Plugin in D:\\Games\\Vodka",
            "D:\\Games\\Vodka\\mods\\ViceTunes.asi is missing",
            Some("Choose Repair."),
        ),
        c(
            Verdict::Warn,
            "Setting LARP_PHONE_LAUNCHER",
            "not set, so the phone has no ViceTunes icon",
            Some("Choose Repair, then close and reopen your game launcher."),
        ),
        c(
            Verdict::Info,
            "Running now",
            "ViceTunes is not running. It starts with the game.",
            None,
        ),
    ]
}

/// Every page worth a picture, with the name of its file.
pub fn pages() -> Vec<(&'static str, View)> {
    let mut out: Vec<(&'static str, View)> = Vec::new();
    let new = |s: StatusInfo| {
        let mut m = Model::new("Alex", vec![]).with_version(VERSION);
        m.update(Event::StatusLoaded(s));
        m
    };
    let push = |out: &mut Vec<(&'static str, View)>, name, m: &Model| out.push((name, m.view()));

    let mut m = new(status(None, &[]));
    push(&mut out, "01-welcome", &m);
    let m2 = new(status(Some("0.0.9"), &["D:\\Games\\Vodka"]));
    push(&mut out, "02-welcome-update", &m2);

    m.update(Event::Press(Action::Install));
    push(&mut out, "03-folder-searching", &m);
    let found = vec![
        {
            let mut c = cand(
                "D:\\Games\\Vodka",
                "Vodka",
                "Running right now",
                Support::Works,
            );
            c.installed_here = false;
            c
        },
        cand(
            "F:\\Downloads\\larp-win64",
            "LarpCity",
            "Found on this PC",
            Support::NotYet,
        ),
        cand(
            "D:\\Games\\GIMZZY",
            "GIMZZY",
            "From AmericasLauncher",
            Support::Works,
        ),
    ];
    m.update(Event::Discovered(found.clone()));
    m.update(Event::Select(0));
    push(&mut out, "04-folder", &m);
    m.update(Event::Select(1));
    push(&mut out, "05-folder-not-supported", &m);
    let mut none = new(status(None, &[]));
    none.update(Event::Press(Action::Install));
    none.update(Event::Discovered(vec![]));
    push(&mut out, "06-folder-none-found", &none);

    m.update(Event::Select(0));
    m.update(Event::Press(Action::Continue));
    push(&mut out, "07-review-planning", &m);
    m.update(Event::Planned(Ok(plan(PlanKind::Install))));
    push(&mut out, "08-review", &m);
    m.update(Event::Press(Action::ToggleDetails));
    push(&mut out, "09-review-details", &m);
    m.update(Event::Press(Action::ToggleDetails));

    let mut blocked_plan = plan(PlanKind::Install);
    blocked_plan.blockers = vec![
        "The game is running (vodka.exe from D:\\Games\\Vodka). Close it completely, then try again."
            .into(),
    ];
    let mut b = new(status(None, &[]));
    b.update(Event::Press(Action::Install));
    b.update(Event::Discovered(found));
    b.update(Event::Select(0));
    b.update(Event::Press(Action::Continue));
    b.update(Event::Planned(Ok(blocked_plan)));
    push(&mut out, "10-review-game-running", &b);

    m.update(Event::Press(Action::ConfirmInstall));
    push(&mut out, "11-installing", &m);

    let mut r = new(status(None, &[]));
    r.update(Event::Press(Action::Install));
    r.update(Event::Discovered(vec![cand(
        "D:\\Games\\Vodka",
        "Vodka",
        "Running right now",
        Support::Works,
    )]));
    r.update(Event::Select(0));
    r.update(Event::Press(Action::Continue));
    r.update(Event::Planned(Ok(plan(PlanKind::Install))));
    r.update(Event::Press(Action::ConfirmInstall));
    r.update(Event::Applied(Applied::Blocked(vec![
        "The game is running (vodka.exe from D:\\Games\\Vodka). Close it completely, then try again."
            .into(),
    ])));
    push(&mut out, "12-close-the-game-first", &r);
    r.update(Event::Press(Action::TryAgain));
    r.update(Event::Applied(Applied::Done {
        ok: false,
        lines: vec![
            Line {
                level: Level::Done,
                text: format!("Added app file: {APP}\\vicetunes.exe"),
            },
            Line {
                level: Level::Problem,
                text: "Could not write D:\\Games\\Vodka\\mods\\ViceTunes.asi: access is denied. Another program is probably using it (the game, ViceTunes or your security software). Close it, wait a minute and run this again.".into(),
            },
        ],
    }));
    push(&mut out, "13-something-needs-attention", &r);

    m.update(Event::Applied(Applied::Done {
        ok: true,
        lines: done_lines(),
    }));
    m.update(Event::LoginChecked(false));
    push(&mut out, "14-sign-in", &m);
    m.update(Event::Press(Action::SignIn));
    push(&mut out, "15-sign-in-waiting", &m);
    m.update(Event::LoginFinished(false));
    push(&mut out, "16-sign-in-not-finished", &m);
    m.update(Event::Press(Action::TryAgain));
    m.update(Event::LoginFinished(true));
    push(&mut out, "17-sign-in-done", &m);
    m.update(Event::Press(Action::Continue));
    push(&mut out, "18-done", &m);

    let mut d = new(status(None, &[]));
    d.update(Event::Press(Action::Install));
    d.update(Event::Discovered(vec![cand(
        "F:\\Downloads\\larp-win64",
        "LarpCity",
        "Found on this PC",
        Support::NotYet,
    )]));
    d.update(Event::Select(0));
    d.update(Event::Press(Action::Continue));
    d.update(Event::Planned(Ok(plan(PlanKind::Install))));
    d.update(Event::Press(Action::ConfirmInstall));
    d.update(Event::Applied(Applied::Done {
        ok: true,
        lines: vec![Line {
            level: Level::Warn,
            text: "Your version of LarpCity does not support the ViceTunes phone yet. ViceTunes is set up and harmless, but nothing will show on the phone until you update to a build that has phone support.".into(),
        }],
    }));
    d.update(Event::LoginChecked(false));
    d.update(Event::Press(Action::SkipLogin));
    push(&mut out, "19-done-with-notes", &d);

    let mut s = new(status(Some("0.9.0"), &["D:\\Games\\Vodka"]));
    s.update(Event::Press(Action::CheckSetup));
    push(&mut out, "20-checking", &s);
    let masker = Masker::new("Alex");
    s.update(Event::DoctorDone(DoctorView::from_checks(
        &checks(),
        &masker,
        String::new(),
    )));
    push(&mut out, "21-check-my-setup", &s);

    let mut u = new(status(Some("0.9.0"), &["D:\\Games\\Vodka"]));
    u.update(Event::Press(Action::Uninstall));
    u.update(Event::UninstallPrepared(UninstallView {
        removes: vec![
            "D:\\Games\\Vodka\\mods\\ViceTunes.asi".into(),
            format!("{APP}\\vicetunes.exe"),
            format!("{APP}\\LICENSES\\ViceTunes-LICENSE.txt"),
            format!("{APP}\\LICENSES\\THIRD-PARTY.txt"),
            "The Windows setting LARP_PHONE_SHM".into(),
            "The Windows setting LARP_PHONE_LAUNCHER".into(),
        ],
        data_paths: vec![
            "C:\\Users\\Alex\\AppData\\Roaming\\ViceTunes".into(),
            format!("{APP}\\web"),
        ],
    }));
    push(&mut out, "22-uninstall", &u);
    u.update(Event::SetRemoveData(true));
    push(&mut out, "23-uninstall-remove-login", &u);
    u.update(Event::Press(Action::ConfirmUninstall));
    u.update(Event::Uninstalled(Applied::Done {
        ok: true,
        lines: vec![Line {
            level: Level::Note,
            text: format!("Your Spotify login and settings were kept in {APP}\\web. Uninstall again with \"also remove my data\" to delete them."),
        }],
    }));
    push(&mut out, "24-uninstalled", &u);

    let mut a = new(status(None, &[]));
    a.update(Event::Press(Action::About));
    push(&mut out, "25-about", &a);

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_pages_use_plain_words_and_invented_names_only() {
        let pages = pages();
        assert!(pages.len() >= 25);
        for (name, v) in &pages {
            for t in v.all_text() {
                assert!(
                    !t.contains('\u{2014}') && !t.contains('\u{2013}'),
                    "{name}: {t:?}"
                );
                assert!(!t.to_lowercase().contains("c:\\dev"), "{name}: {t:?}");
            }
        }
        // Every page of the window shows up at least once.
        for p in crate::wizard::Page::ALL {
            assert!(
                pages.iter().any(|(_, v)| v.page == p),
                "{p:?} has no sample"
            );
        }
    }
}
