# M1 plan: accessibility-only hints on Windows

Status: **done, signed off 2026-11-24.** Approved 2026-11-10, with the answers to its open questions at the end. M0's plan, done and signed off on 2026-11-10, is in [plans/M0.md](plans/M0.md). Its core types, threads and pinned versions still hold unless this plan says otherwise.
- **Built:** steps 1–7, with decisions D-013 to D-016.
- **Measured:** step 8's run on all three monitors; p95 from hotkey to first painted hint is 22.1 ms.
- **Left for later:**
  - Windows' own popups and elevated apps, with `uiAccess` (see Risks)
  - double hints in VS Code's file list and on File Explorer's icons (step 8)
  - Alt-Tab counts as a full-screen app, so the overlay hides for a moment
  - Ctrl+Alt+Del while hints are showing can leave a modifier stuck
  - two threads wake about 60 times a second while idle; the cost isn't measured
  - `scripts/measure-run.ps1` measures only the cursor's monitor and closes every File Explorer window at `C:\Windows`
- **Not tested:** the stuck-modifier fix with admin prompts and apps, `restore_cursor`, and reloading the config.
- **Unexplained:** Hootkey disappearing on 2026-11-17, and two cancelled invokes in File Explorer on 2026-11-23.

## Goal

From the brief: a global hotkey, a keyboard grab, a cached accessibility provider, label assignment, the overlay, clicks via enigo, and Esc to cancel.

**Done when:** you can click through File Explorer, Chrome and VS Code with hints, and the logged p95 from hotkey to first painted hint is under 100 ms (the aim is under 50 ms).

Also in M1, from the brief's must-haves:
- all four actions: left click, right click, double click and move cursor
- layout-aware labels, home-row keys first
- all three monitors, including the 150% panel

Not in M1:
- vision and capture (M2), gaze (M4)
- elevated apps, which need `uiAccess`, a signed binary and Program Files
- Windows' own popups, such as notifications, which also wait for `uiAccess` (see Risks)
- a settings UI (open question 3), an installer, autostart
- macOS and Linux backends; they keep compiling, with mocks, so CI stays green on all three OSes

## What using it looks like

1. You press the hotkey. Labels appear on every clickable element on all three monitors, and the monitor with the cursor gets the shortest ones.
2. You type a label. On its last key, the action happens and the hints go away.
   - The label alone left-clicks. Holding a modifier on the last key picks another action: Shift right-clicks, Ctrl double-clicks, and Alt only moves the cursor. The modifiers are set in the config file.
   - Hints that no longer match disappear as you type, and the typed part of the rest is dimmed.
   - Backspace takes back a key. Esc, or the hotkey again, cancels. A key that matches no label is ignored.
3. Nothing ever takes focus from the app you're in, so its open menus and dropdowns stay open (checked in Spike A).

## Architecture

One process for now: `hootkey.exe`, from a new binary crate, `crates/hootkey`. The Tauri settings process from the M0 answers waits until there are settings worth a UI, at the latest calibration in M4 (open question 3). The threads build on D-002 and the Spike A harness:

| Thread | Does |
| --- | --- |
| main (UI) | Win32 message loop; runs the engine; owns the tray icon; injects clicks |
| keyboard hook | `WH_KEYBOARD_LL`; detects the hotkey, swallows keys while grabbed, posts to main |
| one per monitor | the native overlay (D-011): DirectComposition, Direct2D and DirectWrite, on the monitor's GPU |
| accessibility worker | UI Automation (MTA, owns no windows); keeps the per-window snapshots fresh |
| WinEvent listener | `SetWinEventHook`, out of context; tells the worker which windows changed |

The hook posts to a message-only window on the main thread, as in the spike. There, the always-visible overlay had its hints rendered and presented (t1) 1.3–2.1 ms after the hotkey, at p50.

### Accessibility provider (UI Automation)

This is M1's main unknown, so Spike C measures it first (see Steps).

- **Which windows:** every visible top-level window on any monitor, in z-order. That includes open menus and popups (they are top-level windows too) and the taskbar. Excluded are minimised and cloaked windows (`DWMWA_CLOAKED`, for other virtual desktops and suspended apps), windows the mouse clicks through (layered and transparent, like our own overlays), and windows outside every monitor, such as ones left on a monitor that was unplugged (D-015).
- **One cached query per window:** `FindAllBuildCache` over the window's subtree with the `uiautomation` crate.
  - The condition: control elements that are not off-screen.
  - The cache request: bounding rectangle, control type, enabled, and whether the Invoke, Toggle, SelectionItem and ExpandCollapse patterns are available. Keyboard-focusable was dropped, since the clickable rule doesn't use it. Element mode is "none", so no live references are kept.
- **Clickable means:** an interactive control type (button, hyperlink, menu item, tab item, list item, tree item, check box, radio button, combo box, edit, data item, split button, header item), or an element with one of those patterns. It also has to be enabled and have a non-empty area inside its window. When a container exactly covers a single clickable child (each edge within 2 px), only one of them is kept, preferring a specific role.
- **Click point:** the centre of the largest part of the element that its window shows and the windows above it leave visible. UIA's `GetClickablePoint` is a live cross-process call, so it isn't used.
- **Freshness:** snapshots are cached per window and never walked on the hotkey path, as the brief requires.
  - A window's WinEvents schedule a walk of it 150 ms after the last one, but no later than 1 s after the first, and two walks of one window start at least 500 ms apart (D-013, D-015). Capture changes and caret and cursor moves are ignored.
  - When a window only moves, its cached elements move along with it. A change of size schedules a walk.
  - Scrolling and page changes inside a browser fire no reliable window events. Spike C shows how stale that leaves hints. One option, decided with Spike C's numbers: refresh the foreground window when the hotkey fires, and use the result for the next invoke.
- **Occlusion:** when the hotkey fires, an element is dropped if its click point lies on a different top-level window (`WindowFromPoint`). That is cheap per element, and Spike C measures it for a full screen.
- **Timeouts:** UIA's connection and transaction timeouts are set low (`IUIAutomation2`), so a hung app can't stall the worker for UIA's default 20 s. A window whose walk hits the limit, or whose app is hung (`IsHungAppWindow`), keeps its old snapshot, marked incomplete, and is retried after 5 s, doubling up to 60 s.

### Labels

- **Mixed lengths, still prefix-free.** The highest-ranked elements get the shortest labels.
  - Ranking: the cursor's monitor first, then distance from the cursor. Gaze replaces the monitor part in M4.
  - The label set is built by repeatedly splitting the lowest-ranked label into one label per key, until there are enough. This replaces M0's equal-length `labels::assign`.
- **Alphabet:** ten keys, the home row first and then G and H (D-013). Spike C found 640 visible elements across the three monitors, more than the 512 labels that eight keys give in three keystrokes. Ten keys give 1,000.
- **Layout-aware:** keys are matched by scan code, so typing works the same on every layout. What each key prints is read from the foreground window's layout when the hotkey fires (`ToUnicodeEx` without touching the keyboard state), so a Danish keyboard shows Æ where QWERTY shows ;.
- **Unit tests** (from the brief): prefix-freeness at every count, the shortest labels going to the highest ranks, ranking, and narrowing while typing.

### Keyboard

- The hook detects the hotkey itself, from scan codes and its own modifier state, then swallows it and sets the grabbed flag. Keys typed straight after the hotkey are therefore swallowed even before the engine reacts (the M0 trait already says so).
- While grabbed, every key event is swallowed, modifiers included. A key that went down during the grab also has its key-up swallowed after the grab ends, so no key is left stuck.
- The callback only posts a message and returns. Windows silently removes a low-level hook that is slow too often (`LowLevelHooksTimeout`), so the hook thread does nothing else.
- The default hotkey is Caps Lock (D-014). For a configured hotkey with Alt or the Windows key, the hook holds back that key's release, injects a harmless key, then releases it, as AutoHotkey does.
- Over elevated windows the hook sees nothing until `uiAccess` arrives (later). The log records it.

### Overlay

The Spike A native overlay (D-011) moves into `hootkey-overlay` as the Windows backend:
- one window per monitor, with its D3D11 device on the GPU that drives that monitor and its own render thread
- always visible, with "hide" meaning an empty frame
- cached DirectWrite layouts, one prewarm frame at startup

New for M1:
- **Drawing:** real label text, the typed prefix dimmed, and non-matching hints removed. Each label sits at its element's top-left corner, kept on screen.
- **Full-screen apps:** on a monitor where the foreground window covers the whole monitor, the overlay presents an empty frame and hides its window. A hotkey there renders, then shows.
- **Display changes:** the overlays are rebuilt on `WM_DISPLAYCHANGE` and on DPI changes. Docking and undocking the laptop counts.
- **Text warm-up:** at startup, each render thread lays out and draws every label text the alphabet can produce: 1,110 texts of 1 to 3 keys, with the current layout's glyphs. Measured 2026-11-14 on the laptop panel alone (2560×1600 at 150%), with 200 hints, from the show call to the compositor:

  | | Startup | First show | Second show |
  | --- | --- | --- | --- |
  | Without warm-up | 68 ms | 15.7 ms (39.5 ms in an earlier run) | 4.7 ms |
  | With warm-up | 70 ms | 3.1 ms | 3.6 ms |

### Input

- enigo 0.6.1 (D-012), in a process that is per-monitor DPI aware (v2) through its manifest.
- Each action moves, then clicks. Restoring the cursor afterwards is a setting, off by default.

### The `hootkey` binary

- **Single instance**, through a named mutex.
- **Tray icon:** `tray-icon` 0.26.1. Its menu offers: pause hints, open the config file, reload the config, open the log folder, and quit.
- **Config:** `%APPDATA%\Hootkey\config.toml`, written with the defaults on first start. It holds the hotkey, the alphabet, the action modifiers, cursor restore and the hint style.
- **Manifest:** per-monitor DPI awareness v2, `asInvoker`. It is embedded with `embed-resource` 3.0.12, which already worked for the Tauri spike with the container's `llvm-rc`.
- **Logs**, in `%LOCALAPPDATA%\Hootkey\logs\` and never sent anywhere:
  - `hootkey.log`, a daily rolling `tracing` log
  - `invokes.jsonl`, one line per invoke with the time of each step, the element counts, the snapshot's age, the foreground app's executable name and the cursor's monitor. For an action, also the executable name, window class and monitor it went to, since hints cover every window (added 2026-11-24). Window titles and element names are not recorded.
  - `run.json`: when this run started, was last alive (updated each minute), and how it ended. The next start logs a warning if the run before never ended.
  - `exits.jsonl`: one line per panic on any thread, and when the main thread stops responding for about 15 s or resumes. Added 2026-11-23, after Hootkey disappeared on 2026-11-17 with no stop line and no crash record. Windows records native crashes, and panics that abort in a callback, in the Application event log. It records nothing for a process that is killed, or for a panic on the main thread outside callbacks.
- **`hootkey report`** prints p50, p95 and max for each step from `invokes.jsonl`, overall, per app and per monitor, and which windows the actions went to. The done criterion is read from it.
- **`hootkey --measure`** adds the spike's 4×4 marker and Desktop Duplication observer, so `invokes.jsonl` gets the true first-paint time (t2) instead of only the hand-off time (t1). In Spike A's always-visible runs, t2 came 9–10 ms after t1 at p50.

## Trait changes

These are small, and the mocks and the M0 engine test move with them:
- **`Hint`** gets `text: [char; 4]` and a length: the glyphs to draw, read from the layout when the hotkey fires. The renderer then needs no layout.
- **`KeyboardLayout`** gets `fn foreground() -> Self`, which reads the foreground window's layout.
- **`HookEvent::Key`** is unchanged: `KeyEvent.modifiers` already carries what the action modifiers need.
- **`A11ySnapshot`** stays as it is. The UIA backend composes it per monitor from its per-window snapshots, in z-order with occlusion applied. That is a cheap read, as the trait requires.

## Pinned versions to add

| Crate | Version | For | Licence |
| --- | --- | --- | --- |
| uiautomation | 0.25.1 | the UIA provider; uses `windows` 0.62.2, the same as ours | Apache-2.0 |
| enigo | 0.6.1 | clicks (D-012); brings `windows` 0.61, a duplicate that `deny.toml` only warns about | MIT |
| tray-icon | 0.26.1 | the tray icon; without default features, see below | MIT OR Apache-2.0 |
| toml | 1.2.1 | the config file | MIT OR Apache-2.0 |
| ~~directories~~ | ~~6.0.0~~ | dropped, see below | |
| serde, serde_json | 1.0.229, 1.0.154 | the config file and `invokes.jsonl` | MIT OR Apache-2.0 |
| tracing-subscriber | 0.3.23 | logs | MIT |
| tracing-appender | 0.2.5 | rolling log file | MIT |
| embed-resource | 3.0.12 | the Windows manifest | MIT |

Versions checked on crates.io on 2026-11-10.

Changed in step 6, 2026-11-14: `directories` pulls in `option-ext`, which is MPL-2.0, and `deny.toml` allows only permissive licences. The two folders come from `SHGetKnownFolderPath` instead. tray-icon's default `libappindicator` feature, its Linux backend, pulls in the same crate, so it is turned off; Hootkey uses tray-icon only on Windows.

## Steps

Each step ends in commits that compile and pass CI.

1. **Spike C: what UI Automation costs**, `spikes/uia-snapshot`. Done on 2026-11-10; results in [spikes/C-uia.md](spikes/C-uia.md), decision D-013.
   - For every visible window: the cold walk time and five warm ones, the total and clickable element counts, and the cost of the occlusion check for a whole screen.
   - The targets are File Explorer, a heavy page in Chrome, VS Code with a project open, and the taskbar. It also measures how stale hints get after scrolling a page.
   - It sends no input, so you can keep working. It does read the accessibility trees of the windows you have open; it logs only counts and timings, never names or text.
   - One side effect: querying UIA switches on Chromium's accessibility support in Chrome and VS Code, which costs them some CPU. Spike C measures that too.
   - Result: a decision on refresh, the alphabet size and occlusion, written to `DECISIONS.md`.
2. **Labels:** mixed-length assignment, ranking and narrowing in `hootkey-core`, with the unit tests (cross-platform).
3. **Keyboard:** the hook, the hotkey, the grab with stuck-key safety, the scan-code table and the layout glyphs in `hootkey-input`.
4. **Overlay:** the spike's renderer as `hootkey-overlay`'s Windows backend, with label drawing, filtering and the full-screen rule.
5. **Accessibility:** the UIA provider in `hootkey-a11y`, with per-window snapshots, WinEvent refresh, occlusion and timeouts.
6. **The binary:** the engine on the main thread, actions through enigo, the tray, config, logs and `hootkey report`.
7. **Measure mode:** `hootkey --measure` with the marker and observer.
   - Measured 2026-11-14 on the laptop panel alone with `scripts/measure-run.ps1`: 60 driven invokes, 20 each in Claude (184 hints), File Explorer (293) and Edge InPrivate on a long Wikipedia list (230). Every invoke got its t2.

     | | p50 | p95 | max |
     | --- | --- | --- | --- |
     | Hotkey to compositor (t1) | 4.3 ms | 6.7 ms | 8.5 ms |
     | Hotkey to screen (t2) | 10.0 ms | 13.8 ms | 15.9 ms |

   - Reading the snapshots took 2.0 ms at p50 (3.3 ms p95), and t2 came 3–9 ms after t1. The script presses Caps Lock with `keybd_event`; the hook timestamps it as it does a real key, so only the keyboard's own delay is left out, as it is for real keys.
8. **Your trial:** daily use in File Explorer, Chrome and VS Code, then a logged session for the done criterion. Every run that needs you hands-off gets your OK first.
   - Measured 2026-11-24 on all three monitors with `--measure`, driven by a script: 168 invokes with 333–369 hints in File Explorer, Chrome (incognito, a local page with 100 buttons) and VS Code, each in a throwaway window on every monitor. Every invoke got its t2.

     | Hotkey to screen (t2) | p50 | p95 | max | n |
     | --- | --- | --- | --- | --- |
     | Laptop panel, 150% | 10.2 ms | 16.3 ms | 16.4 ms | 56 |
     | Middle monitor | 17.8 ms | 22.9 ms | 56.1 ms | 56 |
     | Left monitor, negative x | 16.8 ms | 22.6 ms | 30.3 ms | 56 |
     | All | 15.6 ms | 22.1 ms | 56.1 ms | 168 |

   - Of those, 39 were actions with a known target: 12 clicks, 9 right clicks, 9 double clicks and 9 moves, over every app on every monitor. All landed within 1 px of the target's centre. The clicks and double clicks also did the right thing, read back from the page, File Explorer and VS Code; for right clicks in File Explorer and VS Code, only that a menu or popup appeared was checked.
   - Screenshots of the nine combinations showed the labels on the right elements at the right scale, Æ included. The script can't judge how it feels to use.
   - Found: a row in VS Code's file list gets two hints, the second most likely for an element inside the row, and its label is mostly hidden under the first. File Explorer's icons get two as well, at the icon and at its name.

## Risks

- **Chromium and Electron trees are big and slow,** and walking them turns on accessibility in those apps. Mitigations: per-window time limits, incomplete snapshots, and the cache. Spike C gives the numbers.
- **Stale hints** after scrolling or navigating without window events. M2's dirty rects will give a much better staleness signal.
- **The hook can be dropped silently** if its callback is ever slow, so it is kept trivial.
- **Elevated apps** get no hotkey and no hints until `uiAccess` (later).
- **Windows' own popups** get no hints either; apps' menus and dialogs do. Checked with a notification on 2026-11-24:
  - `EnumWindows` left its window out. `FindWindowEx` returned it, in 0.2–0.4 ms for every window on the desktop, and UI Automation then showed five invokable elements in it.
  - Windows had it in z-order band 4 and the overlay in band 1 (the undocumented `GetWindowBand`), so hints would be drawn underneath it.
  - The windows of Start, Search and quick settings are missing from `EnumWindows` too, in bands 4 and 6. They weren't tested open.
  - Plan: do both parts with `uiAccess`, after a test that it puts the overlay above these popups.
- **UIA deadlocks** if it is called from a thread that owns windows UIA might query. The worker owns no windows.

## Open questions for you

All answered on 2026-11-10.

1. **Default hotkey.** I suggest Ctrl+Alt+Space; it can be changed in the config. It is rarely bound, and the hook swallows it, so no app sees it. Note that on a Danish keyboard, AltGr counts as Ctrl+Alt, so AltGr+Space would trigger it too.
   - **Answer:** yes, Ctrl+Alt+Space. The Claude app uses it on your machine for now, and you'll move Claude's shortcut. Until then, the two compete for the chord.
   - **Changed the same day (D-014):** the default is Caps Lock alone. With Alt in the hotkey, Notepad showed its menu access keys, and no injected key stopped it. Shift + Caps Lock still toggles caps lock.
2. **Action modifiers.** Shift on the last key for right click, Ctrl for double click, and Alt for move only. Is that OK?
   - **Answer:** yes, to try. They are configurable: in the config file in M1, and in the settings UI later.
3. **No settings UI in M1.** A config file plus the tray menu is enough for now, and the Tauri settings app arrives when there are settings worth a UI, at the latest with calibration in M4. This moves the M0 answer's "from M1" for the second process. Is that OK?
   - **Answer:** yes.
4. **The browser for the done check:** Edge, or another one you use daily?
   - **Answer:** Chrome, which you use on every platform. Edge also runs on macOS and Linux, but it's not your daily browser. Both are built on Chromium, so they expose the same kind of accessibility tree, and what Spike C finds for one carries over to the other. Chrome 156 is installed here.
5. **Hints on every visible window on all monitors** (my suggestion), or only the foreground window? If Spike C shows whole-desktop walks are too slow, foreground-first is the fallback.
   - **Answer:** every visible window, with foreground-first as the fallback.
