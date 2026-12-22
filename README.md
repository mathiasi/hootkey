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

## Installing

Download the zip for your system from [Releases](https://github.com/mathiasi/hootkey/releases). Windows and macOS on Apple silicon have builds; Linux comes later.

- **Windows:** unzip all of it anywhere and run `hootkey.exe`. Hootkey isn't code-signed yet, so the first time, SmartScreen may say "Windows protected your PC": choose **More info**, then **Run anyway**.
  - **Keep the `models` folder beside `hootkey.exe`,** and replace both when you update. "Camera" in the tray needs it, and doesn't work in a download of 0.5.0 or older, which came without it. It's off until you switch it on, and works once you've chosen "Calibrate camera" there: with two or more monitors and a webcam, the monitor your head is turned to gets the shortest labels.
  - **"Camera" also needs Microsoft's Visual C++ runtime,** which many other programs install. If Hootkey says that ONNX Runtime didn't load, or that the runtime is too old, install [the newest one for x64](https://aka.ms/vc14/vc_redist.x64.exe). The rest of Hootkey works without it, except in a download of 0.5.0 or older, which doesn't start.
  - **On an N edition of Windows,** "Camera" needs Microsoft's [Media Feature Pack](https://support.microsoft.com/en-us/windows/media-feature-pack-for-windows-n-8622b390-4ce6-43c9-9b42-549e5328e407), which those editions leave out. Search for "Optional features" in Settings, add **Media Feature Pack** there, and restart Windows. Hootkey itself starts without it.
  - **Apps running as administrator** get no hints from this build, and the hotkey does nothing while one is in front. Windows keeps normal programs out of them. A second build that you sign yourself gets them, and [CONTRIBUTING.md](CONTRIBUTING.md#the-uiaccess-build-on-windows) shows how.
- **macOS 14 or later:** unzip it and move `Hootkey.app` to Applications. Hootkey isn't notarised yet, so the first time you open it, macOS refuses. Then go to System Settings → Privacy & Security, choose **Open Anyway**, and open it again. Hootkey then asks for Accessibility, which it can't do without (macOS 27.3 calls it System & App Protection Override: add Hootkey there with **+** and choose **Override System Protections**, since single apps aren't enough; if it's listed for single apps, remove it first), and once for Screen Recording, which is optional: with it, Hootkey also finds buttons that an app doesn't describe, by looking at the screen. What it sees stays in memory. Switching "Camera" on, in the menu or with `gaze = "on"` in the config, or calibrating it, asks once for the camera. An update keeps the permissions you gave the version before.

`SHA256SUMS.txt` on each release lists the zips' checksums.

## Using it

1. Press the **hotkey**: **Caps Lock** by default. On macOS, Hootkey maps Caps Lock to F18 while it listens and puts it back when it stops, so **Shift + Caps Lock** switches caps lock. A config written by Hootkey 0.2 on macOS says `hotkey = "Cmd+Shift+Space"`; change it to `"CapsLock"` to switch.
2. Type a label to click it. Hold **Shift** on its last key for a right click, **Ctrl** for a double click, or **Alt** (**Option** on macOS) to only move the cursor there.
3. **Esc** cancels. So does clicking or scrolling, or another app, Space or desktop coming to the front. Just after the hints show, Hootkey notes the window under each label. If that window has since moved or gone, or another is over it, typing the label clicks nothing.

Hootkey writes its settings to `config.toml` on first start: `%APPDATA%\Hootkey\config.toml` on Windows, `~/Library/Application Support/Hootkey/config.toml` on macOS. Change the hotkey, the label keys or the labels' look there, then choose "Reload config" in Hootkey's tray or menu-bar menu. If Hootkey can't use a value, such as a key it doesn't know or a number written as text, it uses that value's default instead and puts a dot on the owl. A setting it doesn't know is ignored, with the dot too. Two actions with the same modifier bring the dot as well, and only one of them works: a right click before a double click, and either before a move. The log says which.

**Which webcam?** On Windows, "Calibrate camera" in the tray picks an external webcam if one is plugged in, else the computer's own, and shows its name. Hootkey then reads only that one until you calibrate again. To use another, set `camera` in the config to a part of its name, choose "Reload config" and calibrate again.

**Hints in odd places?** On macOS, tick "Save hints at each hotkey" in Hootkey's menu and use Hootkey as usual. Each hotkey that shows hints then saves `hints-<time>.json` in the log folder ("Open log folder" in the menu), and the newest 20 are kept: each hint's label and place, and the front window's elements with their roles and frames, never titles or text. A hotkey that hides the hints saves nothing, and neither does one pressed while the last save is still being written, which can take half a second on a big page; the log says "hints not saved" then. When hints land oddly, attach the file from that moment to an issue, with a screenshot of the hints if you can. Untick it when you're done.

**What Hootkey writes down.** Each time the hotkey shows hints, or finds nothing to hint, Hootkey adds a line to `invokes.jsonl` in its log folder: `%LOCALAPPDATA%\Hootkey\logs` on Windows, `~/Library/Logs/Hootkey` on macOS. If the hotkey fails, only the daily log says why. None of it leaves your computer.

- **In a line:** when it was, the executable names of the app in front and of the one you clicked in, the monitor, how many hints there were, how it ended and how long each step took. Both say what chose the monitor and, with the camera on, which way your head was turned. Windows adds the kind of window you clicked in, and macOS where you clicked and on what kind of element. Never window titles, text or pixels. `hootkey report` sums the lines up.
- **How much is kept:** at 5 MB, which is several thousand lines, the file is renamed to `invokes.1.jsonl`, replacing the one before, and a new one starts. So at most 10 MB is kept, with no limit on how old a line can be.
- **Beside it:** `exits.jsonl`, with a line for each crash or hang Hootkey noticed in itself, is kept the same way. The daily logs, `hootkey.<date>.log`, name apps too: the one in front each time you use the hotkey, and once a minute each app whose windows Hootkey read to find what's clickable, also when you didn't press it. The newest 14 are kept.
- **To clear all of it,** quit Hootkey and delete the files in the log folder.

## Status

Hootkey is early. Windows comes first, macOS is close behind, and Linux comes later. Each release's notes, and `CHANGELOG.md`, list what it changed. One milestone is under way: choosing the monitor by where your head turns, with a webcam, first on Windows and then on macOS ([docs/plans/M4.md](docs/plans/M4.md)). The last one done is vision on macOS ([docs/plans/M3.md](docs/plans/M3.md)).

## The owl

<img src="assets/brand/app-icon/app-icon-1024.png" alt="Hootkey's app icon: a filled black owl on owl yellow" width="112" align="left">

Hootkey's mark is a little owl drawn in one line. It keeps its eyes open while Hootkey is on, fills in while hints are showing, and closes its eyes when Hootkey is off. It watches the screen, never you.

[assets/brand/](assets/brand/README.md) has the mark, the app icons, the colours and how to use them.

<br clear="left">

## Building and contributing

Everything builds inside a devcontainer, with Windows and macOS binaries cross-compiled from it. [CONTRIBUTING.md](CONTRIBUTING.md) has the setup, the checks CI runs and the code rules.

To understand the project, start with these:

- [docs/BRIEF.md](docs/BRIEF.md): what Hootkey is for, and how it's meant to work.
- [docs/PLAN.md](docs/PLAN.md) and [docs/plans/](docs/plans/): each milestone's plan, with what was measured.
- [docs/decisions/](docs/decisions/): every design decision, one file each, with the measurements behind it. [docs/DECISIONS.md](docs/DECISIONS.md) says how they are named and added.
- [docs/MODELS.md](docs/MODELS.md): the models and datasets, with their licences.

## Licence

Hootkey is licensed under [GPL-3.0-or-later](LICENSE). Contributors sign a [contributor licence agreement](CLA.md) once, before their first pull request is merged. Pull requests open to everyone once the CLA is in force; until then, please open an issue. Security problems go to [SECURITY.md](SECURITY.md) instead. Third-party code and fonts, such as Nunito under the SIL Open Font License, are listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md); the licences of the Rust crates built in are in `THIRD_PARTY_CRATES.txt`, in the zips of releases after 0.5.0.
