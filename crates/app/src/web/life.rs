//! The life of the web engine as the phone sees it: loading, login, offline, crashes. Pure logic
//! with the clock as a parameter, so every rule is unit-tested; `backend` feeds it events and runs
//! the actions it returns.

use std::collections::VecDeque;

/// Retry period while offline.
pub const OFFLINE_RETRY_MS: u64 = 10_000;
/// More than this many crash recoveries within [`CRASH_WINDOW_MS`] and we stop trying.
pub const MAX_RECOVERIES: usize = 3;
pub const CRASH_WINDOW_MS: u64 = 5 * 60_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The browser is starting.
    Starting,
    /// The page is loading or checking the login.
    Loading,
    /// The page is up and nobody is logged in.
    NeedLogin,
    Ready,
    /// The page could not be loaded (retries by itself).
    Offline,
    /// The WebView2 runtime is not installed.
    RuntimeMissing,
    /// Gave up (a short plain reason).
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum In {
    EngineReady,
    RuntimeMissing,
    StartFailed(String),
    /// A navigation of the player page finished. `error` is WebView2's error status.
    NavDone {
        ok: bool,
        error: i32,
    },
    /// Whether the login cookie exists (by name only).
    LoginCookie(bool),
    LoginWindow(bool),
    ProcessFailed {
        kind: i32,
    },
    /// The page script's own view: it sees a "Log in" button instead of the user menu.
    PageLoggedOut(bool),
    Tick,
    /// The player asked to try again (pressed play while it was broken).
    Retry,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Out {
    Reload,
    CheckLogin,
    OpenLogin,
    CloseLogin,
    /// The browser process died: build the engine again.
    RestartEngine,
}

pub struct Life {
    phase: Phase,
    login_open: bool,
    /// First run: no profile before this start. The login window opens by itself, once.
    first_run: bool,
    auto_opened: bool,
    recoveries: VecDeque<u64>,
    offline_retry_at: Option<u64>,
    /// The cookie says logged in but the page shows a login button: how many times in a row.
    contradictions: u8,
}

impl Life {
    pub fn new(first_run: bool) -> Life {
        Life {
            phase: Phase::Starting,
            login_open: false,
            first_run,
            auto_opened: false,
            recoveries: VecDeque::new(),
            offline_retry_at: None,
            contradictions: 0,
        }
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    pub fn login_window_open(&self) -> bool {
        self.login_open
    }

    pub fn ready(&self) -> bool {
        self.phase == Phase::Ready
    }

    fn crash(&mut self, now: u64, out: &mut Vec<Out>, restart: bool) {
        while self
            .recoveries
            .front()
            .is_some_and(|t| now.saturating_sub(*t) > CRASH_WINDOW_MS)
        {
            self.recoveries.pop_front();
        }
        if self.recoveries.len() >= MAX_RECOVERIES {
            self.phase = Phase::Failed("Spotify's page keeps crashing.".into());
            return;
        }
        self.recoveries.push_back(now);
        self.phase = Phase::Loading;
        out.push(if restart {
            Out::RestartEngine
        } else {
            Out::Reload
        });
    }

    /// Feed one event at time `now` (milliseconds on any monotonic clock); returns what to do.
    pub fn on(&mut self, ev: In, now: u64) -> Vec<Out> {
        let mut out = Vec::new();
        match ev {
            In::EngineReady => {
                if self.phase == Phase::Starting {
                    self.phase = Phase::Loading;
                }
            }
            In::RuntimeMissing => self.phase = Phase::RuntimeMissing,
            In::StartFailed(why) => {
                if !matches!(self.phase, Phase::RuntimeMissing) {
                    self.phase = Phase::Failed(why);
                }
            }
            In::NavDone { ok, error } => {
                if matches!(self.phase, Phase::Failed(_) | Phase::RuntimeMissing) {
                    return out;
                }
                if ok {
                    self.offline_retry_at = None;
                    if self.phase == Phase::Offline {
                        self.phase = Phase::Loading;
                    }
                    out.push(Out::CheckLogin);
                } else if error == 12 {
                    // OPERATION_CANCELED: one of our own refused navigations, not a failure.
                } else {
                    self.phase = Phase::Offline;
                    self.offline_retry_at = Some(now + OFFLINE_RETRY_MS);
                }
            }
            In::LoginCookie(found) => {
                if matches!(self.phase, Phase::Failed(_) | Phase::RuntimeMissing) {
                    return out;
                }
                if found {
                    if self.login_open {
                        // The person just logged in: close the window, load the player again.
                        out.push(Out::CloseLogin);
                        out.push(Out::Reload);
                        self.phase = Phase::Loading;
                    } else {
                        self.phase = Phase::Ready;
                    }
                } else if !self.login_open {
                    self.phase = Phase::NeedLogin;
                    if self.first_run && !self.auto_opened {
                        self.auto_opened = true;
                        out.push(Out::OpenLogin);
                    }
                }
            }
            In::LoginWindow(open) => {
                self.login_open = open;
                if !open && self.phase == Phase::NeedLogin {
                    // Closed without logging in: check once more, the cookie may have arrived.
                    out.push(Out::CheckLogin);
                }
            }
            In::PageLoggedOut(out_) => {
                if self.phase == Phase::Ready && out_ {
                    // The cookie exists but the page shows a login button. One report can be a
                    // page still loading; three in a row mean the login is stale.
                    self.contradictions += 1;
                    if self.contradictions >= 3 {
                        self.contradictions = 0;
                        self.phase = Phase::NeedLogin;
                    }
                } else if !out_ {
                    self.contradictions = 0;
                }
            }
            In::ProcessFailed { kind } => match kind {
                0 => self.crash(now, &mut out, true),
                1..=3 => self.crash(now, &mut out, false),
                // GPU, utility, sandbox helper: the runtime restarts these by itself.
                _ => {}
            },
            In::Tick => {
                if self.phase == Phase::Offline {
                    if let Some(at) = self.offline_retry_at {
                        if now >= at {
                            self.offline_retry_at = Some(now + OFFLINE_RETRY_MS);
                            out.push(Out::Reload);
                        }
                    }
                }
            }
            In::Retry => {
                if matches!(self.phase, Phase::Failed(_) | Phase::Offline) {
                    self.recoveries.clear();
                    self.phase = Phase::Loading;
                    out.push(Out::RestartEngine);
                } else if self.phase == Phase::NeedLogin && !self.login_open {
                    out.push(Out::OpenLogin);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready(l: &mut Life) {
        l.on(In::EngineReady, 0);
        assert_eq!(
            l.on(In::NavDone { ok: true, error: 0 }, 1),
            [Out::CheckLogin]
        );
        l.on(In::LoginCookie(true), 2);
        assert_eq!(*l.phase(), Phase::Ready);
    }

    #[test]
    fn normal_start() {
        let mut l = Life::new(false);
        assert_eq!(*l.phase(), Phase::Starting);
        l.on(In::EngineReady, 0);
        assert_eq!(*l.phase(), Phase::Loading);
        ready(&mut Life::new(false));
    }

    #[test]
    fn not_logged_in_opens_login_only_on_first_run_and_only_once() {
        let mut l = Life::new(true);
        l.on(In::EngineReady, 0);
        l.on(In::NavDone { ok: true, error: 0 }, 1);
        assert_eq!(l.on(In::LoginCookie(false), 2), [Out::OpenLogin]);
        assert_eq!(*l.phase(), Phase::NeedLogin);
        l.on(In::LoginWindow(true), 3);
        // the window polls the cookie; still none
        assert!(l.on(In::LoginCookie(false), 4).is_empty());
        l.on(In::LoginWindow(false), 5);
        // later checks never open it by themselves again
        assert!(l.on(In::LoginCookie(false), 6).is_empty());

        let mut later = Life::new(false);
        later.on(In::EngineReady, 0);
        assert!(later.on(In::LoginCookie(false), 1).is_empty());
        assert_eq!(*later.phase(), Phase::NeedLogin);
    }

    #[test]
    fn login_completes_closes_window_and_reloads() {
        let mut l = Life::new(true);
        l.on(In::EngineReady, 0);
        l.on(In::LoginCookie(false), 1);
        l.on(In::LoginWindow(true), 2);
        let out = l.on(In::LoginCookie(true), 3);
        assert_eq!(out, [Out::CloseLogin, Out::Reload]);
        assert_eq!(*l.phase(), Phase::Loading);
        l.on(In::LoginWindow(false), 4);
        assert_eq!(
            l.on(In::NavDone { ok: true, error: 0 }, 5),
            [Out::CheckLogin]
        );
        l.on(In::LoginCookie(true), 6);
        assert!(l.ready());
    }

    #[test]
    fn closing_the_window_without_login_checks_once_more() {
        let mut l = Life::new(false);
        l.on(In::EngineReady, 0);
        l.on(In::LoginCookie(false), 1);
        l.on(In::LoginWindow(true), 2);
        assert_eq!(l.on(In::LoginWindow(false), 3), [Out::CheckLogin]);
    }

    #[test]
    fn offline_retries_every_ten_seconds_and_recovers() {
        let mut l = Life::new(false);
        l.on(In::EngineReady, 0);
        assert!(l
            .on(
                In::NavDone {
                    ok: false,
                    error: 11
                },
                1000
            )
            .is_empty());
        assert_eq!(*l.phase(), Phase::Offline);
        assert!(l.on(In::Tick, 5000).is_empty());
        assert_eq!(l.on(In::Tick, 11_000), [Out::Reload]);
        assert!(l.on(In::Tick, 12_000).is_empty());
        assert_eq!(l.on(In::Tick, 21_000), [Out::Reload]);
        assert_eq!(
            l.on(In::NavDone { ok: true, error: 0 }, 22_000),
            [Out::CheckLogin]
        );
        l.on(In::LoginCookie(true), 22_100);
        assert!(l.ready());
    }

    #[test]
    fn our_own_blocked_navigation_is_not_offline() {
        let mut l = Life::new(false);
        ready(&mut l);
        assert!(l
            .on(
                In::NavDone {
                    ok: false,
                    error: 12
                },
                100
            )
            .is_empty());
        assert!(l.ready());
    }

    #[test]
    fn runtime_missing_is_final() {
        let mut l = Life::new(false);
        l.on(In::RuntimeMissing, 0);
        assert_eq!(*l.phase(), Phase::RuntimeMissing);
        assert!(l.on(In::NavDone { ok: true, error: 0 }, 1).is_empty());
        assert!(l.on(In::LoginCookie(true), 2).is_empty());
        assert_eq!(*l.phase(), Phase::RuntimeMissing);
        assert!(l.on(In::Retry, 3).is_empty());
    }

    #[test]
    fn crashes_recover_with_a_limit() {
        let mut l = Life::new(false);
        ready(&mut l);
        // a render process crash reloads the page
        assert_eq!(l.on(In::ProcessFailed { kind: 1 }, 10_000), [Out::Reload]);
        assert_eq!(*l.phase(), Phase::Loading);
        // a browser crash restarts the engine
        assert_eq!(
            l.on(In::ProcessFailed { kind: 0 }, 20_000),
            [Out::RestartEngine]
        );
        assert_eq!(l.on(In::ProcessFailed { kind: 2 }, 30_000), [Out::Reload]);
        // the fourth within five minutes: give up
        assert!(l.on(In::ProcessFailed { kind: 1 }, 40_000).is_empty());
        assert!(matches!(l.phase(), Phase::Failed(_)));
        // the player presses play: a fresh start
        assert_eq!(l.on(In::Retry, 41_000), [Out::RestartEngine]);
        assert_eq!(*l.phase(), Phase::Loading);
        // GPU and helper process failures are the runtime's business
        assert!(l.on(In::ProcessFailed { kind: 6 }, 42_000).is_empty());
        assert_eq!(*l.phase(), Phase::Loading);
    }

    #[test]
    fn old_crashes_are_forgotten() {
        let mut l = Life::new(false);
        ready(&mut l);
        for i in 0..3 {
            assert_eq!(l.on(In::ProcessFailed { kind: 1 }, i * 1000), [Out::Reload]);
        }
        // six minutes later the slate is clean
        assert_eq!(
            l.on(In::ProcessFailed { kind: 1 }, 6 * 60_000),
            [Out::Reload]
        );
    }

    #[test]
    fn a_stale_cookie_is_noticed_after_three_reports() {
        let mut l = Life::new(false);
        ready(&mut l);
        l.on(In::PageLoggedOut(true), 10);
        l.on(In::PageLoggedOut(true), 11);
        l.on(In::PageLoggedOut(false), 12); // a loading page: the count starts over
        l.on(In::PageLoggedOut(true), 13);
        l.on(In::PageLoggedOut(true), 14);
        assert!(l.ready());
        l.on(In::PageLoggedOut(true), 15);
        assert_eq!(*l.phase(), Phase::NeedLogin);
    }

    #[test]
    fn play_while_logged_out_opens_the_login_window() {
        let mut l = Life::new(false);
        l.on(In::EngineReady, 0);
        l.on(In::LoginCookie(false), 1);
        assert_eq!(l.on(In::Retry, 2), [Out::OpenLogin]);
        l.on(In::LoginWindow(true), 3);
        assert!(l.on(In::Retry, 4).is_empty(), "already open");
    }

    #[test]
    fn start_failure_is_reported() {
        let mut l = Life::new(false);
        l.on(In::StartFailed("profile folder".into()), 0);
        assert_eq!(*l.phase(), Phase::Failed("profile folder".into()));
    }
}
