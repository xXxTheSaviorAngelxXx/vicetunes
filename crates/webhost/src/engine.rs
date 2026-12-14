//! The engine thread: a single-threaded apartment with a Win32 message loop that owns the WebView2
//! environment, the hidden player view, the login window and its pop-ups.
//!
//! Everything WebView2 happens on this thread; the app talks to it through [`Engine::send`] and the
//! `on_event` callback of the [`Config`](crate::Config).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    BrowserProcessExitedEventHandler, CallDevToolsProtocolMethodCompletedHandler, CoTaskMemPWSTR,
    CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, DownloadStartingEventHandler,
    ExecuteScriptCompletedHandler, GetCookiesCompletedHandler,
    IsDocumentPlayingAudioChangedEventHandler, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    PermissionRequestedEventHandler, ProcessFailedEventHandler, WebMessageReceivedEventHandler,
    WindowCloseRequestedEventHandler,
};
use windows::core::{w, Interface, BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{E_POINTER, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::policy::{self, Scope};
use crate::{Cmd, Config, Event, HostMode, MAX_MESSAGE};

const T_VOLUME: usize = 2;
const T_LOGIN_POLL: usize = 1;
/// The name of the cookie Spotify sets once a person is logged in. Only its existence is checked.
const LOGIN_COOKIE: &str = "sp_dc";
const LOGIN_URL: &str =
    "https://accounts.spotify.com/en/login?continue=https%3A%2F%2Fopen.spotify.com%2F";

thread_local! {
    static INNER: RefCell<Option<Rc<Inner>>> = const { RefCell::new(None) };
}

fn inner() -> Option<Rc<Inner>> {
    INNER.with(|a| a.borrow().clone())
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn cotask_string(p: PWSTR) -> String {
    let g = CoTaskMemPWSTR::from(p);
    unsafe { g.as_ref().as_pcwstr().to_string() }.unwrap_or_default()
}

/// Handle to the engine thread.
pub struct Engine {
    tx: Sender<Cmd>,
    tid: Arc<AtomicU32>,
    join: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(cfg: Config) -> Engine {
        let (tx, rx) = channel();
        let tid = Arc::new(AtomicU32::new(0));
        let tid2 = tid.clone();
        let join = std::thread::Builder::new()
            .name("vicetunes-web".into())
            .spawn(move || {
                let on_event = cfg.on_event.clone();
                // A panic in the engine must not take the music player's UI down with it.
                let r =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(cfg, rx, tid2)));
                if r.is_err() {
                    log::error!("web engine thread panicked");
                    on_event(Event::StartFailed("engine panic".into()));
                }
                on_event(Event::Closed);
            })
            .expect("spawn web engine thread");
        Engine {
            tx,
            tid,
            join: Some(join),
        }
    }

    pub fn send(&self, cmd: Cmd) {
        if self.tx.send(cmd).is_ok() {
            let tid = self.tid.load(Ordering::SeqCst);
            if tid != 0 {
                let _ = unsafe { PostThreadMessageW(tid, WM_APP, WPARAM(0), LPARAM(0)) };
            }
        }
    }

    /// Ask the thread to close the browser (profile saved) and wait for it, at most `max`.
    pub fn shutdown(mut self, max: Duration) {
        self.send(Cmd::Shutdown);
        if let Some(j) = self.join.take() {
            let end = Instant::now() + max;
            while !j.is_finished() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(20));
            }
            if j.is_finished() {
                let _ = j.join();
            } else {
                log::warn!("web engine did not stop in time; the job object ends its processes");
            }
        }
    }
}

struct Win {
    hwnd: HWND,
    ctrl: ICoreWebView2Controller,
}

struct Inner {
    cfg: Config,
    rx: Receiver<Cmd>,
    env: ICoreWebView2Environment,
    host: HWND,
    ctrl: ICoreWebView2Controller,
    wv: ICoreWebView2,
    login: RefCell<Option<Win>>,
    popups: RefCell<Vec<Win>>,
    volume: Cell<u8>,
    applied: Cell<bool>,
    closing: Cell<bool>,
    login_known: Cell<Option<bool>>,
}

fn emit(e: Event) {
    if let Some(i) = inner() {
        (i.cfg.on_event)(e);
    }
}

fn run(cfg: Config, rx: Receiver<Cmd>, tid: Arc<AtomicU32>) {
    let on_event = cfg.on_event.clone();
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok();
        // Create this thread's message queue before anyone posts to it.
        let mut m = MSG::default();
        let _ = PeekMessageW(&mut m, None, WM_USER, WM_USER, PM_NOREMOVE);
    }
    tid.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);

    if !crate::job::kill_children_on_exit() {
        log::debug!("not in a kill-on-close job (the browser still exits with its host)");
    }
    if let Err(e) = std::fs::create_dir_all(&cfg.data_dir) {
        on_event(Event::StartFailed(format!("profile folder: {}", e.kind())));
        return;
    }
    let host = match create_window(
        w!("ViceTunes web host"),
        WS_OVERLAPPED,
        if cfg.mode == HostMode::Offscreen {
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE
        } else {
            WINDOW_EX_STYLE(0)
        },
        0,
        0,
        100,
        100,
    ) {
        Some(h) => h,
        None => {
            on_event(Event::StartFailed("window".into()));
            return;
        }
    };

    // ---- environment ----
    let options = CoreWebView2EnvironmentOptions::default();
    unsafe {
        options.set_additional_browser_arguments(cfg.browser_args.join(" "));
        options.set_are_browser_extensions_enabled(false);
        options.set_allow_single_sign_on_using_os_primary_account(false);
    }
    let options: ICoreWebView2EnvironmentOptions = options.into();
    let user_data = wide(&cfg.data_dir.to_string_lossy());
    let (etx, erx) = channel();
    let started = CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(user_data.as_ptr()),
                &options,
                &handler,
            )
            .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |hr, env| {
            hr?;
            let _ = etx.send(env.ok_or_else(|| windows::core::Error::from(E_POINTER)));
            Ok(())
        }),
    );
    let env = match started
        .map_err(|e| format!("{e:?}"))
        .and_then(|_| erx.recv().map_err(|e| e.to_string()))
        .and_then(|r| r.map_err(|e| format!("{:08x}", e.code().0 as u32)))
    {
        Ok(e) => e,
        Err(msg) => {
            // 0x80070002 / 0x80070003: file or path not found = no runtime installed.
            if msg.contains("80070002") || msg.contains("80070003") || msg.contains("8007007e") {
                on_event(Event::RuntimeMissing);
            } else {
                log::warn!("WebView2 environment failed: {msg}");
                on_event(Event::StartFailed(format!("environment {msg}")));
            }
            return;
        }
    };
    let runtime = unsafe {
        let mut v = PWSTR::null();
        let _ = env.BrowserVersionString(&mut v);
        cotask_string(v)
    };

    // ---- the hidden player view ----
    let (ctx, crx) = channel();
    let env2 = env.clone();
    let made = CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            env2.CreateCoreWebView2Controller(host, &handler)
                .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |hr, c| {
            hr?;
            let _ = ctx.send(c.ok_or_else(|| windows::core::Error::from(E_POINTER)));
            Ok(())
        }),
    );
    let ctrl = match made
        .map_err(|e| format!("{e:?}"))
        .and_then(|_| crx.recv().map_err(|e| e.to_string()))
        .and_then(|r| r.map_err(|e| format!("{:08x}", e.code().0 as u32)))
    {
        Ok(c) => c,
        Err(msg) => {
            on_event(Event::StartFailed(format!("controller {msg}")));
            return;
        }
    };
    let wv = match unsafe { ctrl.CoreWebView2() } {
        Ok(w) => w,
        Err(e) => {
            on_event(Event::StartFailed(format!(
                "webview {:08x}",
                e.code().0 as u32
            )));
            return;
        }
    };
    unsafe {
        let rc = RECT {
            left: 0,
            top: 0,
            right: cfg.viewport.0,
            bottom: cfg.viewport.1,
        };
        let _ = ctrl.SetBounds(rc);
        if let Ok(c3) = ctrl.cast::<ICoreWebView2Controller3>() {
            let _ = c3.SetShouldDetectMonitorScaleChanges(false);
            let _ = c3.SetRasterizationScale(cfg.scale);
        }
        let _ = ctrl.SetIsVisible(cfg.mode != HostMode::Hidden);
        match cfg.mode {
            HostMode::OnScreen => {
                let _ = SetWindowPos(
                    host,
                    None,
                    100,
                    50,
                    cfg.viewport.0 + 16,
                    cfg.viewport.1 + 39,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                let _ = ShowWindow(host, SW_SHOWNOACTIVATE);
            }
            HostMode::Offscreen => {
                let _ = SetWindowPos(
                    host,
                    None,
                    -32000,
                    -32000,
                    cfg.viewport.0,
                    cfg.viewport.1,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                let _ = ShowWindow(host, SW_SHOWNOACTIVATE);
            }
            _ => {}
        }
    }

    let inner_rc = Rc::new(Inner {
        cfg,
        rx,
        env,
        host,
        ctrl,
        wv: wv.clone(),
        login: RefCell::new(None),
        popups: RefCell::new(Vec::new()),
        volume: Cell::new(50),
        applied: Cell::new(false),
        closing: Cell::new(false),
        login_known: Cell::new(None),
    });
    INNER.with(|a| *a.borrow_mut() = Some(inner_rc.clone()));
    inner_rc.configure(&wv, Scope::Player, true);
    inner_rc.set_memory_low(inner_rc.cfg.low_memory);
    if let Err(e) = inner_rc.start_page() {
        emit(Event::StartFailed(e));
    } else {
        emit(Event::Ready { runtime });
    }

    // ---- the loop ----
    let mut msg = MSG::default();
    loop {
        inner_rc.drain();
        if inner_rc.closing.get() {
            break;
        }
        let r = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if r.0 <= 0 {
            break;
        }
        if msg.hwnd.0.is_null() && msg.message == WM_APP {
            continue; // a wake-up: the commands are drained at the top of the loop
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    inner_rc.shutdown();
    INNER.with(|a| *a.borrow_mut() = None);
}

fn create_window(
    title: PCWSTR,
    style: WINDOW_STYLE,
    ex: WINDOW_EX_STYLE,
    x: i32,
    y: i32,
    w_: i32,
    h: i32,
) -> Option<HWND> {
    unsafe {
        let hinst = HINSTANCE(GetModuleHandleW(None).ok()?.0);
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("ViceTunesWebWindow"),
            ..Default::default()
        };
        RegisterClassExW(&class); // already registered on later calls: harmless
        CreateWindowExW(
            ex,
            w!("ViceTunesWebWindow"),
            title,
            style,
            if x == 0 && y == 0 { CW_USEDEFAULT } else { x },
            if x == 0 && y == 0 { CW_USEDEFAULT } else { y },
            w_,
            h,
            None,
            None,
            Some(hinst),
            None,
        )
        .ok()
    }
}

impl Inner {
    // Runs even while the phone UI sleeps. Stop writing once we have found
    // this playback session so a subsequent Windows mixer edit sticks.
    fn refresh_volume(&self) {
        let mut playing = BOOL(0);
        if let Ok(audio) = self.wv.cast::<ICoreWebView2_8>() {
            if unsafe { audio.IsDocumentPlayingAudio(&mut playing) }.is_ok() && !playing.as_bool() {
                self.applied.set(false);
                return;
            }
        }
        if !self.applied.get() {
            match crate::audio::apply(&self.env, self.volume.get()) {
                Ok(found) => self.applied.set(found),
                Err(error) => log::debug!("Local audio session unavailable: {error}"),
            }
        }
    }

    fn drain(self: &Rc<Self>) {
        while let Ok(cmd) = self.rx.try_recv() {
            match cmd {
                Cmd::Navigate(u) => {
                    if policy::navigation_allowed_with(&u, Scope::Player, &self.cfg.extra_hosts) {
                        let u = wide(&u);
                        let _ = unsafe { self.wv.Navigate(PCWSTR(u.as_ptr())) };
                    } else {
                        emit(Event::Blocked {
                            host: policy::host_of(&u).unwrap_or_default(),
                        });
                    }
                }
                Cmd::Reload => {
                    let _ = unsafe { self.wv.Reload() };
                }
                Cmd::Eval { js, reply } => self.eval(&js, reply),
                Cmd::Cdp {
                    method,
                    params,
                    reply,
                } => self.cdp(&method, &params, reply),
                Cmd::OpenLogin => self.open_login(),
                Cmd::CloseLogin => self.close_login(),
                Cmd::CheckLogin => self.check_cookie(),
                Cmd::MemoryLow(low) => self.set_memory_low(low),
                Cmd::Visible(v) => {
                    let _ = unsafe { self.ctrl.SetIsVisible(v) };
                }
                Cmd::LocalVolume(percent) => {
                    self.volume.set(percent);
                    self.applied.set(false);
                    self.refresh_volume();
                    unsafe {
                        SetTimer(Some(self.host), T_VOLUME, 200, None);
                    }
                }
                Cmd::CheckAudio => {
                    if let Ok(w8) = self.wv.cast::<ICoreWebView2_8>() {
                        let mut b = BOOL(0);
                        if unsafe { w8.IsDocumentPlayingAudio(&mut b) }.is_ok() {
                            (self.cfg.on_event)(Event::AudioPlaying(b.as_bool()));
                        }
                    }
                }
                Cmd::Shutdown => self.closing.set(true),
            }
        }
    }

    fn eval(&self, js: &str, reply: Option<Sender<String>>) {
        let w = wide(js);
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |hr, res| {
            if let Some(r) = reply {
                let _ = r.send(if hr.is_ok() { res } else { String::new() });
            }
            Ok(())
        }));
        let _ = unsafe { self.wv.ExecuteScript(PCWSTR(w.as_ptr()), &handler) };
    }

    fn cdp(&self, method: &str, params: &str, reply: Option<Sender<String>>) {
        let m = wide(method);
        let p = wide(params);
        let handler =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |hr, res| {
                if let Some(r) = reply {
                    let _ = r.send(if hr.is_ok() { res } else { String::new() });
                }
                Ok(())
            }));
        let _ = unsafe {
            self.wv
                .CallDevToolsProtocolMethod(PCWSTR(m.as_ptr()), PCWSTR(p.as_ptr()), &handler)
        };
    }

    fn set_memory_low(&self, low: bool) {
        if let Ok(w19) = self.wv.cast::<ICoreWebView2_19>() {
            let level = if low {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
            } else {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
            };
            let _ = unsafe { w19.SetMemoryUsageTargetLevel(level) };
        }
    }

    /// Script, test-page mapping and the first navigation of the hidden view.
    fn start_page(&self) -> Result<(), String> {
        unsafe {
            if !self.cfg.script.is_empty() {
                let s = wide(&self.cfg.script);
                let h = webview2_com::AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(
                    Box::new(|_, _| Ok(())),
                );
                self.wv
                    .AddScriptToExecuteOnDocumentCreated(PCWSTR(s.as_ptr()), &h)
                    .map_err(|e| format!("script {:08x}", e.code().0 as u32))?;
            }
            if let Some((host, dir)) = &self.cfg.virtual_host {
                let wv3 = self
                    .wv
                    .cast::<ICoreWebView2_3>()
                    .map_err(|e| e.to_string())?;
                let h = wide(host);
                let d = wide(&dir.to_string_lossy());
                wv3.SetVirtualHostNameToFolderMapping(
                    PCWSTR(h.as_ptr()),
                    PCWSTR(d.as_ptr()),
                    COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW,
                )
                .map_err(|e| e.to_string())?;
            }
            let u = wide(&self.cfg.start_url);
            self.wv
                .Navigate(PCWSTR(u.as_ptr()))
                .map_err(|e| format!("navigate {:08x}", e.code().0 as u32))
        }
    }

    /// Settings and handlers shared by the player view, the login window and its pop-ups.
    fn configure(self: &Rc<Self>, wv: &ICoreWebView2, scope: Scope, is_player: bool) {
        unsafe {
            if let Ok(s) = wv.Settings() {
                let _ = s.SetAreDefaultScriptDialogsEnabled(true);
                let _ = s.SetIsStatusBarEnabled(false);
                let _ = s.SetAreDevToolsEnabled(false);
                let _ = s.SetAreDefaultContextMenusEnabled(false);
                let _ = s.SetAreHostObjectsAllowed(false);
                let _ = s.SetIsWebMessageEnabled(is_player);
                let _ = s.SetIsZoomControlEnabled(false);
                let _ = s.SetIsBuiltInErrorPageEnabled(false);
                if let Ok(s3) = s.cast::<ICoreWebView2Settings3>() {
                    let _ = s3.SetAreBrowserAcceleratorKeysEnabled(false);
                }
                if let Ok(s4) = s.cast::<ICoreWebView2Settings4>() {
                    let _ = s4.SetIsPasswordAutosaveEnabled(false);
                    let _ = s4.SetIsGeneralAutofillEnabled(false);
                }
                if let Ok(s5) = s.cast::<ICoreWebView2Settings5>() {
                    let _ = s5.SetIsPinchZoomEnabled(false);
                }
                if let Ok(s6) = s.cast::<ICoreWebView2Settings6>() {
                    let _ = s6.SetIsSwipeNavigationEnabled(false);
                }
            }
            let mut token = 0i64;
            // Permissions: everything is refused (microphone, camera, location, notifications,
            // clipboard, sensors, ...). The player needs none of them.
            let _ = wv.add_PermissionRequested(
                &PermissionRequestedEventHandler::create(Box::new(|_, args| {
                    if let Some(args) = args {
                        args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                    }
                    Ok(())
                })),
                &mut token,
            );
            // Downloads never start.
            if let Ok(w4) = wv.cast::<ICoreWebView2_4>() {
                let _ = w4.add_DownloadStarting(
                    &DownloadStartingEventHandler::create(Box::new(|_, args| {
                        if let Some(args) = args {
                            args.SetCancel(true)?;
                            args.SetHandled(true)?;
                        }
                        Ok(())
                    })),
                    &mut token,
                );
            }
            // Top-level navigation: Spotify only (the login window also its login pages and the
            // sign-in pages of Google, Apple and Facebook).
            let me = Rc::downgrade(self);
            let _ = wv.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    let (Some(i), Some(args)) = (me.upgrade(), args) else {
                        return Ok(());
                    };
                    let mut uri = PWSTR::null();
                    args.Uri(&mut uri)?;
                    let uri = cotask_string(uri);
                    if policy::navigation_allowed_with(&uri, scope, &i.cfg.extra_hosts) {
                        if is_player {
                            (i.cfg.on_event)(Event::NavStarted {
                                host: policy::host_of(&uri).unwrap_or_default(),
                            });
                        }
                    } else {
                        args.SetCancel(true)?;
                        (i.cfg.on_event)(Event::Blocked {
                            host: policy::host_of(&uri).unwrap_or_default(),
                        });
                    }
                    Ok(())
                })),
                &mut token,
            );
            if is_player {
                let me = Rc::downgrade(self);
                let _ = wv.add_NavigationCompleted(
                    &NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
                        let (Some(i), Some(args)) = (me.upgrade(), args) else {
                            return Ok(());
                        };
                        let mut ok = BOOL(0);
                        let _ = args.IsSuccess(&mut ok);
                        let mut st = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                        let _ = args.WebErrorStatus(&mut st);
                        let mut src = PWSTR::null();
                        let (mut host, mut path) = (String::new(), String::new());
                        if let Some(s) = sender {
                            if s.Source(&mut src).is_ok() {
                                let u = cotask_string(src);
                                host = policy::host_of(&u).unwrap_or_default();
                                path = policy::path_of(&u);
                            }
                        }
                        (i.cfg.on_event)(Event::NavDone {
                            host,
                            path,
                            ok: ok.as_bool(),
                            error: st.0,
                        });
                        Ok(())
                    })),
                    &mut token,
                );
                let me = Rc::downgrade(self);
                let _ = wv.add_WebMessageReceived(
                    &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                        let (Some(i), Some(args)) = (me.upgrade(), args) else {
                            return Ok(());
                        };
                        let mut src = PWSTR::null();
                        args.Source(&mut src)?;
                        let src = cotask_string(src);
                        let from_player = policy::host_of(&src).is_some_and(|h| {
                            h == "open.spotify.com" || i.cfg.extra_hosts.contains(&h)
                        });
                        if !from_player {
                            return Ok(());
                        }
                        let mut msg = PWSTR::null();
                        if args.TryGetWebMessageAsString(&mut msg).is_ok() {
                            let m = cotask_string(msg);
                            if m.len() <= MAX_MESSAGE {
                                (i.cfg.on_event)(Event::Message(m));
                            }
                        }
                        Ok(())
                    })),
                    &mut token,
                );
                if let Ok(w8) = wv.cast::<ICoreWebView2_8>() {
                    let _ = w8.add_IsDocumentPlayingAudioChanged(
                        &IsDocumentPlayingAudioChangedEventHandler::create(Box::new(
                            |sender, _| {
                                if let Some(w8) =
                                    sender.and_then(|s| s.cast::<ICoreWebView2_8>().ok())
                                {
                                    let mut playing = BOOL(0);
                                    if w8.IsDocumentPlayingAudio(&mut playing).is_ok() {
                                        emit(Event::AudioState(playing.as_bool()));
                                    }
                                }
                                Ok(())
                            },
                        )),
                        &mut token,
                    );
                }
                let _ = wv.add_ProcessFailed(
                    &ProcessFailedEventHandler::create(Box::new(|_, args| {
                        if let Some(args) = args {
                            let mut k = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                            let _ = args.ProcessFailedKind(&mut k);
                            emit(Event::ProcessFailed { kind: k.0 });
                        }
                        Ok(())
                    })),
                    &mut token,
                );
            }
            // New windows. The player never opens any (links to other sites are dropped). In the
            // login window, pop-ups of the sign-in providers are hosted in a second window of the
            // same profile, so `window.opener` keeps working.
            let me = Rc::downgrade(self);
            let _ = wv.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                    let (Some(i), Some(args)) = (me.upgrade(), args) else {
                        return Ok(());
                    };
                    let mut uri = PWSTR::null();
                    args.Uri(&mut uri)?;
                    let uri = cotask_string(uri);
                    if scope == Scope::Login
                        && policy::navigation_allowed_with(&uri, Scope::Login, &[])
                    {
                        i.open_popup(args)
                    } else {
                        args.SetHandled(true)?;
                        (i.cfg.on_event)(Event::Blocked {
                            host: policy::host_of(&uri).unwrap_or_default(),
                        });
                        Ok(())
                    }
                })),
                &mut token,
            );
            let _ = wv.add_WindowCloseRequested(
                &WindowCloseRequestedEventHandler::create(Box::new(|sender, _| {
                    if let (Some(i), Some(sender)) = (inner(), sender) {
                        let hit = i.popups.borrow().iter().find_map(|p| {
                            p.ctrl
                                .CoreWebView2()
                                .ok()
                                .filter(|w| w.as_raw() == sender.as_raw())
                                .map(|_| p.hwnd)
                        });
                        if let Some(h) = hit {
                            let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                        }
                    }
                    Ok(())
                })),
                &mut token,
            );
        }
    }

    // ---- login ----

    fn open_login(self: &Rc<Self>) {
        if let Some(l) = self.login.borrow().as_ref() {
            unsafe {
                let _ = ShowWindow(l.hwnd, SW_SHOW);
                let _ = SetForegroundWindow(l.hwnd);
            }
            return;
        }
        let Some(hwnd) = create_window(
            w!("ViceTunes: log in to Spotify"),
            WS_OVERLAPPEDWINDOW,
            WINDOW_EX_STYLE(0),
            0,
            0,
            560,
            780,
        ) else {
            return;
        };
        let me = self.clone();
        let env = self.env.clone();
        let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |hr, controller| {
                let r: windows::core::Result<()> = (|| unsafe {
                    hr.ok();
                    let controller =
                        controller.ok_or_else(|| windows::core::Error::from(E_POINTER))?;
                    let mut rc = RECT::default();
                    GetClientRect(hwnd, &mut rc)?;
                    controller.SetBounds(rc)?;
                    controller.SetIsVisible(true)?;
                    let wv = controller.CoreWebView2()?;
                    me.configure(&wv, Scope::Login, false);
                    let u = wide(LOGIN_URL);
                    wv.Navigate(PCWSTR(u.as_ptr()))?;
                    *me.login.borrow_mut() = Some(Win {
                        hwnd,
                        ctrl: controller,
                    });
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    let _ = SetForegroundWindow(hwnd);
                    SetTimer(Some(me.host), T_LOGIN_POLL, 1500, None);
                    emit(Event::LoginWindow { open: true });
                    Ok(())
                })();
                if r.is_err() {
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                }
                Ok(())
            },
        ));
        if unsafe { env.CreateCoreWebView2Controller(hwnd, &handler) }.is_err() {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
    }

    fn close_login(&self) {
        let l = self.login.borrow_mut().take();
        if let Some(l) = l {
            unsafe {
                let _ = KillTimer(Some(self.host), T_LOGIN_POLL);
                let _ = l.ctrl.Close();
                let _ = DestroyWindow(l.hwnd);
            }
            // Pop-ups belong to the login window.
            let pops: Vec<Win> = self.popups.borrow_mut().drain(..).collect();
            for p in pops {
                unsafe {
                    let _ = p.ctrl.Close();
                    let _ = DestroyWindow(p.hwnd);
                }
            }
            (self.cfg.on_event)(Event::LoginWindow { open: false });
        }
    }

    fn open_popup(
        self: &Rc<Self>,
        args: ICoreWebView2NewWindowRequestedEventArgs,
    ) -> windows::core::Result<()> {
        let deferral = unsafe { args.GetDeferral()? };
        let Some(hwnd) = create_window(
            w!("ViceTunes: sign in"),
            WS_OVERLAPPEDWINDOW,
            WINDOW_EX_STYLE(0),
            0,
            0,
            520,
            720,
        ) else {
            unsafe { deferral.Complete()? };
            return Ok(());
        };
        let me = self.clone();
        let env = self.env.clone();
        let args2 = args.clone();
        let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |hr, controller| {
                let r: windows::core::Result<()> = (|| unsafe {
                    hr.ok();
                    let controller =
                        controller.ok_or_else(|| windows::core::Error::from(E_POINTER))?;
                    let mut rc = RECT::default();
                    GetClientRect(hwnd, &mut rc)?;
                    controller.SetBounds(rc)?;
                    controller.SetIsVisible(true)?;
                    let wv = controller.CoreWebView2()?;
                    me.configure(&wv, Scope::Login, false);
                    args2.SetNewWindow(&wv)?;
                    args2.SetHandled(true)?;
                    me.popups.borrow_mut().push(Win {
                        hwnd,
                        ctrl: controller,
                    });
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    Ok(())
                })();
                unsafe { deferral.Complete()? };
                r
            },
        ));
        unsafe { env.CreateCoreWebView2Controller(hwnd, &handler) }
    }

    /// Does the login cookie exist? Only the NAMES in the cookie list are looked at.
    fn check_cookie(&self) {
        let Ok(w2) = self.wv.cast::<ICoreWebView2_2>() else {
            return;
        };
        let Ok(cm) = (unsafe { w2.CookieManager() }) else {
            return;
        };
        let uri = wide("https://open.spotify.com/");
        let handler = GetCookiesCompletedHandler::create(Box::new(|hr, list| {
            if hr.is_err() {
                return Ok(());
            }
            let mut found = false;
            if let Some(list) = list {
                unsafe {
                    let mut n = 0u32;
                    list.Count(&mut n)?;
                    for i in 0..n {
                        let c = list.GetValueAtIndex(i)?;
                        let mut name = PWSTR::null();
                        if c.Name(&mut name).is_ok() && cotask_string(name) == LOGIN_COOKIE {
                            found = true;
                        }
                    }
                }
            }
            if let Some(i) = inner() {
                i.login_known.set(Some(found));
                (i.cfg.on_event)(Event::LoginCookie(found));
            }
            Ok(())
        }));
        let _ = unsafe { cm.GetCookies(PCWSTR(uri.as_ptr()), &handler) };
    }

    fn shutdown(&self) {
        self.close_login();
        let exited = Rc::new(Cell::new(false));
        if let Ok(e5) = self.env.cast::<ICoreWebView2Environment5>() {
            let flag = exited.clone();
            let mut token = 0i64;
            let _ = unsafe {
                e5.add_BrowserProcessExited(
                    &BrowserProcessExitedEventHandler::create(Box::new(move |_, _| {
                        flag.set(true);
                        Ok(())
                    })),
                    &mut token,
                )
            };
        }
        unsafe {
            let _ = self.ctrl.Close();
        }
        // Give the browser a moment to flush the profile and exit; the job object is the backstop.
        let end = Instant::now() + Duration::from_millis(2500);
        let mut msg = MSG::default();
        while !exited.get() && Instant::now() < end {
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        unsafe {
            let _ = DestroyWindow(self.host);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if let Some(i) = inner() {
        match msg {
            WM_SIZE => {
                let mut rc = RECT::default();
                let _ = unsafe { GetClientRect(hwnd, &mut rc) };
                if let Some(l) = i.login.borrow().as_ref().filter(|l| l.hwnd == hwnd) {
                    let _ = unsafe { l.ctrl.SetBounds(rc) };
                } else if let Some(p) = i.popups.borrow().iter().find(|p| p.hwnd == hwnd) {
                    let _ = unsafe { p.ctrl.SetBounds(rc) };
                }
                return LRESULT(0);
            }
            WM_TIMER if hwnd == i.host && wparam.0 == T_VOLUME => {
                i.refresh_volume();
                return LRESULT(0);
            }
            WM_TIMER if hwnd == i.host && wparam.0 == T_LOGIN_POLL => {
                i.check_cookie();
                return LRESULT(0);
            }
            WM_CLOSE => {
                let is_login = i.login.borrow().as_ref().is_some_and(|l| l.hwnd == hwnd);
                if is_login {
                    // The person closed the login window.
                    i.close_login();
                    return LRESULT(0);
                }
                let popup = {
                    let mut p = i.popups.borrow_mut();
                    p.iter().position(|p| p.hwnd == hwnd).map(|n| p.remove(n))
                };
                if let Some(p) = popup {
                    let _ = unsafe { p.ctrl.Close() };
                    let _ = unsafe { DestroyWindow(p.hwnd) };
                    return LRESULT(0);
                }
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
