# Building and running ViceTunes

The repo proves the shared-memory path: an app draws a test pattern onto the phone frame and logs
every input event, and a "fake phone" window stands in for the game. The contract between the two is
`docs/protocol.md` (VPhone Screen Protocol v1). M2 adds the Spotify login and Web API layer, driven by
CLI test commands (see "Spotify login" below).

## Toolchain

- Windows 10 or 11, x64.
- Rust stable (1.95 or newer, required by Slint 1.19) with the `x86_64-pc-windows-msvc` target. `rust-toolchain.toml` pins
  the channel to `stable` and asks for `rustfmt` and `clippy`.
- Visual Studio Build Tools (the "Desktop development with C++" workload) for the MSVC linker.
- No other system software. All crates come from crates.io.

```
cargo build --release          # target\release\vicetunes.exe, target\release\phone-viewer.exe
cargo test                     # unit tests + integration tests on real file mappings
cargo clippy --all-targets     # no warnings expected
```

A running `vicetunes.exe` locks its file, so `cargo build --release` fails with "Access is denied"
while one is running from `target\release`. Stop it, or build elsewhere with
`$env:CARGO_TARGET_DIR = "C:\some\other\dir"` (the self test script honours that variable).

## Layout

| Path | What |
| --- | --- |
| `crates/vphone-proto` | Library: protocol constants, `#[repr(C)]` layouts with compile-time asserts, typed events, pad button and axis enums, seqlock and ring logic (pure, unit-tested), the runner-side raw-mode and routing rules, owner takeover judging, Windows file-mapping wrappers, tiny drawing helpers. |
| `crates/app` | `vicetunes.exe`. The phone UI (M4: `ui`, with `ui::live` = the real backend, M5). `--test-pattern`, the Spotify login and Web API layer (M2: `config`, `auth`, `tokenstore`, `api`, `cli`) and playback (M3: `state` = the one `PlaybackState`, `player` = `Player` trait, `ConnectPlayer`, `LibrespotPlayer`, backend supervisor, playback CLI). |
| `tools/phone-viewer` | `phone-viewer.exe`: the fake phone (runner role) and a headless `--selftest`. |
| `scripts/m0-selftest.ps1` | Starts the app, runs the self test, stops the app. |

Roles: the **app** creates `Local\GTA6_VPhone_Input` first, then `Local\GTA6_VPhone_FB`, writes
frames and reads input. The **runner** (the game, or `phone-viewer`) only opens them. See
`docs/protocol.md`.

## Run the test pattern with the fake phone

Both programs must run in the same Windows session and at the same integrity level (both normal,
or both elevated), otherwise opening a mapping can fail with access denied.

```
target\release\vicetunes.exe --test-pattern
target\release\phone-viewer.exe          # in a second terminal; start order does not matter
```

If the viewer starts first it shows "WAITING FOR APP" and retries every second.

### `vicetunes --test-pattern`

Creates the mappings, sets `app_flags` bit 0 (wants raw input), bit 1 (active) and bit 2
(`APP_AT_TOP_LEVEL`), and draws a 512x1024 frame:

- colour bars, a 16 px grid (brighter every 64 px), a grey ramp and a gamma check (a 1 px
  black/white checker next to solid 188: they match if colours are not gamma-shifted),
- corner markers TL red, TR green, BL blue, BR yellow, flush with the corners, plus a 2 px white
  border, so cropping and orientation are obvious,
- a bar moving at 10 Hz (this is the only reason it publishes when idle),
- the frame `seq`, the pid, `host_flags`, `app_flags`, which screen it is on, the last touch (a
  crosshair coloured by finger slot), the hover position, the **gamepad state** (held buttons by
  short name, both sticks as received with Y up positive, both triggers) and the last 8 events.

It publishes only when something changed (at most about 60 frames per second).

**Top-level back demo.** The pattern pretends to have a sub-screen. Enter or pad A opens it and
clears `APP_AT_TOP_LEVEL`; Escape, Backspace or pad B goes back and sets it again. At top level a
back input is also passed to the game (it closes the phone); in the sub-screen the runner keeps it
from the game and the app handles it. Each switch is logged as
`APP_FLAGS 0x07 -> 0x03 (screen Sub, top_level=false)`.

Options: `--instance <name>` (append `_<name>` to the object names), `--log-file <path>`,
`--duration <secs>` (exit gracefully after that long), `--force` (take over a live writer). Ctrl+C
exits gracefully and clears `app_flags` bit 1.

Start-up refuses to run (exit code 3, "phone in use") if the owner mutex
`Local\GTA6_VPhone_Owner` is held by another process, if the frame mapping belongs to another live v1
process, or if it belongs to a v0 app whose `seq` is still advancing. A dead v1 writer is taken over
at once, and a v0 mapping whose `seq` stays still for 2 seconds is taken over after that wait
(protocol 7.2); the log says so. A restart attaches to the existing frame mapping and continues `seq`
(protocol 2.5), and drops events queued before the restart (protocol 3.5).

**What it logs.** Every input event goes to stdout and is appended to
`%LOCALAPPDATA%\ViceTunes\m0-input.log`, one line each:

```
2026-12-11 15:08:25.558 EVT kind=2 KEY_DOWN id=4 [A] x=0.000 y=0.000 (host_flags=0x07)
2026-12-11 15:08:26.101 EVT kind=6 PAD_BUTTON_DOWN id=12 [A] x=0.000 y=0.000 (host_flags=0x07)
2026-12-11 15:08:26.350 EVT kind=8 PAD_AXIS id=1 [LeftY] x=0.640 y=0.000 (host_flags=0x07)
2026-12-11 15:08:25.517 HOST_FLAGS 0x00 -> 0x07
2026-12-11 15:09:03.206 STOP seq=408
```

`id` is the raw value; the bracket is the decoded key, pad button, pad axis or text character.
`host_flags=` is the value at the time of the event. Other messages (mapping created, attached to an
existing mapping, errors) go to stdout through `log`; set `RUST_LOG=debug` for more.

### `phone-viewer`

A window showing the frame at 1:1 (`--scale 0.5` to `2` for other sizes, nearest neighbour). It
polls the frame mapping at about 60 Hz with the v1 seqlock read, and shows "WAITING FOR APP" until
the mappings exist. It plays the runner role of protocol section 4:

- **Raw mode** is active when the app has `app_flags` bit 0 set, the app frame is shown (the app has
  bit 1 set and a frame) and the writer process is alive (checked once per second). The viewer
  writes `host_flags` (bit 0 phone up, bit 1 app shown, bit 2 raw mode) every tick, and sends kind 10
  and stops forwarding when raw mode ends.
- **Outside raw mode** only touch goes to the ring and nothing is blocked from the game.
- **In raw mode** keys, hover, wheel, text, pad buttons and axes go to the ring, and are *blocked
  from the game*; Escape, Backspace, pad B and the right mouse button are also *passed to the game*
  while the app has `APP_AT_TOP_LEVEL` set. A release gets the decision its press got.

The viewer has no game to block, so it reports what the runner would do. The title bar shows `seq`,
frames per second, the writer pid (`(dead)` if the process has exited), and in raw mode `raw` (plus
`top` while the app is at its top level) and the number of inputs blocked from and passed to the
game. Back inputs are logged at info level, everything else at debug level:

```
2026-12-11 16:05:53.110 INFO  GAME key Escape: BLOCKED from game (raw mode, app below top level)
2026-12-11 16:05:53.176 INFO  GAME key Escape: passed to game (raw mode, app at top level)
```

| Input | What is sent |
| --- | --- |
| Left mouse button over the window | kind 0 on press and while dragging, kind 1 on release, slot 0, coordinates 0..1 (released too if the cursor leaves). Always. |
| Mouse move, no button | kind 4 (hover), raw mode only. Moves are coalesced to one per tick (about 60 per second). |
| Wheel | kind 5, positive = up, raw mode only. |
| Keyboard | kind 2/3 with the USB HID usage code of the physical key (US layout), raw mode only, every key. Key repeat is not sent. Typed characters also go as kind 9 text. |
| Gamepad (gilrs, XInput) | Raw mode only, and only while the window has focus. Buttons as kinds 6 and 7 with the XInput bit indices of protocol 3.2. Sticks and triggers as kind 8 after the XInput standard dead zones (left 7849, right 8689, trigger 30), Y up positive, an event only when the value moved by 0.02 or more and exactly 0 when centred. `--no-gamepad` turns gilrs off. |
| Window loses focus | kind 10 (focus lost); held keys and a held button are released. |
| Right click | Never a ring event. Only its fate is decided: passed to the game at top level, swallowed otherwise (logged at info level). |

If the ring is full the event is dropped, like the real runner does, and a warning is logged.
`-v` (or `RUST_LOG=debug`) logs every event the viewer sends:

```
2026-12-11 15:11:08.427 DEBUG send kind=0 TOUCH_MOVE id=0 x=0.250 y=0.250
```

### Self test without a display

```
powershell -ExecutionPolicy Bypass -File scripts\m0-selftest.ps1
```

(add `-TargetDir <dir>` to use binaries from another cargo target directory; `-Release:$false` for
debug builds) or by hand:

```
target\release\vicetunes.exe --test-pattern --instance t1 --log-file %TEMP%\t1.log --duration 60
target\release\phone-viewer.exe --selftest --instance t1 --app-log %TEMP%\t1.log
```

`--selftest` is a headless runner. It uses the same gate as the window, so it exercises the same
rules. It opens both mappings, checks the header (magic, version 1, 512x1024, stride 0, flags
including `APP_AT_TOP_LEVEL`, live writer pid), the pixel buffer size, the corner marker colours, the
white border at the first and last pixel, alpha 255 everywhere, that `seq` advances while idle and
that a touch event produces the crosshair in a later frame. Then:

- it injects one event of every kind in raw mode and checks that the app log shows each, in order,
  and that a burst of 70 events is limited to 63 by the ring;
- **raw-mode gating:** with the app frame not shown it checks that only touch is routed to the ring and
  nothing is blocked, and that the app log shows the touch but none of the keys, hover, wheel, pad or
  text events and shows kind 10 when raw mode ended; with raw mode on again it checks that every one of
  them reaches the app log and is blocked from the game; with a dead writer it checks that raw mode
  ends, kind 10 arrives and `host_flags` is 0x03;
- **top-level back rule:** at top level Escape, Backspace, pad B and the right mouse button are passed
  to the game; after Enter opens the pattern's sub-screen (the app clears `APP_AT_TOP_LEVEL`) they are
  blocked from the game, the app handles them and returns to top level, a release keeps the decision
  of its press, and the app log shows the matching `APP_FLAGS` lines.

It prints `PASS`/`FAIL` per check and exits 0 or 1.

## Spotify login and API commands (M2)

No UI yet: these commands exercise the login and the Web API layer. Spotify Premium and your own
Spotify developer app are required; the full walk-through, scopes and limits are in
[spotify-setup.md](spotify-setup.md).

```
target\release\vicetunes.exe login        # opens http://127.0.0.1:43821/ in your browser; once
target\release\vicetunes.exe whoami
target\release\vicetunes.exe playlists
target\release\vicetunes.exe search "vice city" [--limit 25]
target\release\vicetunes.exe devices
target\release\vicetunes.exe now
target\release\vicetunes.exe logout       # forget the stored login
```

`login` accepts `--no-browser` (print the address only). It waits up to 15 minutes, then stops.
With the default settings the app directory is `%APPDATA%\ViceTunes\` (`config.toml` holds the Client
ID and player settings, `tokens.bin` the DPAPI-encrypted login). Set `VICETUNES_HOME=<dir>` to use
another directory, for example `VICETUNES_HOME=%TEMP%\vt-test` for a throwaway login.
`RUST_LOG=debug` shows retries and rate-limit waits.

The setup page binds to `127.0.0.1:43821` only, and the redirect URI registered in your Spotify app
must be exactly `http://127.0.0.1:43821/callback`.

## Playback and Spotify Connect (M3)

No UI yet: `connect` runs ViceTunes as a Spotify Connect device and prints every playback state
change; the other commands send one command and print what Spotify reports a moment later.

```
target\release\vicetunes.exe librespot-login     # once: log the built-in player in (browser)
target\release\vicetunes.exe connect             # device "ViceTunes (GTA VI)"; Ctrl+C stops it cleanly
target\release\vicetunes.exe play spotify:album:<id>
target\release\vicetunes.exe play spotify:track:<id> --context spotify:playlist:<id>
target\release\vicetunes.exe pause | resume | next | prev
target\release\vicetunes.exe seek 90 | vol 40 | shuffle on | repeat context | queue spotify:track:<id>
target\release\vicetunes.exe transfer-here       # move playback to the ViceTunes device
```

Options: `--backend auto|librespot|connect` (default from `[player] backend` in `config.toml`, initially `librespot`),
`--poll <secs>` (Web API reconcile interval, default 5), `--discovery` (also announce on the LAN with
mDNS; off by default because Windows may show a firewall prompt), `--for <secs>` (stop after that
long, for scripts). One-shot commands (`pause`, `next`, ...) drive the *active* device through the
Web API, so they work against a running `connect`, the phone or the official app; with
`--backend librespot|auto` they start the built-in player themselves and stay running.

`config.toml`, section `[player]`: `backend`, `device_name` (default `ViceTunes (GTA VI)`),
`audio_device` (rodio output device name, default the system one), `discovery`, `initial_volume`,
`poll_interval_secs`. `vicetunes audio-check [--for 10]` opens the audio output without logging in
(also useful to measure idle cost). The librespot login is stored in
`%APPDATA%\ViceTunes\librespot-creds.bin`, DPAPI-encrypted like the Web API tokens.

The librespot player is the default feature `librespot-backend`. `cargo build --no-default-features`
builds a Web-API-only binary (ConnectPlayer) in a fraction of the time.

## The phone app (M4/M5): your Spotify on the in-game phone

```
target\release\vicetunes.exe                 # the phone app, on the real shared-memory names
target\release\vicetunes.exe --force         # take over a live writer (e.g. a leftover demo)
target\release\vicetunes.exe --backend connect   # never start the built-in player (see below)
```

With no mode option `vicetunes.exe` is the phone app. It draws the UI on the phone frame, reads the
phone's input, and shows and controls your real Spotify: playlists, albums, Liked Songs, search,
queue, devices, volume, seek, shuffle, repeat, "Play here". Prerequisites, once: a Client ID in
`config.toml` and `vicetunes login` (see [spotify-setup.md](spotify-setup.md)), and for audio on
this PC `vicetunes librespot-login`. Options: `--backend auto|librespot|connect` (default from
`config.toml`, initially `librespot`: audio is played by ViceTunes itself and shows up as the
Spotify device "ViceTunes (GTA VI)"; `connect` only controls other devices and never registers
this PC), `--instance NAME` (separate object names, for tests next to a running app),
`--duration SECS`, `--log-file PATH`, `--force`. `--ui-demo` is unchanged (fake data).

How it behaves:

- **Playback does not depend on the UI.** The player, the Web API poller and the state hub run on
  background threads. Closing the app on the phone, putting the phone away, or the game hiding the
  frame only stops drawing and slows polling; the music keeps playing. Quit with Ctrl+C or by
  closing the process.
- **The UI never waits for the network.** It reads snapshots; presses go to a worker. The screen
  shows what Spotify reports a moment later, never what we hoped a press did.
- **Polling is calm.** The Web API is polled every 5 s while the phone is shown (the hub also
  reacts to the player's own events); when the frame is hidden the interval is stretched 3x, and
  after failures it backs off up to 16x. Library pages are fetched lazily (50 per request, 200
  playlists / 200 albums / 500 liked songs / 500 tracks per collection at most) and kept for 5 minutes.
- **Album art** is fetched over HTTPS only (max 4 MB, max 2048 px, 3 downloads at once), resized
  to 160 px (lists) and 340 px (Now Playing), and kept in an LRU cache (200 small, 2 large). A
  placeholder gradient shows until a cover arrives, and when it cannot be loaded.
- **Recent searches** (last 10) are stored in `%APPDATA%\ViceTunes\recent-searches.json`.

Messages at the bottom of the screen (a banner never takes focus; B still works):

| Banner | Meaning and fix |
| --- | --- |
| Setup needed / No Client ID | `config.toml` has no Client ID. See spotify-setup.md. |
| Not logged in | Run `vicetunes login`. |
| Login expired | Spotify rejected the stored login. Run `vicetunes login` again. |
| You're offline | No connection. It retries by itself. |
| Spotify is busy | Rate limited; it waits and retries. |
| Premium needed | Playback control needs Spotify Premium. |
| No active device | Nothing is playing anywhere. Pick a device on the Devices tab. |
| Player can't stream | librespot is degraded: Spotify refused the audio key (or tracks keep failing). "Play here" is hidden and nothing claims to play on this PC. The detail line names the device playback moved to, if any. |
| Player is off | The built-in player could not start (no librespot login, no audio output, ...). Other devices still work. |

**Text and scripts.** The fonts embedded in the UI cover Latin (including Latin Extended-A:
Turkish ş ğ ı İ ö ü ç, Polish, Czech, Hungarian, Romanian, ...), Greek and Cyrillic. Titles in
other scripts (Chinese, Japanese, Korean, Arabic, Hebrew, Thai, Vietnamese stacked accents, emoji)
are not embedded and are drawn as `?` instead of an empty gap. Cyrillic and Greek in the large
Now Playing title fall back to the regular Inter weight. `vicetunes --ui-shots <dir>` includes
`x-text-*` scenes for these.

`vicetunes --live-check` (hidden) is a read-only look at your real account in `connect` mode. It
prints counts and timings only (never names or ids) and sends no playback command.

## Web mode (M7): our phone screens on Spotify's own web player

```
target\release\vicetunes.exe                          # web mode is the default
target\release\vicetunes.exe --web-login              # only the Spotify login window, then exit
target\release\vicetunes.exe --native-ui              # the older mode (Web API + built-in player)
target\release\vicetunes.exe --web-data-dir D:\sp     # another profile folder
```

`vicetunes.exe` shows the same Slint screens as before, but the data and the audio come from the
Spotify **web player** (https://open.spotify.com) running hidden in the system WebView2 as the
engine. No Client ID, no Web API, no keys. One login in a normal desktop window (it opens by itself
the first time, and when you press play while logged out; Google, Apple and Facebook sign-in work).

Options: `--web-data-dir DIR` (default `%LOCALAPPDATA%\ViceTunes\web`), `--web-gpu` (let the page use
the GPU; by default it renders in software, which saves GPU memory and plays the same),
`--native-ui`, `--web-login`. Development only: `--web-url`, `--web-fixture DIR` (serve DIR at
`https://vicetunes.test/` inside the web view and assume a login, used with
`tests\web-fixtures\player.html`), `--web-mode hidden|unmapped|offscreen|onscreen`, `--web-arg SWITCH`,
`--web-script FILE`.

Scripted end-to-end runs with `phone-viewer --drive` (headless runner; sends input through the same
gate as the window and saves frames as PNG):

```
vicetunes.exe --instance t1 --web-fixture tests\web-fixtures --web-url https://vicetunes.test/player.html?ad=1 --web-data-dir %TEMP%\vt-fx
phone-viewer.exe --instance t1 --drive script.txt --out shots --no-gamepad
```

Script lines: `wait S`, `shot NAME`, `touch X Y`, `hover X Y`, `wheel N`, `key HEX` (HID), `pad BIT`,
`text ...`, `back`, `change S`, `settle S`, `expect-top [true|false]`, `expect-active`. Use
`VICETUNES_HOME` to keep the recent searches of test runs out of your real app folder.

Memory and CPU of a running instance (private working set of the whole process tree, GPU memory,
CPU):

```
powershell -ExecutionPolicy Bypass -File scripts\web-measure.ps1 -ProcessId <pid> -Seconds 20 -Label test
```

## Tests

`cargo test` runs:

- unit tests of the pure layout logic over heap memory (ring index math including wrap past
  2^32, capacity 63, seqlock accept/discard, torn-frame stress with a concurrent writer, restart
  continuing `seq`, `seq` wrapping past 0, attach after a mid-frame crash, stale ring events, writer
  pid change, v0 baseline reader, stride handling), the pad id tables and dead-zone maths, the raw
  mode rule and routing table, the owner takeover rules (stale v0 detection), and the viewer's gate
  (host flags, kind 10 on leaving raw mode, release decisions),
- integration tests (`crates/vphone-proto/tests/roundtrip.rs`) on real Windows file mappings with
  unique names: header contents, frame round trip, all event kinds, ring full and recovery,
  restart with the reader holding its handles, creation order, owner mutex including an abandoned
  one, taking over a dead v1 writer and a frozen v0 mapping (and refusing a live one), stale events
  after a restart, `APP_AT_TOP_LEVEL` reaching the runner.

Object names are injectable (`Names::with_suffix`) so tests never touch a running app or runner.

The M2 tests in `crates/app` use hand-written JSON fixtures (post-February-2026 shapes) and a tiny
scripted HTTP server on `127.0.0.1` (axum) in place of Spotify. They cover: PKCE against the RFC 7636
test vector, the authorize URL, `state` and CSRF checks, the callback error paths, token refresh
(rotation, single flight, revoked refresh token, transient failures), DPAPI round trips on a real
file, pagination (50 / 100 / 10 per page, `next` URLs never followed), search windowing, and the
retry rules (401 refresh once, 429 `Retry-After`, `QUOTA_EXCEEDED` never retried, 5xx backoff, POSTs
not replayed). No test talks to Spotify and none needs a login.

The M3 tests add: state ordering (a poll that started before an event or command is discarded, last
touched wins, position interpolation and drift tolerance, metadata arriving before or after the
play event), the reconciler schedule on tokio's paused clock, backend switching with fake players
(503 fallback with the reason recorded, exponential retry, recovery, session loss, `librespot` and
`connect` modes), `ConnectPlayer` and the Web API poller against the scripted HTTP server, librespot
event mapping and error classification, the encrypted librespot login store, and CLI argument parsing.
Nothing needs a login or an audio device.

## Dependencies and licences

Our code is MIT. Direct dependencies and licences: `tokio` (MIT), `reqwest` (MIT OR Apache-2.0, with rustls: Apache-2.0 OR ISC OR MIT, `aws-lc-rs` ISC AND Apache-2.0, `rustls-webpki` ISC), `axum` (MIT), `serde`, `serde_json`, `toml`, `sha2`, `base64`, `getrandom`, `thiserror`, `url` (all MIT OR Apache-2.0), `tempfile` (dev only, MIT OR Apache-2.0), `windows` (MIT OR Apache-2.0), `log`
(MIT OR Apache-2.0), `env_logger` (MIT OR Apache-2.0), `ctrlc` (MIT OR Apache-2.0), `winit`
(Apache-2.0), `softbuffer` (MIT OR Apache-2.0), `gilrs` (Apache-2.0/MIT). None of the dependencies is copyleft: the licences in the tree are MIT, Apache-2.0, ISC,
BSD-3-Clause, Zlib, Unlicense, Unicode-3.0, CC0/MIT-0 and combinations of these. `aws-lc-sys` (TLS
crypto under reqwest + rustls) compiles C code, which the MSVC build tools already cover.

M3 adds `librespot` (git revision `15e02e8` of the `dev` branch, v0.8.0 plus 41 commits; MIT) with the
crates it pulls in: `librespot-*` (MIT), `rodio` and `cpal` (MIT OR Apache-2.0 / Apache-2.0),
`symphonia` (Vorbis decoding, **MPL-2.0**, file-level copyleft: fine to link into an MIT program,
unmodified source must stay available, so the release zip's `LICENSES/` needs its notice and a source
link), `priority-queue` (offered as `LGPL-3.0-or-later OR MPL-2.0`: we take MPL-2.0), `libmdns` (MIT),
`native-tls`/Schannel (system), `oauth2` (MIT OR Apache-2.0), `async-trait` and `futures-util`
(MIT OR Apache-2.0). Nothing GPL or LGPL-only is in the tree. Regenerate the list with
`cargo tree -p vicetunes -e normal,build --prefix none --format "{p}|{l}"`.

## Not in this document yet

Building Vodka with the phone-screen patch (needed to see the pattern on the in-game phone) is
written up in M1, together with the patch itself.

## UI demo and screenshots

- `vicetunes --ui-demo [--instance NAME]` runs the phone UI with fake data on the shared memory;
  run `phone-viewer [--instance NAME]` next to it.
- `vicetunes --ui-shots <dir>` renders every screen headless to PNG.
- `scripts/ui-compare.ps1` renders `design/*.dc.html` with headless Edge and puts design, ours and
  their difference side by side in `target/ui-compare/`.
