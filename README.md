<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/lockup-on-dark.png">
    <img src="assets/brand/lockup.png" alt="Hootkey" width="360">
  </picture>
</p>

<p align="center"><strong>Click anything on screen with the keyboard.</strong></p>

Hootkey is an open-source app that puts the mouse away. Press the hotkey, and a short label appears on every clickable thing on screen. Type a label, and the click happens.

- **Fast.** Hints appear in a few dozen milliseconds, because Hootkey finds what's clickable before you ask.
- **Sees what accessibility misses.** Hints come from the system's accessibility APIs, and a small on-screen reader fills the gaps in apps that don't describe themselves, such as canvas UIs and some Electron apps.
- **Local and private.** Everything runs on your machine. No telemetry, no network calls.
- **Your keyboard.** Labels use the home row first and follow your layout, so QWERTY, Dvorak, Colemak and non-English layouts all work.

The name is "hotkey" plus an owl's hoot. Owls hunt mice.

## Using it

1. Press the **hotkey**.
2. Type a label to click it. Hold **Shift** on its last key for a right click, **Ctrl** for a double click, or **Alt** (**Option** on macOS) to only move the cursor there.
3. **Esc** cancels.

Hootkey writes its settings to `config.toml` on first start: `%APPDATA%\Hootkey\config.toml` on Windows, `~/Library/Application Support/Hootkey/config.toml` on macOS. Change the hotkey, the label keys or the labels' look there, then choose "Reload config" in Hootkey's tray or menu-bar menu.

## Status

Hootkey is early, and there are no releases yet; to try it, build it from source. Windows comes first, macOS is close behind, and Linux comes later. [docs/PLAN.md](docs/PLAN.md) has the current milestone.

## The owl

<img src="assets/brand/app-icon/app-icon-1024.png" alt="Hootkey's app icon: a filled black owl on owl yellow" width="112" align="left">

Hootkey's mark is a little owl drawn in one line. It keeps its eyes open while Hootkey is on, fills in while hints are showing, and closes its eyes when Hootkey is off. It watches the screen, never you.

[assets/brand/](assets/brand/README.md) has the mark, the app icons, the colours and how to use them.

<br clear="left">

## Building and contributing

Everything builds inside a devcontainer, with Windows and macOS binaries cross-compiled from it. [CONTRIBUTING.md](CONTRIBUTING.md) has the setup, the checks CI runs and the code rules.

To understand the project, start with these:

- [docs/BRIEF.md](docs/BRIEF.md): what Hootkey is for, and how it's meant to work.
- [docs/PLAN.md](docs/PLAN.md): the milestone under way.
- [docs/DECISIONS.md](docs/DECISIONS.md): every design decision, with the measurements behind it.
- [docs/MODELS.md](docs/MODELS.md): the models and datasets, with their licences.

## Licence

Hootkey is licensed under [GPL-3.0-or-later](LICENSE). Contributors sign a [contributor licence agreement](CLA.md) once, before their first pull request is merged. Third-party code and fonts, such as Nunito under the SIL Open Font License, are listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
