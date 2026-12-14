//! Developer tool: opens a profile in the hidden engine and runs scripts from `probe.js` in the
//! work folder whenever that file changes; the result goes to `probe.out`. `probe.cdp` holds a
//! JSON `{"method":..,"params":..}` for a DevTools call. `probe.quit` ends it.
//!
//!   probe --profile DIR --work DIR [--size 800x1400] [--scale 1.0] [--visible] [--script FILE]
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use webhost::{Cmd, Config, Engine, Event};

fn main() {
    let mut profile = None;
    let mut work = None;
    let mut size = (800, 1400);
    let mut scale = 1.0;
    let mut mode = webhost::HostMode::Hidden;
    let mut script = String::new();
    let mut url = "https://open.spotify.com/".to_string();
    let mut args = Vec::new();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--profile" => profile = it.next(),
            "--work" => work = it.next(),
            "--size" => {
                let v = it.next().unwrap();
                let (w, h) = v.split_once('x').unwrap();
                size = (w.parse().unwrap(), h.parse().unwrap());
            }
            "--scale" => scale = it.next().unwrap().parse().unwrap(),
            "--mode" => {
                mode = match it.next().unwrap().as_str() {
                    "hidden" => webhost::HostMode::Hidden,
                    "unmapped" => webhost::HostMode::Unmapped,
                    "offscreen" => webhost::HostMode::Offscreen,
                    _ => webhost::HostMode::OnScreen,
                }
            }
            "--url" => url = it.next().unwrap(),
            "--arg" => args.push(it.next().unwrap()),
            "--script" => script = std::fs::read_to_string(it.next().unwrap()).unwrap(),
            _ => panic!("unknown option {a}"),
        }
    }
    let work = std::path::PathBuf::from(work.expect("--work"));
    let (etx, erx) = channel::<Event>();
    let etx = std::sync::Mutex::new(etx);
    let engine = Engine::start(Config {
        data_dir: profile.expect("--profile").into(),
        start_url: url,
        viewport: size,
        scale,
        script,
        browser_args: args,
        low_memory: false,
        extra_hosts: vec![],
        virtual_host: None,
        mode,
        on_event: Arc::new(move |e| {
            let _ = etx.lock().unwrap().send(e);
        }),
    });
    let mut last = SystemTime::UNIX_EPOCH;
    let mut last_cdp = SystemTime::UNIX_EPOCH;
    let mut nmsg = 0usize;
    loop {
        while let Ok(e) = erx.try_recv() {
            match &e {
                Event::Message(m) => {
                    nmsg += 1;
                    use std::io::Write;
                    let _ = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(work.join("messages.log"))
                        .and_then(|mut f| writeln!(f, "{m}"));
                }
                other => println!("event: {other:?}"),
            }
            if e == Event::Closed {
                return;
            }
        }
        if work.join("probe.quit").exists() {
            let _ = std::fs::remove_file(work.join("probe.quit"));
            println!("quit ({nmsg} messages)");
            engine.shutdown(Duration::from_secs(5));
            return;
        }
        let p = work.join("probe.js");
        if let Ok(m) = std::fs::metadata(&p).and_then(|m| m.modified()) {
            if m > last {
                last = m;
                let js = std::fs::read_to_string(&p).unwrap_or_default();
                let (tx, rx) = channel();
                engine.send(Cmd::Eval {
                    js,
                    reply: Some(tx),
                });
                let r = rx
                    .recv_timeout(Duration::from_secs(15))
                    .unwrap_or_else(|_| "TIMEOUT".into());
                let _ = std::fs::write(work.join("probe.out"), r);
            }
        }
        let p = work.join("probe.cdp");
        if let Ok(m) = std::fs::metadata(&p).and_then(|m| m.modified()) {
            if m > last_cdp {
                last_cdp = m;
                let txt = std::fs::read_to_string(&p).unwrap_or_default();
                let (method, params) = txt.split_once('\n').unwrap_or((&txt, "{}"));
                let (tx, rx) = channel();
                engine.send(Cmd::Cdp {
                    method: method.trim().into(),
                    params: params.into(),
                    reply: Some(tx),
                });
                let r = rx
                    .recv_timeout(Duration::from_secs(15))
                    .unwrap_or_else(|_| "TIMEOUT".into());
                let _ = std::fs::write(work.join("cdp.out"), r);
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
