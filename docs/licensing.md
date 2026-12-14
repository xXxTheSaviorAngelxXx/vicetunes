# Licensing and attribution

ViceTunes' own code is under the ViceTunes License (`LICENSE`): free to use, change and share with the credit
"Based on ViceTunes" and a link. `crates/vphone-proto` is MIT. The binary also contains:

## Slint (user interface toolkit)

Slint 1.19 is offered under `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR
LicenseRef-Slint-Software-3.0`. ViceTunes uses the **Royalty-free Desktop, Mobile, and Web
Applications License 2.0** (full text in the `slint` crate, `LICENSES/`). It lets us distribute
`vicetunes.exe` free of charge as a desktop application, and our own code keeps its own licence (taking the
GPL option would make the whole binary GPL). Conditions that matter to us:

* **Attribution.** Either show the `AboutSlint` widget in an About screen reachable from the top-level
  menu, or put the "Made with Slint" badge on a public web page, preferably where the binary is
  downloaded. We do the first: Devices tab, "About ViceTunes" row, which opens a screen with the
  unmodified `AboutSlint` widget (`crates/app/ui/app.slint`, `AboutScreen`). When a download page
  exists it should carry the badge too.
  The setup window of `Install-ViceTunes.exe` uses Slint too and does the same: its sidebar has an
  "About" button that opens a page with the unmodified `AboutSlint` widget
  (`crates/installer/ui/installer.slint`, `AboutPage`).
* Desktop use only (not embedded systems), and we must not expose Slint's API to others. Both hold.
* The licence is not transferable to someone who redistributes under other terms; forks that want
  the royalty-free grant must accept the licence themselves.

`AboutSlint` draws small text (10 px); that is the widget's own rendering and is left as is.

## Fonts (embedded in the binary)

* Inter (`assets/fonts/Inter-Regular.ttf`, `Inter-SemiBold.ttf`): SIL Open Font License 1.1,
  `assets/fonts/OFL-Inter.txt`. `Inter-SemiBold.ttf` differs from upstream only in its `name`
  table (see `scripts/font-semibold-family.pl`); Inter declares no Reserved Font Name.
* Space Grotesk (`assets/fonts/SpaceGrotesk-Bold.ttf`): SIL Open Font License 1.1,
  `assets/fonts/OFL-SpaceGrotesk.txt`.

## Rust crates

Everything else is permissively licensed Rust crates; run `cargo license` (or `cargo deny`) before a
release to produce the list.
