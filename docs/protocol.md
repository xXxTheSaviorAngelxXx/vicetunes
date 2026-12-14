# VPhone Screen Protocol v1

Version 1.0, final (milestone M1), with the home-screen launcher mode of 4.5 added on 2026-12-12 (no layout change). This is the shared-memory contract that lets an external program
(the **app**) draw on the in-game phone of a GTA VI PC runner and receive input from it.

The words MUST, MUST NOT, SHOULD and MAY are meant as in RFC 2119.

This document is written in our own words. Nothing here is copied source code. The baseline layouts
were read from Pocket-iOS-GTA6 (commit `af0756d8843c80497813eb11bcc00564bf8d5e09`, release 1.1.04) and
from the `reims-vgpu` patch it ships, and are described as interface facts. Everything beyond the
baseline is ViceTunes' own design.

## How to read the markers

| Marker | Meaning |
| --- | --- |
| **v0** | The baseline: what Pocket-iOS does today, read from its source. An app that follows only the v0 rules works with an unmodified Pocket-iOS runner. |
| **v1** | An extension defined by this document. It lives in bytes and event kinds that v0 peers leave zero or ignore, so it cannot break a v0 peer. |
| *(inferred)* | Follows from the Pocket-iOS source but is not stated there and was not seen in a game test. |
| *(confirmed)* | Seen working in a game test. |

Statements without a marker are v1 rules.

## 1. Roles and objects

| Role | Who | Does what |
| --- | --- | --- |
| **App** | Pocket-iOS: the patched QEMU (`reims-vgpu`). ViceTunes: `vicetunes.exe`. | Creates both mappings. Writes frames. Reads input. |
| **Runner** | The patched GTA VI runner (LarpCity family: Vodka, LarpCity). | Opens both mappings. Reads frames and draws them on the phone. Writes input and `host_flags`. |

The app creates the mappings; the runner only opens them. The runner never creates either one. (v0)

| Name | Kind | Created by | Size | Runner access | App access |
| --- | --- | --- | --- | --- | --- |
| `Local\GTA6_VPhone_FB` | File mapping backed by the paging file | App | 8,388,672 bytes (64 + 8 MiB) | read-only view | read/write |
| `Local\GTA6_VPhone_Input` | File mapping backed by the paging file | App | 1,040 bytes | read/write view | read/write |
| `Local\GTA6_VPhone_Owner` | Named mutex | App | n/a | not used | held for the life of the process, section 7 (v1) |
| `Local\GTA6_VPhone_NowPlaying` | File mapping backed by the paging file | App (optional) | 263,168 bytes (1,024 + 256 KiB) | read-only view | read/write. Section 2.8. |
| `127.0.0.1:4456` | TCP listener | App | n/a | client | server, section 6 (v0) |

Notes.

- `Local\` is the per-logon-session namespace. App and runner MUST run in the same Windows session. (v0)
- No security attributes are passed when creating either mapping, so the default access control applies.
  (v0) If the app runs elevated and the runner does not (or the reverse), opening can fail with access
  denied *(inferred)*. Run both at the same integrity level.
- The runner's view of the frame mapping asks for exactly 64 + 8,388,608 bytes. (v0) A mapping smaller
  than that makes the runner's map call fail *(inferred)*, so the app MUST create the frame mapping at
  that full size, even when it only uses 512 x 1024 x 4 = 2,097,152 bytes of it.
- The runner's view of the input mapping asks for exactly 1,040 bytes. (v0) A bigger mapping is fine.
- While the phone app is open and the runner has no frame connection, it tries to open both mappings
  once per tick. (v0) The retry condition looks only at the frame mapping: once that is open, the runner
  **never tries again for the input mapping** if it was missing at that moment. So the app MUST create
  `Local\GTA6_VPhone_Input` before `Local\GTA6_VPhone_FB`, otherwise the runner can end up with frames
  and no way to send input for the rest of the game session. (The consequence is *inferred*; the retry
  condition itself is read in the runner source.)
- There is no named event. Both sides poll. The patched QEMU polls the input ring about every 4 ms.
  The runner reads once per game tick. (v0)
- A mapping lives while any handle to it is open. If the app exits while the runner still holds its
  handles, the runner keeps seeing the old, frozen memory. A restarted app that creates a mapping with
  the same name receives the **existing** one (the call succeeds and reports that the object already
  exists). See sections 2.5 and 3.5. (v0)

## 2. Frame mapping `Local\GTA6_VPhone_FB`

### 2.1 Header (bytes 0 to 63)

All fields are little-endian. All integers are 32-bit unless stated. The runner reads the first four
fields as atomics.

| Offset | Size | Type | Field | Meaning | Origin |
| ---: | ---: | --- | --- | --- | --- |
| 0 | 4 | u32 | `magic` | `0x56504846`. Bytes in memory: `46 48 50 56` ("FHPV"). Written last by the creator, after the other 60 bytes are set. The runner ignores the mapping unless this matches. | v0 |
| 4 | 4 | u32 | `width` | Frame width in pixels. | v0 |
| 8 | 4 | u32 | `height` | Frame height in pixels. | v0 |
| 12 | 4 | u32 | `seq` | Frame counter. `0` means "no frame yet". Incremented by 1 after each frame is fully written; after `0xFFFFFFFF` comes `1`, never `0` (2.3). | v0 (the skip over 0 is v1) |
| 16 | 4 | u32 | `seq_begin` | Incremented **before** the pixels of a frame are touched, with the same wrap rule. Equals `seq` whenever no write is in progress. Used by the seqlock in 2.4. | v1 |
| 20 | 4 | u32 | `proto_version` | `1` for this document. `0` means a v0 app. | v1 |
| 24 | 4 | u32 | `stride_bytes` | Bytes per row. `0` means tightly packed (`width * 4`). | v1 |
| 28 | 4 | u32 | `pixel_format` | `0` = BGRA8 as in 2.2. No other value is defined. | v1 |
| 32 | 4 | u32 | `app_flags` | See below. | v1 |
| 36 | 4 | u32 | `writer_pid` | Process id of the app. Lets a reader detect a dead writer (2.5, 4.1, 7.2). | v1 |
| 40 | 4 | u32 | `orientation_deg` | `0`, `90`, `180` or `270`: how the runner should rotate the frame on the phone. v1 apps use `0`. | v1 |
| 44 | 4 | u32 | `heartbeat` | Optional. A counter (milliseconds since the app started, never 0 once set) that the app stores at least every 250 ms while it runs. `0` means the app has no heartbeat. See 2.7. | v1 |
| 48 | 8 | u64 | `frame_qpc` | `QueryPerformanceCounter` value at the end of the last frame write. | v1 |
| 56 | 8 | bytes | reserved | Zero. | v1 |

Bytes 16 to 63 are zero in Pocket-iOS and the runner never reads them (v0). A reader that sees
`proto_version == 0` MUST behave as the v0 baseline and ignore every v1 field.

`app_flags`, written by the app, read by the runner:

| Bit | Name | Meaning when set |
| ---: | --- | --- |
| 0 | `APP_WANTS_RAW` | The app wants raw keyboard, mouse and gamepad input (raw mode, section 4). |
| 1 | `APP_ACTIVE` | The app is the active phone app and has a frame worth showing. Cleared on graceful exit (2.5). |
| 2 | `APP_AT_TOP_LEVEL` | The app has nothing to go back to. While set, back inputs are also passed to the game so that the game closes the phone; while clear the app handles back itself (4.2). In launcher mode, back while set closes the app and leaves the phone open (4.5). |
| 3 | `APP_PLAYING` | Optional. The app is playing music audibly on this machine right now. See 2.7. |
| 4 to 31 | | Zero. Reserved (section 8). |

### 2.2 Pixel area (from byte 64)

| Property | Value | Origin |
| --- | --- | --- |
| Start | Byte 64. | v0 |
| Row stride | Tightly packed: `width * 4` bytes in v0. A v1 header may set `stride_bytes` (then `stride_bytes >= width * 4`). | v0 / v1 |
| Rows | `height`, top row first (row 0 at the top of the phone screen). | *(confirmed)* |
| Buffers | **One.** There is no second buffer and no flip. | v0 |
| Byte order | B, G, R, A. Same as Windows `BGRA8_UNORM`. The runner converts to RGBA by swapping bytes 0 and 2. | v0 |
| Alpha | Ignored. The runner forces alpha to 255. Write 255. | v0 |
| Premultiplied | No. Moot, because alpha is ignored. | v0 |
| Colour space | The bytes are copied unchanged into a `R8G8B8A8_UNORM_SRGB` render target, so write normal sRGB-encoded colours (what a Windows desktop app would draw). No linear conversion. | *(inferred)* |
| Size limits | `width * height * 4` must be at most 8,388,608 (1024 x 2048). The runner discards frames above that or with a zero dimension. | v0 |
| Scaling | The runner scales the frame to the phone's 512 x 1024 canvas with an aspect-preserving "contain" fit, nearest-neighbour, black bars. At exactly 512 x 1024 this is 1:1, with no resampling. | v0 |
| Frame size | **512 x 1024**, for the whole life of the app. It is the size of the phone render target (2.6). | v0 / v1 |
| Frame cadence | Pocket-iOS writes about 60 frames per second. The runner reads the latest frame once per game tick and never queues. A frame it has already seen (same `seq`) is skipped. | v0 |

Pocket-iOS' own frame size is 430 x 932 (the guest iPhone screen), scaled by the runner to fit.

### 2.3 Writer rules

1. Create `Local\GTA6_VPhone_Input` first, then `Local\GTA6_VPhone_FB` (section 1). (v0)
2. On creation, zero bytes 0 to 63, set the v1 fields (`proto_version` = 1, `writer_pid`, `app_flags`,
   stride 0, pixel format 0), then store `magic` last. (v0 for the zero-then-magic order)
3. To publish a frame: store the new `seq_begin` (release), write the pixels, store `width`, then
   `height`, then store `seq` (release) with the same new value. `seq_begin` and `seq` take the same
   values in the same order. (v0 for everything except `seq_begin`)
4. **`seq` never takes the value 0 after the first frame.** The next value after `0xFFFFFFFF` is `1`,
   for `seq` and `seq_begin` alike, because `0` means "no frame yet" to every reader.
5. Change `width` or `height` only together with a frame. The runner reads `seq`, then width and
   height, then copies, so a resize in the middle of a read can give it a wrong size for one frame
   *(inferred)*. v1 apps keep 512 x 1024 and never resize.
6. Write only when something changed. The runner keeps showing the last frame, so an idle UI costs
   nothing *(inferred)*.
7. On attaching to an existing mapping, follow 2.5.

### 2.4 Reader rules

Baseline reader (v0, what Pocket-iOS does):

1. Open the mapping read-only. Map 64 + 8,388,608 bytes.
2. Check `magic`. If it does not match, there is no frame.
3. Load `seq` (acquire). If it is `0` or equals the last `seq` the reader used, there is nothing new.
   Compare for equality only, never for "greater than": the counter wraps.
4. Load `width` and `height`. Reject zero or too large. Copy `width * height * 4` bytes from byte 64.
5. Remember `seq`. There is **no check after the copy**, so a frame that is being overwritten while it is
   copied can be shown torn for one tick. With a single in-place buffer this cannot be avoided in v0
   *(inferred)*.

v1 reader, used when `proto_version >= 1`:

1. Load `seq` (acquire) as `s1`. If `0` or equal to the last one used, stop.
2. Copy the pixels (honouring `stride_bytes` when it is not 0).
3. Load `seq_begin` (acquire) as `s2`.
4. If `s1 == s2`, accept the copy. Otherwise a write began while copying: discard it and retry on the
   next tick (or at once, at most a few times).

This is a seqlock whose two counters are stored in two places, so a v0 reader that only knows `seq`
keeps working.

### 2.5 Restart and stale data

When a v0 app creates the frame mapping it zeroes the header, so `seq` goes back to `0` and counts up
from `1` again. A runner that last saw `seq` = N and holds the mapping open would **skip** new frames
until the counter passes N again *(inferred)*. The runner keeps its handle across an app restart, so v1
defines the following.

**Attach.** A restarted app that finds the mapping already exists (creation succeeds with "already
exists" and `magic` is set) attaches to it and **continues `seq`** instead of zeroing the header. In
this order:

1. Store `seq_begin = seq`. This comes first, before any other field changes. A previous writer that
   died mid-frame left `seq_begin` one ahead of `seq`; without this store every v1 reader would call
   every frame torn, forever.
2. Store `stride_bytes`, `pixel_format`, `orientation_deg`, `app_flags`, `writer_pid` and
   `proto_version` for this process.
3. Publish a complete frame promptly. The pixel area may still hold a half-written frame from the
   dead writer.

**Reader side.**

- A v1 reader treats a change of `writer_pid` as "new writer" and forgets its last `seq`.
- A graceful shutdown clears `app_flags` bit 1 (`APP_ACTIVE`) so the runner can show its own screen.
  An app MAY leave the other bits alone.
- If the app dies without cleaning up, the runner shows the last frame forever, since the memory stays
  mapped (v0). A v1 reader SHOULD check that `writer_pid` is alive (`OpenProcess` plus a zero-timeout
  wait) about once per second and fall back to the phone's native screen if it is not. Raw mode
  depends on this check (4.1).

How a starting app decides whether it may attach is in 7.2.

### 2.6 Phone render target

The in-game phone screen is a `512 x 1024` render target in format `R8G8B8A8_UNORM_SRGB`, row pitch
2048 bytes *(confirmed in Vodka)*. The runner fills it with the app frame after the game's own phone
UI has drawn into it and before the 3D phone mesh samples it. In Pocket-iOS the app frame replaces the
whole screen when the app is open and only a small icon is drawn over the game's home screen when it
is not (v0).

### 2.7 Radio station link (optional)

A runner that adds a ViceTunes station to the game's radio wheel uses four `host_flags` bits and two
things from the app. All of it is optional: a runner or an app that does not know it ignores it, and
the rest of the protocol is unchanged.

**What the app tells the runner.**

- `app_flags` bit 3 (`APP_PLAYING`): the app is playing music audibly on this machine. A remote device
  playing (the account's music on a phone, say) does not count. Set only while that is true.
- The heartbeat word (header byte 44): a counter that changes at least every 250 ms while the app runs.
  The runner treats the app as alive only while `writer_pid` is a live process and the word has
  changed within 3 seconds. The frame counter `seq` is not used for this: it stands still while
  nothing on the screen changes. An app that never sets it is never treated as alive by the radio
  feature.

**What the runner tells the app** (`host_flags`, refreshed every runner tick; a runner clears them within
2 seconds of stopping):

- Bit 5 `RADIO_TUNED`: the station is tuned and the radio is on in the vehicle the player is in. It
  stays set for 1.5 seconds over a short flicker of the fields (a seat change) and falls at once when
  the player picks another station.
- Bit 6 `RADIO_LIST_OPEN`: the wheel is open. For information (a future overlay); the app does nothing with it.
- Bit 7 `RADIO_INSERTED`: the station is in the wheel. For information.
- Bit 8 `RADIO_PICKED`: the player chose a stock station or Radio Off in the wheel. It is a level: it
  stays set until the runner sees `APP_PLAYING` rise, the station get tuned, the app die, or the world
  load. The runner silences a stock station in the player's vehicle only while the app plays and this
  bit is clear.

**What the app does about it** (the ViceTunes app): on bit 5 rising it starts the music if it is
paused, there is a track that is not an advertisement and the app has played audio on this machine
before; on bit 5 falling it pauses the music only if the station started it; on bit 8 rising it pauses
the music if it plays here (so two songs never play together). It never skips or seeks because of the
radio, never touches an advertisement, and never changes music that plays on another device. The pause
menu's own pause (`GAME_PAUSED`) keeps its rules and composes with these: the menu resumes only what it
paused, a pause made by hand stays paused, and a pause that the station owns is not undone by the menu.


### 2.8 Now playing mapping `Local\GTA6_VPhone_NowPlaying` (optional)

A second, separate mapping that tells a runner what the app is playing: title, artist and the album
cover, for a place that shows them (the game's radio wheel). The existing two mappings are unchanged.
With an `--instance` suffix it is named `Local\GTA6_VPhone_NowPlaying_<suffix>` like the others. The
app creates it (and keeps it for its whole life, writing an empty state when there is nothing to
show); a runner only opens it, read-only, and treats everything in it as untrusted input.

| Offset | Size | Type | Field |
| ---: | ---: | --- | --- |
| 0 | 4 | u32 | `magic` = `0x4b504e56` (`"VNPK"` in memory), written last on creation |
| 4 | 4 | u32 | `version` = 1. A reader that sees another value ignores the mapping |
| 8 | 4 | u32 | `seq`: even = stable, odd = the writer is writing |
| 12 | 4 | u32 | `writer_pid` |
| 16 | 4 | u32 | `flags`: bit 0 playing audibly here (same as `app_flags` bit 3), bit 1 a track is shown (`title` and `artist` are valid), bit 2 the cover is valid. Other bits zero, readers ignore them |
| 20 | 4 | u32 | `track_gen`: changes when the song, its title or artist, or whether there is a track changes. Never 0 once set |
| 24 | 4 | u32 | `cover_gen`: changes when the image changes. A reader copies the 256 KiB image only when this differs from the one it holds |
| 28 | 4 | u32 | `title_len` in bytes, at most 255 |
| 32 | 4 | u32 | `artist_len` in bytes, at most 255 |
| 36 | 4 | u32 | `cover_w` = 256 |
| 40 | 4 | u32 | `cover_h` = 256 |
| 44 | 20 | | reserved, zero |
| 64 | 256 | bytes | `title`: UTF-8, no NUL inside; a NUL follows the text |
| 320 | 256 | bytes | `artist`, as `title` |
| 576 | 448 | | reserved, zero |
| 1024 | 262,144 | bytes | `cover`: 256 x 256, RGBA8, straight alpha (the app writes 255), row-major, no padding |

**Writer.** Make `seq` odd, write the changed fields, make `seq` even. An advertisement, no track and
a logged-out app are all written as "no track": `flags` bit 1 and 2 clear, both lengths 0. The app
uses the title, artist and cover address it already shows on its Now Playing screen and the cover it
already downloaded for it, scaled to the middle 256 x 256 square. It fetches nothing new and uses no
Spotify endpoint of its own for this. Text is cut to 255 bytes at a character boundary and control
characters are written as spaces.

**Reader.** Read `seq`; if odd, try again soon. Copy what is needed; read `seq` again; if it changed,
throw the copy away and try again (a few times, then keep what you had). Check `magic`, `version`,
both lengths (at most 255) and the cover size before using anything, and repair the text (invalid
UTF-8 becomes U+FFFD, control characters become spaces). Treat the writer as dead (and show no song)
when the process in `writer_pid` is gone or the heartbeat of 2.7 stopped.

## 3. Input mapping `Local\GTA6_VPhone_Input`

Total size 1,040 bytes: a 16-byte header, then 64 events of 16 bytes.

### 3.1 Header

| Offset | Size | Type | Field | Meaning | Origin |
| ---: | ---: | --- | --- | --- | --- |
| 0 | 4 | u32 | `magic` | `0x56504849`. Bytes in memory: `49 48 50 56` ("IHPV"). The runner does nothing if it does not match. The app zeroes the whole mapping and writes the magic only if the magic is not already there. | v0 |
| 4 | 4 | u32 | `write_idx` | Next slot the runner will write. Increases forever, wraps at 2^32. Written by the runner. | v0 |
| 8 | 4 | u32 | `read_idx` | Next slot the app will read. Written by the app. | v0 |
| 12 | 4 | u32 | `host_flags` | Written by the runner, read by the app. In v0 this word is padding that neither side touches, so a v0 app never looks at it. | v1 |

`host_flags`:

| Bit | Name | Meaning when set |
| ---: | --- | --- |
| 0 | `PHONE_UP` | The in-game phone is up (raised in the player's hand). **The only truth for "is the phone open?"** How the runner detects it is the runner's business (section 5). |
| 1 | `APP_VISIBLE` | The runner is showing this app's frame on the phone. |
| 2 | `RAW_MODE_ACTIVE` | Raw mode is active (4.1): the runner forwards raw input to the ring and keeps it from the game. |
| 3 | `LANDSCAPE` | The runner rotated the phone 90 degrees. |
| 4 | `GAME_PAUSED` | User or menu pause, even with the phone down. Focus loss alone does not set this bit. |
| 5 | `RADIO_TUNED` | Optional radio feature (2.7). The player's vehicle has the ViceTunes radio station tuned and its radio on. |
| 6 | `RADIO_LIST_OPEN` | The radio station list (wheel) is open. |
| 7 | `RADIO_INSERTED` | The ViceTunes station is in the radio wheel. |
| 8 | `RADIO_PICKED` | The player chose another station, or Radio Off, in the wheel. A level, not a pulse (2.7). |
| 9 to 31 | | Zero. Reserved (section 8). |

### 3.2 Event (16 bytes)

| Offset | Size | Type | Field |
| ---: | ---: | --- | --- |
| 0 | 4 | u32 | `kind` |
| 4 | 4 | u32 | `id` |
| 8 | 4 | f32 | `x` |
| 12 | 4 | f32 | `y` |

| `kind` | Name | `id` | `x`, `y` | Sent when | Origin |
| ---: | --- | --- | --- | --- | --- |
| 0 | touch down or move | Finger slot. The app uses `id & 3`, so slots 0 to 3. Slot 0 is the primary finger. | Position 0.0 to 1.0, origin top-left of the phone screen. Values outside are clamped. | always | v0 |
| 1 | touch up | Finger slot as above. | Last position. | always | v0 |
| 2 | key down | USB HID Keyboard-page (usage page 0x07) usage code. | 0.0, 0.0. | raw mode | v0 kind; v1 rule |
| 3 | key up | HID usage code. | 0.0, 0.0. | raw mode | v0 kind; v1 rule |
| 4 | mouse move (hover, no button) | 0. | Position as for touch. | raw mode | v1 |
| 5 | mouse wheel | 0. | `x` = 0.0. `y` = signed notches: **positive = up**, one notch = 1.0. | raw mode | v1 |
| 6 | pad button down | Bit index of the XInput button mask, table below. | 0.0, 0.0. | raw mode | v1 |
| 7 | pad button up | As kind 6. | 0.0, 0.0. | raw mode | v1 |
| 8 | pad axis | Axis id, table below. | `x` = value. Sticks -1.0 to 1.0 with **Y positive = up**; triggers 0.0 to 1.0. `y` = 0.0. | raw mode | v1 |
| 9 | text | UTF-16 code unit of a typed character (a supplementary character is two events). | 0.0, 0.0. | raw mode, optional | v1 |
| 10 | focus lost | 0. | 0.0, 0.0. | when raw mode ends or the runner loses input | v1 |
| other | unknown | | | | |

"raw mode" in the *Sent when* column means: only while raw mode is active (4.1). In particular
**hover, wheel and text are never sent outside raw mode**, and neither is anything from the keyboard
or the gamepad. A runner MAY omit kind 9 (text); an app MUST NOT depend on it and SHOULD derive
characters from key events when it needs text.

Pad button ids (kinds 6 and 7):

| Id | Button | Id | Button |
| ---: | --- | ---: | --- |
| 0 | D-pad up | 8 | Left shoulder (LB) |
| 1 | D-pad down | 9 | Right shoulder (RB) |
| 2 | D-pad left | 12 | A |
| 3 | D-pad right | 13 | B |
| 4 | Start | 14 | X |
| 5 | Back | 15 | Y |
| 6 | Left thumb (stick click) | | |
| 7 | Right thumb (stick click) | | |

Ids 10, 11 and 16 and above are not defined (the Guide button is not reported); apps ignore them.

Pad axis ids (kind 8):

| Id | Axis | Range |
| ---: | --- | --- |
| 0 | left stick X | -1.0 (left) to 1.0 (right) |
| 1 | left stick Y | -1.0 (down) to 1.0 (**up**) |
| 2 | right stick X | -1.0 to 1.0 |
| 3 | right stick Y | -1.0 (down) to 1.0 (**up**) |
| 4 | left trigger | 0.0 to 1.0 |
| 5 | right trigger | 0.0 to 1.0 |

Unknown kinds. A v0 app treats kinds 0 and 1 as a finger on a touch screen, or as a left-mouse press
where the guest has no touch device, and consumes and ignores anything it does not know (v0), so
adding kinds is safe. A v1 app MUST do the same for kinds, button ids and axis ids it does not know.

### 3.3 Ring rules

Indices are free-running 32-bit counters. The slot of index `i` is `i mod 64` (`i & 63`). (v0)

| State | Condition |
| --- | --- |
| empty | `write_idx == read_idx` |
| full | `write_idx - read_idx >= 63` (wrapping subtraction). So **capacity is 63 events**, not 64. |
| pending count | `write_idx - read_idx` (wrapping) |

Writer (the runner), single producer: (v0)

1. Return without doing anything if the magic does not match.
2. Load `write_idx` (relaxed) and `read_idx` (acquire). If the ring is full, **drop this new event
   silently**. There is no overflow flag and no counter.
3. Store the event in slot `write_idx & 63`, then store `write_idx + 1` with release ordering.

Reader (the app), single consumer: (v0)

1. Load `read_idx` (relaxed) and `write_idx` (acquire). If equal, nothing to do.
2. Read slots from `read_idx` up to but not including `write_idx`, in order.
3. Store the new `read_idx` with release ordering after the batch.

Both counters and all events are only ever written by one side, so no lock is needed. (v0) A pending
count above 63 cannot come from a correct writer; an app that sees one SHOULD resynchronise by setting
`read_idx = write_idx`.

Because overflow drops the newest event, a burst of more than 63 events between two polls loses the
tail of the burst. An app that polls every 4 ms is safe for keyboard and mouse. A stuck app that does
not read leaves the ring full and input is lost until it reads again.

### 3.4 Releasing input (kind 10)

A press and its release are two events, and a full ring drops the newest event silently, so a lost
key-up could leave a key held in the app. Therefore:

- The runner sends **kind 10 (focus lost)** when raw mode ends (4.1), when the phone closes, and
  whenever it loses input focus. It is a request to release every key, button and finger and to
  return every axis to 0.
- The app MUST do the same on its own when it observes `host_flags` bit 1 or bit 2 go from 1 to 0,
  because the kind 10 itself can be dropped on a full ring.
- Touch is unaffected by raw mode: fingers are released by kind 1 or by kind 10.

### 3.5 Attach and stale events

Events that were queued while no app was reading are stale: a key-down whose key-up was dropped, or
presses from a previous app process. On every attach to the input mapping (start-up, restart after a
crash, re-opening the mapping) the app MUST set `read_idx = write_idx` before it processes anything,
and treat the state as "nothing is held". `host_flags` and `write_idx` are left alone: they belong to
the runner. If the mapping already has its magic the app does not zero it (3.1).

## 4. Raw mode and input routing

Raw mode is how an app that wants the keyboard, mouse and gamepad (focus navigation, text entry,
scrolling) gets them without the game also reacting to them.

### 4.1 When raw mode is active

Raw mode is active when **all three** hold:

1. `app_flags` bit 0 (`APP_WANTS_RAW`) is set, and
2. `host_flags` bit 1 (`APP_VISIBLE`) is set: the runner is showing this app's frame, and
3. the writer is alive: `writer_pid` is a live process. The runner checks about once per second (2.5).

`host_flags` bit 2 (`RAW_MODE_ACTIVE`) mirrors the result: the runner sets it while raw mode is active
and clears it otherwise. The runner re-evaluates the three conditions every tick. A v0 app (no
`proto_version`, no `app_flags`) never gets raw mode.

When raw mode ends, because any of the three conditions stops holding, the runner stops forwarding and
stops blocking at once, sends kind 10 (3.4) and clears bit 2. If a new writer attaches later (2.5) and
the conditions hold again, raw mode starts again by itself.

### 4.2 What the runner does with each input

**Outside raw mode** the runner forwards **touch only**: the left mouse button over the phone glass as
kinds 0 and 1. Nothing else reaches the ring and **nothing is blocked from the game**: the game and the
runner's own phone helpers see every input exactly as they would without a phone app.

**In raw mode** the runner forwards the following to the ring and **blocks the same inputs from the
game**:

| Input | Ring | Notes |
| --- | --- | --- |
| Every keyboard key | kinds 2 and 3 | HID usage of the physical key, US layout. Key repeat is not sent. All keys, including arrows (0x4F to 0x52), Escape (0x29), Tab (0x2B) and Home (0x4A). |
| Left mouse button over the glass | kinds 0 and 1, slot 0 | Touch. |
| Mouse movement over the glass | kind 4 | Hover, no button held. |
| Mouse wheel over the glass | kind 5 | `y` in notches, positive = up. |
| Pad buttons | kinds 6 and 7 | Ids in 3.2. |
| Pad sticks and triggers | kind 8 | Conditioned as in 4.3. |
| Typed text | kind 9 | Optional. |
| Right mouse button | **none** | Never a ring event; see the back rule below. |

The mapping from mouse position to glass coordinates is the runner's business.

**Back inputs** are pad B (id 13), Escape (0x29), Backspace (0x2A) and the right mouse button. They are
the player's way to close the phone, so they follow `app_flags` bit 2 (`APP_AT_TOP_LEVEL`):

| `APP_AT_TOP_LEVEL` | Escape, Backspace, pad B | Right mouse |
| --- | --- | --- |
| set | Ring **and** the game, so the game closes the phone. | The game only. |
| clear | Ring only; **blocked from the game**. The app handles back itself. | Swallowed: not sent to the ring, not passed to the game. |

An app therefore keeps bit 2 set exactly while it is at its top level (nothing to go back to) and
clears it when it opens a deeper screen, and sets it again when that screen goes back. The runner reads
the bit when the press happens.

**A release gets the decision of its press.** The runner remembers, for every key and button it
blocked or passed, what it did with the press and does the same with the matching release, even if the
app changed the flag in between. A blocked press never leaks a release into the game.

**Safety.** Raw mode takes the game's input away. The app MUST set bit 2 whenever it can, and MUST NOT
hold raw mode without a way for the player to leave. The runner MAY additionally offer its own
always-working way out (outside this protocol); it is not required.

### 4.3 Gamepad conditioning

The runner reads the gamepad itself (XInput) and sends:

- **Buttons** as kinds 6 and 7 with the ids in 3.2, on every press and release.
- **Sticks** with the XInput standard radial dead zones: 7849 / 32767 (about 0.24) for the left stick
  and 8689 / 32767 (about 0.27) for the right stick. A stick inside its dead zone reads exactly
  `0.0, 0.0`. Outside it the magnitude is rescaled so the edge of the dead zone is 0 and full
  deflection is 1, keeping the direction. **Y is positive when the stick is pushed up.**
- **Triggers** with the XInput threshold 30 / 255 (about 0.12), rescaled so the threshold is 0.0 and
  full travel is 1.0.
- **Change filter.** An axis event is sent only when the conditioned value differs from the last value
  sent for that axis by **0.02 or more**. When an axis returns to centre the runner sends exactly
  `0.0` (if the last value sent was not already 0.0), however small the last step was. A pad that
  stays still produces no events.

Apps MUST NOT rely on the exact rescaling curve. They get values already free of dead zone, and
SHOULD treat anything below about 0.5 as "not pressed" when they turn a stick into a direction.
The runner does not turn the D-pad or sticks into key events; mapping them to navigation is the
app's job.

### 4.4 What an unmodified (v0) runner sends

Informative. This is what an app gets from an unmodified Pocket-iOS runner, and why raw mode exists.

- Touch: the mouse position over the phone glass converted to 0 to 1 coordinates of the glass (fixed
  screen fractions that match the default 3D hold pose; approximate, and it depends on the window size
  and camera *(inferred)*). Left button held = kind 0 each tick, release = kind 1.
- A two-finger pinch is synthesised on the mouse wheel.
- Arrow keys, the gamepad D-pad and the left stick are turned into short swipes (about 85 ms); gamepad
  A and the right trigger become a 55 ms tap at the cursor. Space and Enter are typed as keys, except in
  the runner's "free-look" mode.
- Keys forwarded as kinds 2 and 3, only while the runner's window is the foreground window: letters
  (HID 0x04 to 0x1D), digits (0x1E to 0x27), Enter (0x28), Backspace (0x2A), Space (0x2C), the
  punctuation keys (0x2D to 0x30, 0x33 to 0x38), Delete (0x4C), left and right Shift (0xE1, 0xE5).
  Escape, Tab and Home are not forwarded.
- Escape and gamepad B leave the phone app at once, without telling the app. Right-click, Home and
  gamepad X press the guest's Home button through the vphoned shim (section 6).
- None of the gamepad reaches the ring.
- If the ring is full the runner drops the new event silently (3.3).

### 4.5 Launcher mode (app on the phone's home screen)

Without launcher mode the runner shows the app's frame whenever the phone is up, so the app replaces
the phone. In launcher mode the app is one app among the phone's own. The runner SHOULD use it for
players; the plain mode is for development. Nothing in the memory layout changes, and an app written for
4.1 and 4.2 works in both modes. In Vodka it is on with `LARP_PHONE_SHM=1` and `LARP_PHONE_LAUNCHER=1`.

**The runner owns the open/closed state.** "Running" and "open" are different things:

| State | Condition | On the phone | Input |
| --- | --- | --- | --- |
| Not running | No live writer, or `APP_ACTIVE` clear | The game's phone, no icon | All with the game |
| Closed | Live writer with `APP_ACTIVE` and at least one frame | The game's phone; on its home screen the runner adds the app's icon | With the game, except as below |
| Open | The player chose the icon | The app's frame | Raw mode (4.1), everything blocked from the game |

- The app learns the state from `host_flags` bit 1 (`APP_VISIBLE`): set means open. It MUST keep working
  while closed (music goes on) and keeps its frame current enough to be shown at once.
- **Opening.** The player selects the icon like one of the phone's own: by direction keys, D-pad or stick,
  then Enter, Space or A; or by clicking it. While the icon is selected or hovered the runner blocks the
  game's input, so that the game's own selection doesn't move or open something as well.
- **Back.** While open, back inputs go to the ring (except the right mouse button, which has no event) and
  never to the game. If `APP_AT_TOP_LEVEL` is
  set when back is pressed, the runner closes the app and the game's home screen is there again: **the
  phone stays up**. If the bit is clear, the app goes back one screen itself. (Known gap: the right mouse
  button is swallowed while the bit is clear, so right-click doesn't go back in a sub-screen yet.) The press that led to the top
  level doesn't also close the app: that takes a new press.
- **After closing** the runner keeps blocking until the buttons involved are released, so the same press
  doesn't close the game's phone too.
- **The phone goes down** (or the game window loses focus) while open: the app is closed. The next time the
  phone comes up it shows the game's home screen.
- How a runner finds out that the home screen is showing, and where it puts the icon, is its own business.
  Vodka recognises the game's icons in the finished phone image and uses the free cell right of Settings.
- **The game needs the phone** (incoming call, mission event) while the app is open: the runner SHOULD close
  the app and show the game's phone. Not implemented in Vodka yet.

Opening with the pad, back within the app, back to the home screen, using the phone's own apps and
reopening were seen in game on Vodka 0.6.0 with the three-row home screen *(confirmed, 2026-12-12)*.

## 5. "Is the phone open?"

**Pocket-iOS has no such flag in the shared memory** (v0). The frame header has no state field and the
input header's last word is unused. The Pocket-iOS runner reads the game's own state in the game script
thread (is the player running the mobile-phone task) about every 50 ms and keeps the answer for its
own use. The app is never told.

In v1 the runner publishes the answer in `host_flags`:

- **Bit 0 (`PHONE_UP`) is the only truth.** How a runner detects it is the runner's own business and may
  change between runner versions. (Vodka uses "the phone render target was bound in the last 300 ms",
  which followed five up/down cycles in game *(confirmed)*.) Apps MUST NOT try to infer it from
  anything else.
- Bit 1 (`APP_VISIBLE`) means the app is on the phone's screen. An app treats it as "I am on screen":
  gamepad polling, redraws and audio ducking depend on it.
- "Input events are arriving" is **not** a usable signal: nothing arrives while no key is down.
- Fallback with an unpatched v0 runner (no `host_flags`, always 0): a configurable hotkey in the app
  toggles "phone is open". The hotkey needs the key event to arrive, which letters do and Escape and
  arrows do not.

## 6. The `vphoned` shim on 127.0.0.1:4456

In Pocket-iOS this port is not a daemon in the game. It is QEMU's bridge from a local TCP port to a
service inside the virtual iPhone (a Firecracker-style "vsock proxy"). The runner talks to it for system
actions. An app that does not run a virtual iPhone must answer the same way, or the runner treats the
phone as "not booted" and keeps retrying. (v0 throughout this section.)

### 6.1 Transport

| Step | Direction | Bytes |
| --- | --- | --- |
| 1 | Runner connects | TCP to `127.0.0.1:4456` (the runner reads the environment variable `VPHONE_VSOCK_PORT` to override the port). Connect timeout 0.5 to 0.8 s. |
| 2 | Runner sends | `CONNECT 1339` followed by a line feed. 1339 is the "RPC" service. |
| 3 | App replies | One line that starts with `OK`. Firecracker style is `OK ` followed by a number and a line feed. The runner has two code paths: one tests for `OK`, the camera path for `OK ` with a space. Reply `OK 1073741824` and a line feed to satisfy both. |
| 4 | Runner sends | An HTTP/1.1 request: `POST /v1/rpc`, headers `Host`, `Content-Type: application/json`, `Content-Length`, `Connection: close`, then the JSON body. |
| 5 | App replies | An HTTP/1.1 response with `Content-Length` and a JSON body. |
| 6 | Either | The runner closes the connection after one request. |

Request body: a JSON object with three keys: `method` (string), `params` (object) and `id` (the number 1).

Response: the runner only checks that the reply **starts with `HTTP/1.1 200`**. Use `Content-Length`
and `Connection: close`; the runner returns as soon as the declared length has arrived and does not
wait for the connection to close. One path reads a single chunk of up to 512 bytes, so keep the whole
response short (under 512 bytes).

A second service, `CONNECT 1338`, is the virtual camera stream (binary frames). The shim does not
implement it: close the connection (or reply with a line that does not start with `OK`). The runner
then reports that the camera is unavailable and carries on.

### 6.2 Methods the runner calls

| Method | When | Params (as sent) | What a ViceTunes shim does |
| --- | --- | --- | --- |
| `screen.unlock` | At phone-app start, polled every 2 s for up to 3 minutes until it succeeds | `{}` | Reply 200. Does nothing. Success ends the polling loop. |
| `settings.set` | After a successful unlock | Domain, key, value of an iOS setting | Reply 200, ignore. |
| `notify.post` | After a successful unlock | A notification name | Reply 200, ignore. |
| `display.orientation` | About every 400 ms, forever | `{}` | Reply 200 with a body containing `"degrees":0`. The runner searches the text for the substring `"degrees":90` or `"degrees":270` (with or without a space after the colon); anything else means portrait. |
| `input.button` | Right-click, Home key, gamepad X, and camera helpers | `{"name":"home"}` or `{"name":"wake"}` | `home`: navigate ViceTunes to its Home screen (or close the phone, per the app's own back rule). `wake`: ignore. Reply 200. |
| `input.touch_sequence` | Camera helper only | Normalised taps | Reply 200, ignore. |
| `apps.launch`, `apps.terminate` | Camera helper only | `{"bundle_id": ...}` | Reply 200, ignore. |
| `location.services`, `location.set` | GPS follower, every few seconds while the phone app is open | Enable flag, or latitude and longitude | Reply 200, ignore (or use the position if wanted). |

Rules for the shim.

- Answer every unknown method with HTTP 200 and an empty JSON object, never with an error status. The
  runner treats any non-200 as "the phone is not reachable" and retries *(inferred)*.
- The runner never sends two requests on one connection.
- The shim MUST bind only to loopback and tolerate many short connections (about 2.5 per second)
  *(inferred)*.
- The shim is what answers "always portrait", "home goes to Home", "unlock does nothing". An app may
  instead publish orientation in the header (`orientation_deg`) and leave the shim fixed at portrait.
- A v1 runner in raw mode (4.1) does not use `input.button` for the inputs that 4.2 routes (right
  mouse, Home, pad X): they are ring events or back inputs. `home` is only sent outside raw mode, as
  in v0.

## 7. Owner mutex `Local\GTA6_VPhone_Owner`

**Pocket-iOS has no mutex and no other named object besides the two mappings** (v0). Two apps started
together would both create the mappings (the second gets the first's), both write frames and both read
the same ring, with no warning. v1 adds the following rules, for ViceTunes and any other v1 phone app.

### 7.1 The mutex

1. At start, create the named mutex `Local\GTA6_VPhone_Owner` and try to take it **without waiting**
   (zero timeout). Hold it for the whole life of the process.
2. If another process already holds it, do not create or open the mappings. Show your own "Phone in
   use" message elsewhere (a toast, a log line, a tray icon) and exit or retry later. The phone already
   has an owner.
3. If the wait result says the previous owner died without releasing (abandoned), the app takes
   ownership and continues, then applies 7.2.
4. The mutex is **never taken on the render or input path.** It is held for the life of the process
   only. The runner does not use it.
5. A v0 app (Pocket-iOS) does not know this mutex. Two v1 apps cannot collide through it, but a v1 app
   and a v0 app can; 7.2 covers that.

### 7.2 Taking over an existing frame mapping

After the mutex, a starting app looks at the frame mapping if it already exists. The runner may still
hold it from a previous owner (section 1). A mapping with no `magic` is free: create it (2.3). For a
mapping with `magic` set:

| Header | Test | Verdict |
| --- | --- | --- |
| `proto_version >= 1` | `writer_pid` is this process, or is not a live process | **No live writer. Take over without any override.** Attach and continue `seq` (2.5). |
| `proto_version >= 1` | `writer_pid` is another live process | **In use.** Do not start. |
| `proto_version == 0` | `seq` changes within 2 seconds | **Live v0 writer. In use.** Do not start. |
| `proto_version == 0` | `seq` does not change for 2 seconds | **Stale v0 mapping, no live writer. Take over without any override.** Attach and continue `seq` (2.5). |

For a v0 header there is no pid to check, so the app watches `seq`: it reads `seq` at least ten times
per second for 2000 ms, and answers "live" the moment the value differs from the first reading. A
running Pocket-iOS publishes about 60 frames per second, so a live v0 writer cannot look stale
*(inferred)*. A v0 header whose `seq` is still 0 is judged the same way.

Notes.

- A v1 writer that is alive but idle is **not** stale: v1 writers publish only when something changed.
  Never judge a v1 mapping by `seq`.
- Process ids can be reused. A dead writer whose pid now belongs to another process looks live. The
  app SHOULD offer an explicit override (ViceTunes: `--force`) for that case, and for a v0 app that is
  alive but paused, which would look stale.
- After a takeover the old runner handles keep working: the runner sees `writer_pid` change and
  forgets its last `seq` (2.5), and the app discards stale ring events (3.5).

## 8. Versioning

The protocol has a single major version, carried by `proto_version` in the frame header: this document
is version 1. Revisions of this document (1.0, 1.1, ...) do **not** change `proto_version`; they only
add things that old peers ignore. A peer therefore never negotiates a minor version. It checks for a
feature by looking at the flag or kind that carries it.

**What a v1.x revision MAY add:**

- New event kinds (11 and up). Apps ignore kinds they do not know (3.2), so a newer runner can send
  them. A runner SHOULD send a new kind only after the app opted in with a new `app_flags` bit.
- New `app_flags` bits (3 to 31) and `host_flags` bits (4 to 31). Writers keep bits they do not know
  at zero; readers **MUST ignore bits they do not know**. A newer behaviour is switched on by the side
  that wants it (an `app_flags` bit asks, a `host_flags` bit announces), so an old peer never
  sees behaviour it did not ask for.
- New button ids and axis ids within kinds 6 to 8 (3.2). Apps ignore ids they do not know.
- Meaning for the reserved header bytes 44 to 47 and 56 to 63, and for new `pixel_format` or
  `orientation_deg` values. Until a revision defines them they are zero, and readers MUST ignore
  non-zero reserved bytes.
- New methods in the vphoned shim (section 6). Unknown methods already get a 200 and `{}`.

**What a v1.x revision MUST NOT do:** move or resize any existing field; change the meaning, range or
sign of an existing field, bit, kind or id; change a mapping's name or size; remove a rule that a
conforming peer relies on. A change like that is a new major version.

**Version 2** would be incompatible. It would use different object names (for example a `GTA6_VPhone2_`
prefix) so that v1 and v2 peers never read each other's memory, and a runner would open the object
names of the versions it supports. A v1 peer that finds a header whose `proto_version` is greater than
1 under the v1 names MUST treat the mapping as in use by something it does not understand and MUST NOT
write to it.

An app MUST be tolerant in what it reads (ignore unknown kinds, ids, bits and non-zero reserved
bytes) and exact in what it writes (reserved bits zero, `proto_version` 1).

## 9. Environment variables seen in Pocket-iOS

For reference. None is part of the protocol. (v0)

| Variable | Read by | Meaning |
| --- | --- | --- |
| `REIMS_VGPU_SHM` | The patched QEMU (the app) | If set, the app creates the two mappings and writes frames. Without it, it opens a normal window. |
| `VPHONE_VSOCK_PORT` | The runner | TCP port of the `vphoned` bridge. Default 4456. |
| `POCKET_IOS_RUNTIME_DIR`, `POCKET_IOS_VM_DIR` | The runner | Where the runner looks for the virtual iPhone runtime and disk if it has to start it. Not needed for external apps. |
| `VICTORY_PHONE_CMD`, `VICTORY_PHONE_TAP_FILE`, `VICTORY_PHONE_LOG`, `VICTORY_PHONE_SAVE` | The runner | Test hooks: a command file, a tap file, a log file, a save file. |
| `POCKET_GPS_ANCHOR`, `POCKET_GPS_SCALE` | The runner | GPS mapping. |

The Vodka port turns the runner side on with `LARP_PHONE_SHM=1`.

## 10. Verification status

Seen in game on Vodka v0.5.5 with the M0 patch (2026-12-11):

- The frame is picked up at 512 x 1024 BGRA with the v1 header, right way up with the right corners,
  also when the runner attaches to an already running app.
- Touch (kinds 0, 1, normalised 0 to 1) and raw keyboard events (kinds 2, 3) reach the app. Kind 10 is
  sent when the phone goes down or the window loses focus.
- `host_flags` bit 0 followed five up/down cycles of the phone.

Seen in game on Vodka 0.6.0 with the M1 patch (2026-12-11): raw mode keeps keyboard, mouse buttons and pad
from the game; pad buttons, sticks and triggers reach the app; the plain back rule of 4.2; hover and text.
Launcher mode: see 4.5.

Not tested in game, or not checked on its own:

| Item | Why |
| --- | --- |
| The pad's exact dead zones, Y sign and 0.02 filter of 4.3; the mouse wheel. | Values were not checked. |
| Right mouse in launcher mode. | 4.5. |
| Raw mode ends and kind 10 is sent when the app dies or clears `APP_WANTS_RAW`. | 4.1. |
| Frames written as plain sRGB look correct (no gamma shift). | Colour-space note in 2.2. |
| A restarted app that continues `seq` is picked up without skipped frames. | Section 2.5. |
| The runner opens both mappings when the app creates input first, then frames. | Section 1 ordering rule. |

## 11. Licence note

Pocket-iOS' `src/` files are GPL-3.0-or-later because they are changes to LarpCity. Its launcher, docs
and scripts are MIT. This protocol document describes behaviour and byte layouts as interface facts and
contains no source. The ViceTunes app is MIT and talks to the runner only through the shared memory and
port 4456. The runner-side code that implements this protocol in Vodka is GPL-3.0-or-later, like Vodka.
Write it fresh from this document (or from the runner's own needs), or with the Pocket-iOS author's
consent, and keep the attribution the licence asks for.

## Changelog

**1.0, addition of 2026-12-13.** Section 2.7: the optional radio station link (`app_flags` bit 3, header word 44
as a heartbeat, `host_flags` bits 5 to 8). Optional on both sides; no existing field changes.

**1.0, addition of 2026-12-13 (b).** Section 2.8: the optional now-playing mapping (title, artist, 256 x 256
cover, a sequence counter so a reader never sees a torn song). A separate mapping; the others are unchanged.

**1.0, addition of 2026-12-12.** Section 4.5: launcher mode. The app is opened from the game's home screen
and back at the top level returns there instead of closing the phone. Behaviour of the runner only; no new
fields, flags or event kinds.

**1.0 (M1, 2026-12-11).** First final version. Changes from the M0 draft:

- Section 4 (new): raw mode is defined by `APP_WANTS_RAW`, `APP_VISIBLE` and a live writer; `host_flags`
  bit 2 reports it. In raw mode the runner forwards all keys, mouse (touch, hover, wheel) and gamepad
  to the ring and blocks them from the game. Outside raw mode it forwards touch only and blocks
  nothing. (The M0 Vodka patch also forwarded keys outside raw mode; that is no longer the rule.)
- `app_flags` bit 2 `APP_AT_TOP_LEVEL`, and the back rule for pad B, Escape, Backspace and the right
  mouse button (4.2). The runner's "reserved escape chord" of the draft is removed.
- Press and release of a key or button get the same routing decision (4.2).
- Gamepad: button and axis id tables, stick Y positive = up, triggers 0 to 1, XInput standard dead
  zones, 0.02 change filter, exact 0 on centring (3.2, 4.3).
- Hover, wheel and text are sent only in raw mode; text is optional (3.2).
- `seq` and `seq_begin` skip 0 when they wrap (2.1, 2.3).
- On attach, `seq_begin` is set to `seq` first, then the identity fields, then a full frame is
  published (2.5).
- On attach to the input mapping the app sets `read_idx = write_idx` (3.5). Kind 10 handling and the
  rule to release everything when `host_flags` bit 1 or 2 falls (3.4).
- Taking over an existing mapping without an override: a dead v1 writer, or a v0 mapping whose `seq`
  does not move for 2 seconds (7.2).
- "Phone open" is `host_flags` bit 0 only; detection is runner-defined (section 5).
- Versioning section (8).
- The draft's [R]/[I]/[P] tags are replaced by v0 / v1 / inferred / confirmed markers.
