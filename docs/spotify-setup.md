# Spotify setup

ViceTunes talks to Spotify through the official Web API. Spotify limits each developer app to a
handful of users (see "Limits"), so ViceTunes ships **without** a Client ID: you create your own
free developer app once (about two minutes) and paste its Client ID into the setup page.

You need **Spotify Premium**. Spotify requires it for developer apps in Development Mode, and
playback control and in-app playback need it as well.

## One-time setup

1. Run `vicetunes login`. It opens the setup page at `http://127.0.0.1:43821/` in your browser
   (in the game, the phone's setup screen opens the same page).
2. **Create the app.** Open the [Spotify developer dashboard](https://developer.spotify.com/dashboard),
   log in, click **Create app**.
   - App name and description: anything (for example `ViceTunes`).
   - **Redirect URI:** `http://127.0.0.1:43821/callback`. Type it exactly like that.
     Spotify rejects `localhost`, so it has to be the numeric address `127.0.0.1`. The port and the
     path have to match character for character.
   - **APIs used:** tick **Web API**.
   - Accept the terms and save.
3. Open the app's **Settings** and copy the **Client ID** (32 hex characters). It is not a secret.
   You never need the Client Secret; ViceTunes does not ask for it.
4. Paste the Client ID into step 3 of the setup page and press **Save**.
5. Press **Log in with Spotify**. Spotify shows what ViceTunes may do; press **Agree**. You land on
   a "You are logged in" page and can close the tab.

The Client ID is saved in `%APPDATA%\ViceTunes\config.toml`. The login itself (refresh token and a
cached access token) is saved in `%APPDATA%\ViceTunes\tokens.bin`, encrypted with Windows DPAPI for
your Windows user, so another Windows user (or a copied file on another PC) cannot read it.
`VICETUNES_HOME` replaces the whole `%APPDATA%\ViceTunes` folder if set.

If Spotify later revokes the login (you pressed "Remove access" on your Spotify account page, or the
token expired for good), ViceTunes drops the stored tokens and asks you to log in again.

### If something goes wrong

| What you see | Cause and fix |
| --- | --- |
| Spotify page says `INVALID_CLIENT: Invalid redirect URI` | The redirect URI in the dashboard is not exactly `http://127.0.0.1:43821/callback` (typo, trailing slash, `localhost`, or you did not press **Save** in the dashboard). |
| Spotify page says `INVALID_CLIENT: Invalid client` | The Client ID is wrong. Copy it again from the app's Settings. |
| Setup page: "cannot start the setup server on 127.0.0.1:43821" | Another program (or a second ViceTunes) uses port 43821. Close it and run `vicetunes login` again. |
| Login works but every command says 403 "not registered" | The Spotify account is not on your app's user list. See "Limits". |
| 403 `PREMIUM_REQUIRED` | The account that is logged in is not Premium. |
| 429 `QUOTA_EXCEEDED` | Your developer account used up its Development Mode quota (shared by all your Client IDs). Wait for the time ViceTunes prints; it does not retry on its own. |

## Limits of Development Mode

- **Premium:** the owner of the developer app needs Premium.
- **5 users per Client ID:** only five Spotify accounts can log in through one Client ID. Add them
  under your app's **Settings > User Management** (name and the email of the Spotify account).
  Anyone else who tries gets a 403. Friends who want to use ViceTunes create their own app.
- **Shared quota:** since July 2026 up to 25 Client IDs per developer account share one request
  quota. ViceTunes keeps its request rate low (it polls playback state every 5 s at most).
- **Search:** at most 10 results per request (default 5). ViceTunes pages through results itself;
  `offset + limit` may not pass 1000.
- **Fewer endpoints:** since February 2026 there is no recommendations, audio-features, artist top
  tracks or bulk "get several" endpoints, and `GET /me` no longer reports `product` or `country`.
  ViceTunes does not use any of them.
- **Other people's playlists:** playlist contents are only returned for playlists you own or
  collaborate on; Spotify-owned editorial playlists answer 404 (docs: `GET /playlists/{id}/items`).

## Scopes (what ViceTunes asks for, and why)

| Scope | Why |
| --- | --- |
| `playlist-read-private` | List your playlists and the tracks in them (`GET /me/playlists`, `GET /playlists/{id}/items`). |
| `playlist-read-collaborative` | Include collaborative playlists in your list. |
| `user-library-read` | Your saved albums and Liked Songs (`GET /me/albums`, `GET /me/tracks`). |
| `user-read-playback-state` | What is playing, shuffle/repeat state, the Connect device list, the queue. |
| `user-modify-playback-state` | Play, pause, skip, seek, volume, shuffle, repeat, add to queue, move playback to another device. |
| `user-read-currently-playing` | The current track (`GET /me/player/currently-playing`). |
| `streaming` | Only used by the experimental `vicetunes librespot-login --own-token`, which tries to log the built-in player (librespot) in with this token. It does not work for the normal case: since August 2026 Spotify rejects tokens of third-party Client IDs for librespot, which logs in through its own flow (`vicetunes librespot-login`, see [M3](milestones/M3.md)). It may be dropped from the login after the experiment. Requires Premium. |

Not requested, on purpose:

- `user-read-private` and `user-read-email`: Spotify no longer returns `product`, `country` or
  `email` to Development Mode apps, so these scopes would only widen the consent screen. Premium
  is detected when a Premium-only action (playback command, librespot login) is refused.
- Any write scope for playlists or library: ViceTunes v1 only reads them.

## How the login works (for the curious)

Authorization Code flow with PKCE, no client secret:

1. The setup page sends your browser to `accounts.spotify.com/authorize` with a fresh random
   `state`, a fresh PKCE `code_challenge` (SHA-256 of a random 86-character verifier) and the scopes above.
2. Spotify redirects to `http://127.0.0.1:43821/callback?code=...&state=...`. ViceTunes checks the
   `state` (one use, constant-time compare) before doing anything else.
3. It posts the code and the verifier to `accounts.spotify.com/api/token` and stores the result.
4. The access token (1 hour) is refreshed automatically a minute before it expires, and again once
   if the Web API answers 401. Spotify sometimes rotates the refresh token; ViceTunes stores the new
   one when it does.

The setup server listens on `127.0.0.1` only, answers only requests whose `Host` is
`127.0.0.1:43821`, requires a per-run token in every form (so a web page you happen to have open
cannot change your Client ID or start a login), and sends a strict Content-Security-Policy. It runs
only while `vicetunes login` (or, later, the setup screen) is active.

## Why not `rspotify`?

`rspotify` 0.16 does follow the February 2026 changes (it accepts both `items` and `tracks`), but we
use our own small client (`reqwest` with rustls, `serde`, in `crates/app/src/api`) because:

- We need exact control over errors: a 403 must become "Premium required" or "user not registered
  (5-user limit)", a 429 body with `reason: QUOTA_EXCEEDED` must never be retried, and a 401 must
  refresh and retry exactly once. `rspotify` returns opaque client errors for all of these.
- Spotify keeps removing and renaming response fields. Our models make everything non-essential
  optional and ignore unknown fields, so a surprise cannot break a whole screen.
- We only call about 20 endpoints; a hand-written client is smaller than `rspotify`'s dependency
  tree, and all API churn stays in one module (a plan rule).

## Endpoint reference used by ViceTunes (checked 2026-12-11)

| Call | Endpoint |
| --- | --- |
| profile | `GET /me` |
| playlists | `GET /me/playlists` (limit 50) |
| playlist contents | `GET /playlists/{id}/items` (limit 100; entries carry `item`, deprecated `track`) |
| saved albums | `GET /me/albums` |
| Liked Songs | `GET /me/tracks` |
| search | `GET /search` (limit 1 to 10) |
| playback state | `GET /me/player` (204 when idle) |
| current track | `GET /me/player/currently-playing` |
| devices | `GET /me/player/devices` |
| transfer | `PUT /me/player` body `{"device_ids":[id],"play":bool}` |
| play / pause | `PUT /me/player/play`, `PUT /me/player/pause` |
| next / previous | `POST /me/player/next`, `POST /me/player/previous` |
| seek / volume | `PUT /me/player/seek?position_ms=`, `PUT /me/player/volume?volume_percent=` |
| shuffle / repeat | `PUT /me/player/shuffle?state=`, `PUT /me/player/repeat?state=off\|track\|context` |
| queue | `GET /me/player/queue`, `POST /me/player/queue?uri=` |

Saving to the library (`PUT /me/library`) and creating playlists (`POST /me/playlists`) are the
new-style endpoints for later versions; M2 does not call them.
