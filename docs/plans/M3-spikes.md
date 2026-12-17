# M3 spikes: what hints cost on macOS

Status: **done 2026-11-26.** Approved 2026-11-25 with the answers to its open questions at the end; all three spikes have numbers and an accepted decision: [D-030](../decisions/2026-11-25-D-030.md) to [D-032](../decisions/2026-11-26-D-032.md), with the Mac's dev setup as D-028 and D-029. The current milestone is still M2 ([PLAN.md](../PLAN.md)); this plan runs beside it and changes none of its steps.

## Goal

Measure what M1's three platform parts cost on a Mac, the way Spikes A and C did on Windows, and decide how each is built: the accessibility walk, the keyboard and the overlay.

**Done when** each spike has numbers in `docs/spikes/`, a decision in `DECISIONS.md`, and you have seen both. No app code is written here. The Mac backends get a plan of their own, based on these numbers: [M3.md](M3.md).

Not here:
- **capture and vision on the Mac.** M2 step 5 redesigns the capture traits, and step 8 adds gaps and merge.
- **the app shell** (tray, startup, invoke log). It is Windows-only in `crates/hootkey/src/win/`, and M2 step 7 edits it.

**Why before M2 ends:** M2's gaps come from a walk that returns every control element, which UI Automation delivers in one cached query per window. macOS has no such query. If a full walk is too slow there, M2 should know before step 8 fixes the design.

**This departs from the brief**, which wants each milestone signed off before the next starts (open question 1).

## The machine

Read on 2026-11-25.

| | |
| --- | --- |
| Mac | MacBook Air M1, 16 GB, macOS 27.2.1, Danish layout |
| Main display | Dell U2720Q, 3008×1692 points at scale 2, 60 Hz |
| Built-in display | 1680×1050 points at scale 2, 60 Hz, to the right of the Dell |
| Browsers | Chrome 158, Safari |
| Electron | Claude, Obsidian |
| Other toolkits | Spotify, WhatsApp, Photoshop 2023, Lightroom Classic |
| Not installed | VS Code, which M1's done check used (open question 2) |
| May have event taps | AltTab and FluidVoice, both running. Homerow is installed, not running. |

**D-001 needs a footnote.** "Physical pixels" on a Mac has to mean backing pixels: 6016×3384 on the Dell, which macOS scales down to the panel's 3840×2160. `Monitor::to_global` already covers it, with 2 px per point.

## Setup, checked

The Mac build scripts from 2026-11-14 are merged with M1. On that merge, on 2026-11-25:
- 181 tests pass on the Mac (`scripts/mac-test.sh`), the same 181 as on Linux
- fmt, clippy for Linux and for the Mac target, and the SPDX check pass

Spikes are built in the container and run on the Mac as signed apps (`scripts/mac-build.sh --bundle`), so each one needs its permissions granted once, not per build. They live in `spikes/mac-*`, outside the workspace and CI (D-003).

## Spike H: the accessibility walk, `spikes/mac-ax-walk`

**Question:** can M1's provider design (D-013: background walks of visible windows, never on the hotkey path) work on macOS, and can a walk return *every* element, as M2's gaps need?

**What we know:**
- Each `AXUIElement` call is a message to the target app. `AXUIElementCopyMultipleAttributeValues` fetches several attributes of *one* element. No public call fetches a subtree.
- According to a reply on Apple's accessibility list, the target app answers on its main thread, so a walk may slow the app down, not only us.
- Electron documents `AXManualAccessibility` for switching its tree on. `AXEnhancedUserInterface` does so in Chromium, but is reported to upset window managers and window animations.

**Measured**, one cold round and five warm ones, for every visible window:

| | Variants |
| --- | --- |
| Reading | one attribute per call; several per call; several per call with one thread per app |
| Extent | every element; only those that can be on screen (`AXVisibleChildren`, `AXVisibleRows`, and cutting off subtrees outside the window); for web pages, Vimac's `AXUIElementsForSearchPredicate` |
| Chromium and Electron | untouched; with the attribute set. The spike puts back what it changed. |

For each: time, calls, elements, clickable elements, and the target app's CPU time during the walk. Also:
- **Clickable:** which roles and actions (`AXPress`) give what Windows' rule gives.
- **Changes:** `AXObserver` notifications against a re-walk every 250 ms, as in Spike C part 2, in Finder, Safari, Chrome and an Electron app.
- **Occlusion:** the window order from `CGWindowListCopyWindowInfo`, against `AXUIElementCopyElementAtPosition` per element.
- **Which AX window is which screen window.** The direct call, `_AXUIElementGetWindow`, is private. Process and bounds may be enough; the spike counts how often they are ambiguous.
- **Outside windows:** menu bar, open menus, the Dock, menu bar extras, Control Centre.

**Decision rule:**
- **Keep D-013 unchanged** if walking every element of a visible window takes at most 500 ms at p95, warm, on one thread. That is D-013's least time between two walks of one window.
- **Otherwise,** the first of these that gets there: one thread per app, visible elements only, clickable elements only. The last one leaves M2's `known` without a source on the Mac, and M2's plan must hear of it.
- **An attribute that changes how an app behaves** is used only if the spike finds no side effect.

It sends no input. It records executable names, roles, counts and times, and never titles or text. **Needs:** Accessibility. **Your time:** 5 minutes of normal use for the change signals, and 10 minutes hands-off.

## Spike I: the keyboard and clicks, `spikes/mac-keys`

**Question:** can an event tap do what M1's hook does, and can Caps Lock (D-014) be the hotkey?

**Danger, read before running.** Developers report that input freezes system-wide when Accessibility is revoked while an active tap runs, on Sequoia, Tahoe and Golden Gate ([844416](https://developer.apple.com/forums/thread/844416), FB24619068; [735204](https://developer.apple.com/forums/thread/735204), an older report, where only a restart helped). Apple has posted no fix. So:
- The spike's tap ends by itself after 60 s, and a second process kills the spike 5 s later if it hasn't.
- Accessibility is never revoked, reset or re-granted while the spike or any other tap runs.
- The freeze itself is tested only with your OK (open question 4).

**Measured:**
1. **Caps Lock:** which events the tap sees, whether dropping them stops the toggle and the light, whether there is a key-up, and how long macOS holds the key back.
   - If dropping them isn't enough, the second candidate remaps Caps Lock to F18 at the HID level (`UserKeyMapping`, [TN2450](https://developer.apple.com/library/archive/technotes/tn2450/_index.html)) while Hootkey runs. It is a system-wide setting, so a crash must not leave it behind, and Shift + Caps Lock must still toggle.
   - The third is another default hotkey on the Mac.
2. **Swallowing:** every key while grabbed, key-ups after the grab, modifiers, repeats, media keys. M1's `grab.rs` is run unchanged on real events.
3. **Latency:** event timestamp to channel, p50 and p95.
4. **A slow callback:** how slow before macOS disables the tap (`kCGEventTapDisabledByTimeout`), and whether switching it on again is enough.
5. **Password fields:** with secure input on, does the tap see anything, and does `IsSecureEventInputEnabled` say so?
6. **Other taps:** `CGGetEventTapList`, and whether AltTab or FluidVoice gets keys first.
7. **Labels:** `UCKeyTranslate` on the Danish layout, and the Mac key codes for every `PhysicalKey`, including the key that ISO and ANSI keyboards swap.
8. **Clicks:** enigo 0.6.1 on a 3×3 point target, 20 positions per display, as in Spike A.

**Decision rule:**
- **Caps Lock stays the default** if one press gives exactly one hotkey, never toggles caps lock, and adds at most 10 ms. Otherwise you choose between the remap and another key.
- **The tap passes** if 1,000 grabbed keys leave none in the app beneath and no key stuck.
- **Any missed click** rules enigo out on macOS.

Injected keys skip the keyboard driver, so Caps Lock is tested by hand. No typed keys are written to disk, only counts and times. **Needs:** Accessibility, and Input Monitoring if macOS asks. **Your time:** 15 minutes at the keyboard, with your work saved.

## Spike J: the overlay, `spikes/mac-overlay`

**Question:** Spike A's, on a Mac: 300 hints on screen within 2 frames (33 ms at 60 Hz), on both displays, without taking focus.

**Candidates.** Both use one borderless, non-activating `NSPanel` per display that ignores the mouse and joins every Space, including full-screen ones:
1. **Layers:** one `CALayer` per hint, with glyphs drawn once and reused. Neru moved to layers because its full-screen bitmap took 32 MB at 4K.
2. **Metal:** one `CAMetalLayer` per display, with a glyph atlas.

Each runs **always visible** and **ordered in and out**, with 50, 300 and 1,000 hints.

**Timing**, on one clock: t0 when the trigger fires, t1 when the frame is handed over, t2 when it's on screen. t2 is the display time of the first ScreenCaptureKit frame (`SCStreamFrameInfoDisplayTime`) with the marker in it. Metal's `addPresentedHandler` is a second opinion that needs no permission. 200 triggers per variant.

**Checks:** as in Spike A, focus, open menus, click-through, cold show after 10 minutes, and idle cost. For the Mac: full-screen apps, Mission Control, Stage Manager, switching Spaces, unplugging the Dell, and whether the menu bar and the Dock can be covered.

**Decision rule:** a candidate passes every check and has t2 p95 of at most 33 ms on both displays with 300 hints. If both do, take the one with the lower idle cost and memory.

**Needs:** Screen Recording, for this spike only. Hootkey itself doesn't need it until vision. **Your time:** 20 minutes hands-off, and 5 to plug and unplug the Dell.

## Crates

Versions and licences from crates.io on 2026-11-25; `deny.toml` allows all of them. They are pinned in the spikes only, for now.

| Crate | Version | For | Licence |
| --- | --- | --- | --- |
| objc2 | 0.6.5 | Objective-C calls | MIT |
| objc2-app-kit | 0.3.2 | panels, screens | Zlib OR Apache-2.0 OR MIT |
| objc2-foundation | 0.3.2 | strings, arrays | MIT |
| objc2-application-services | 0.3.2 | `AXUIElement`, `AXObserver` | Zlib OR Apache-2.0 OR MIT |
| objc2-core-foundation, objc2-core-graphics | 0.3.2 | event taps, window list | Zlib OR Apache-2.0 OR MIT |
| objc2-carbon | 0.3.2 | `UCKeyTranslate`, secure input | Zlib OR Apache-2.0 OR MIT |
| objc2-quartz-core | 0.3.2 | layers | Zlib OR Apache-2.0 OR MIT |
| objc2-screen-capture-kit | 0.3.2 | t2 | Zlib OR Apache-2.0 OR MIT |
| enigo | 0.6.1 | clicks, as on Windows (D-012) | MIT |

The public calls named here are in the Command Line Tools' macOS 27 SDK headers. `_AXUIElementGetWindow`, `AXUIElementsForSearchPredicate`, `AXManualAccessibility` and `AXEnhancedUserInterface` are not, so they can change without notice. Metal's bindings and whether objc2-carbon covers `UCKeyTranslate` are checked when the spike needs them.

## Order

1. **Spike H**, since M2 may need its answer and it can't disturb anything. **Done 2026-11-25:** [H-ax.md](../spikes/H-ax.md).
2. **Spike J.** **Done 2026-11-26:** [J-overlay.md](../spikes/J-overlay.md).
3. **Spike I**, last, because of the freeze. **Done 2026-11-26:** [I-keys.md](../spikes/I-keys.md).

**Beside the Windows work:** only new files, under `spikes/mac-*`, `docs/spikes/` and this plan. `DECISIONS.md` is the one file both sides append to; the Mac's decisions got their numbers after the Windows branch's D-024 to D-027.

## Risks

- **Walks may be too slow for M2's gaps.** Spike H's rule says what then.
- **Permissions decide what works.** A missing one usually shows up as empty results, not as errors, so each spike checks its own first and stops.
- **One Mac.** An M1 at 60 Hz says little about 120 Hz displays or Intel.
- **App Store.** Private calls would rule it out. Whether Hootkey wants the App Store isn't decided.

## Open questions for you

Answered on 2026-11-25 by approving the plan as drafted.

1. **Is it OK to run these spikes while M2 is in progress?** I suggest yes: spikes only, and no Mac backend before M2 step 8.
   - **Answer:** yes.
   - **Changed 2026-11-27** by [M3.md](M3.md)'s question 2: its steps 1–4 (key codes, keyboard, clicks, overlay) may start before M2 step 8, on their own branch. The accessibility provider and the app still wait for it.
2. **Install VS Code for Spike H?** Claude and Obsidian can stand in for Electron, but M1's done check names VS Code.
   - **Left to you;** Spike H runs without it.
3. **May Hootkey remap Caps Lock while it runs,** if a tap can't swallow it? The alternative is another default hotkey on the Mac.
   - **Left until Spike I** shows what a tap can do.
   - **Measured 2026-12-11** ([I-keys.md](../spikes/I-keys.md), "Caps Lock remapped"): the remap passes the Caps Lock rule's two counts, and its 10 ms from the event's timestamp, and is put back however the spike ends. You chose it for Hootkey the same day: D-072.
4. **Test the freeze?** It may need a forced restart. I suggest no for now: design for it, and ask again before a release.
   - **Answer:** no.
5. **May we use `_AXUIElementGetWindow`,** if process and bounds turn out ambiguous? I suggest only then.
   - **Answer:** only then.
6. **May the spikes have the permissions above** (Accessibility for H and I, Input Monitoring for I if asked, Screen Recording for J)? You grant each in System Settings, and can remove it after the spike, once the spike has stopped.
   - **Answer:** yes, each granted by you when its spike is built.
