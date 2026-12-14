<p align="center">
  <img src="docs/images/banner.png" alt="ViceTunes: your Spotify on the phone and the car radio in GTA VI" width="100%">
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#does-it-work-with-my-game">Does it work with my game?</a> ·
  <a href="#light-on-memory">Memory</a> ·
  <a href="#why-not-a-normal-spotify-app">Why not a normal Spotify app?</a> ·
  <a href="#questions">Questions</a>
</p>

> **Beta.** Version 0.9 is for Vodka 0.7.2 and game build 1.0.2.1. Keep your original `vodka.exe`, and please
> [report problems](../../issues).

ViceTunes is a free mod that puts your own Spotify into GTA VI on PC. Open it on the in-game phone like any other
app, or get in a car and pick it on the radio wheel.

- **An app on the phone.** It has its own icon on the home screen. Your normal phone stays as it is.
- **A real radio station.** ViceTunes sits in the radio wheel and shows the song, the artist and the cover.
- **Your music.** Playlists, albums, liked songs, search and the queue.
- **Made for the controller.** Everything works with the phone's own buttons, including typing a search.
- **Works with your other devices.** See what plays on your computer or speaker, and move the music to the game or back.
- **Knows when you pause.** The music stops in the pause menu and goes on when you return.
- **Easy to set up.** One installer, one Spotify sign-in. No keys, no developer account, no other programs.

<p align="center">
  <img src="docs/images/screens.png" alt="Four screens: Now Playing, Search, Library and Queue" width="100%">
</p>
<p align="center"><sub>Real screens of the app, shown with made-up songs.</sub></p>

<!-- Pictures from the game go here before the release: home screen icon, radio wheel, driving. -->

## Does it work with my game?

| | What you need |
| --- | --- |
| **Game** | Your own copy of the Xbox Series version, build **1.0.2.1** |
| **Runner** | [Vodka](https://github.com/skuza-oss/vodka) **0.7.2**, with the changed `vodka.exe` that is in the ViceTunes download. The normal one cannot show ViceTunes yet |
| **Windows** | Windows 10 or 11, 64-bit |
| **Graphics card** | NVIDIA GeForce RTX. That is the only kind ViceTunes was tested on. Newer Vodka versions also have experimental AMD support |
| **Spotify** | Your own account. Tested with Premium; a free account is not tested. Set Spotify to English if play or device buttons do not react; other languages are not tested |

On another game build the radio station and the stop in the pause menu stay off, because they are made for exactly
this build. The phone app has not been tested there. Other runners, such as LarpCity, do not work.

## Install

1. Download the zip from the [Releases](../../releases) page and extract it. Close the game and the Vodka launcher.
2. In your Vodka 0.7.2 folder, rename `vodka.exe` to `vodka-original.exe`. Copy in the `vodka.exe` from the download's
   **Vodka 0.7.2 with ViceTunes** folder.
3. Open **Install-ViceTunes.exe** and choose your Vodka folder.
4. Sign in to Spotify in the window that opens.
5. Open the Vodka launcher and start the game.

If you update Vodka, the update puts the normal `vodka.exe` back and ViceTunes disappears from the phone. Wait for a
matching ViceTunes release first.

<p align="center">
  <img src="docs/images/installer.png" alt="The installer: choose your game folder" width="70%">
</p>

You do not need administrator rights. To update or remove ViceTunes, open the installer again. If something does not
work, choose **Check my setup**. More help: [docs/install.md](docs/install.md).

ViceTunes does not change the game's shaders. The first start with the changed `vodka.exe` can take longer while Vodka refreshes
its own list.

## Light on memory

GTA VI needs your memory more than a music player does. ViceTunes shows none of Spotify's website, turns off the parts
it does not need and hands memory back to Windows while you play.

| | Average memory in use | Graphics memory |
| --- | --- | --- |
| Music playing, phone away | **125 MB** | 0 MB |
| Music playing, ViceTunes open | **186 MB** | 0 MB |
| Paused | **88 MB** | 0 MB |

An earlier version of ViceTunes, without the latest savings, averaged 238 MB while playing.

<details>
<summary>How this was measured</summary>

Private working set of ViceTunes and all its browser processes together, on one PC, in short runs. It moves up and down:
between about 30 and 310 MB while playing, and once 405 MB for a moment in the game. Windows also keeps about 450 to
500 MB reserved for it, most of which is not in active memory. You can measure it yourself with
`scripts/web-measure.ps1`.
</details>

## Why not a normal Spotify app?

We wanted to build a small Spotify player of our own. Spotify does not leave a way to do that for a free mod:

- A new app may have [at most 5 users](https://developer.spotify.com/blog/2026-02-06-update-on-developer-access-and-platform-security).
- More users are only for
  [established apps that fit Spotify's plans](https://developer.spotify.com/blog/2025-04-15-updating-the-criteria-for-web-api-extended-access).
  The published criteria asked for a registered company with at least 250,000 users a month.

A new mod cannot meet that. The other way would be to make every player create their own Spotify developer app and copy
keys around, and we did not want that either.

So ViceTunes uses the one player everybody may open: Spotify's own web player. It runs hidden, signed in with your
account, and ViceTunes draws its own screens for the phone. That costs more memory than a player of our own would, so
we put a lot of work into keeping it small.

<p align="center">
  <img src="docs/images/how.png" alt="Spotify's web player plays the sound, ViceTunes draws the screens, Vodka shows them in the game" width="100%">
</p>

**What ViceTunes does not do:** it does not read your password or login tokens, download music, block ads, or unlock
Premium features. Your login stays on your PC, in the hidden browser's own folder.

**Please know the risk.** Spotify has not approved ViceTunes, and its rules do not allow automating its service. Spotify
could change its website and break ViceTunes, or restrict an account that uses it. Use it only if you accept that.

## Questions

<details>
<summary>Can I get banned from GTA Online?</summary>

ViceTunes is made for story mode on Vodka. Do not use mods online.
</details>

<details>
<summary>Does it play music from my stream or video?</summary>

ViceTunes plays through Windows like any other program, so recordings can pick it up. The music belongs to its
artists, and videos with it can be muted or blocked.
</details>

<details>
<summary>How do I sign in again, or with another account?</summary>

Close the game, press Windows + R and run `"%LOCALAPPDATA%\ViceTunes\vicetunes.exe" --web-login`.
</details>

<details>
<summary>Something in the app says Spotify changed its page</summary>

ViceTunes could not find something on Spotify's website. Try again first. If it stays, look for a new version.
</details>

## Use it in your own project

You can use, change and share ViceTunes, also in paid projects. The one thing we ask is credit: say
**"Based on ViceTunes"** with a link to this page, where your users can see it. The full text is in [LICENSE](LICENSE).

If you make a runner or another phone app, the [protocol](docs/protocol.md) and its small library in
`crates/vphone-proto` are under the MIT License, so no credit line is needed beyond that licence's own notice.

For developers: [how to build it](docs/building.md) · [licences of everything inside](docs/licensing.md)

The source of the changed Vodka (GPL-3.0) is a zip on the [Releases](../../releases) page

## Thanks

- [Vodka](https://github.com/skuza-oss/vodka) by skuza and everybody whose work it builds on
- [GTA-VI-Spotify-Radio](https://github.com/c4k3ss/GTA-VI-Spotify-Radio) by c4k3ss, the base of the radio station (MIT)
- [Slint](https://slint.dev), which draws the screens

<p align="center">
  <a href="https://slint.dev"><img src="https://img.shields.io/badge/Made%20with-Slint-2379F4" alt="Made with Slint"></a>
</p>

<sub>ViceTunes is a fan project. It is not affiliated with or approved by Spotify, Rockstar Games, Take-Two Interactive
or Vodka. All names belong to their owners. This repository contains no game files.</sub>
