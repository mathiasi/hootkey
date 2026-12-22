# M2 plan: vision where accessibility is blind

Status: **done, signed off 2026-12-09**, after your daily use and a last check of main's build (step 9). Approved 2026-11-25, with the answers to its open questions at the end. Step 1 done 2026-11-27: 0.17% of a core idle, under the bar. Step 2 done 2026-11-27: `known` is rule C, and the done check's app is Bambu Studio (D-027). Step 3 done 2026-12-01: the classical detector and the bench, with two rules added after a look at Bambu Studio ([bench/classic-baseline.md](bench/classic-baseline.md)); you then chose to go on to step 4. Step 4 done 2026-12-01: a shadow copy on a capture device per monitor, read through a shared texture (D-034); it leaves the idle bar to step 7. Step 5 done 2026-12-02: the capture backend, with `--measure` on it; reads stay on the overlay's device (D-036). Step 6 done 2026-12-01: the tile cache; the tiles stay 256 / 32 (D-035). Step 7 done 2026-12-02: the background loop and the power table; capture parks after a minute without input, so a still screen costs what it did before vision (D-037 to D-039). Step 8 done 2026-12-02: gaps, the merge and the invoke path, with a 10 ms deadline for vision at the hotkey (D-040 to D-043). Step 9 measured 2026-12-02: the canvas page (95, 100 and 100 of 100), the bench in CI, and the hotkey (36.0 ms at p95) pass, and so do M1's 39 actions with vision on; idle passes on the minutes that are truly still (0.185% and 0.177% of a core, D-045), though not on every minute without input (0.361% and 0.288%), and your daily use is still to come (D-044). Bambu Studio, judged by you on 2026-12-03: it works with D-047's build, which makes a pane with no action a gap. All 4 actions in it were on vision hints. D-047 accepted the same day: `known` is now rule D. D-046, accepted 2026-12-03, follows up D-042: at the hotkey, vision reads the nearest tiles that fit, in chunks; invokes that wanted 40 tiles or more hashed 58% of them, against 33% in step 9's run, and the canvas page still gets 95, 100 and 100. The checks then wanted 2.4–3 times the tiles, because a read at the hotkey put off the background's next read of that tile. Now it leaves the background's schedule alone: the canvas page wants about step 9's tiles again, hashes 48% of them, and still gets 95, 100 and 100. D-049, accepted 2026-12-04, takes up D-042's other option: our hints' frames still dirty tiles, but no longer make them hot or put them behind a repeating tile's wait. The canvas page then wants 1,072 tiles against 6,894, and still gets 95, 100 and 100. D-051, accepted 2026-12-05: the 5 misses on display 1 came from a faint box's one visible edge taken for a letter, not from the seams. With it, display 1 gets 100 of 100. D-052, accepted 2026-12-05: where a tile sees only a sliver of a row of buttons, that sliver no longer joins the row into one box; the canvas page's sweep at 150% then misses none. D-053, accepted 2026-12-05, for issue #42: an image with no action gets a hint of its own when the element whose click it sits in is at least 100 times its area, as Reddit's collapse buttons are in their comments. D-054, accepted 2026-12-05: a tile's downscale sums in 16 bits, with the same bytes, so a tile at 150% costs 0.15 ms at the hotkey, against 0.42 ms; display 1 then hashed 75% of the tiles it wanted in the canvas check, against 36%. D-058, accepted 2026-12-08 after your try: a link over two rows, as a Google result is over its site's row and its title, gets its hint and its click on the title, not on the site's icon a row above. D-059, accepted 2026-12-08: each accessibility provider gets its own WinEvent listener, so restarting the hints after a display change no longer fails, as it did once on 12-04. Your daily use, counted on 2026-12-09: 223 hotkeys from 12-03 to 12-05, with t1 at 17.1 ms at p95. 7 of the 195 actions were on vision hints, 6 of them in Bambu Studio. Main's build (81f8a35) was checked again on 2026-12-09, in hands-off runs you approved: the canvas page got 100, 100 and 100, and idle was 0.196% of a core on the minutes that are truly still. That check wanted 5 times the tiles of D-049's at the hotkey; why wasn't looked into. M1's plan, done and signed off on 2026-11-24, is in [plans/M1.md](plans/M1.md), and M0's is in [plans/M0.md](plans/M0.md). Their core types, threads and pinned versions still hold unless this plan says otherwise.

## Goal

From the brief: capture backend, tile cache, classical detector, background loop with power policy, merge with accessibility, and `hootkey-bench` with fixtures.

**Done when**, with the brief's words first and this plan's numbers after:

| The brief | Measured as |
| --- | --- |
| Hints appear in an app with a poor accessibility tree | A test page drawn on a canvas: at least 95 of its 100 buttons get a hint that clicks them, on all three monitors. And Bambu Studio (open question 1, D-027), judged by you. |
| The bench reports per-stage p50 and p95 | `hootkey-bench run`, on the committed fixtures, in CI |
| Idle background CPU is near zero | On a screen where nothing changes, over 10 minutes: at most 0.2% of a core, in cycles, for all of Hootkey, and at most 0.05 points more with vision on than off (open question 5). Only minutes that are truly still count (D-045). |
| Hotkey to first painted hint, p95 under 100 ms | The same, with vision on; the aim stays under 50 ms. M1 measured 22.1 ms. |

Not in M2:
- models, ONNX Runtime and the GPU path (M5), gaze (M4), macOS and Linux backends (M3, M6). Those two keep compiling, with mocks.
- clicking at the start or end of a word. The detector finds words, but there is no design yet for choosing between a word's two ends.
- `uiAccess`: elevated apps and Windows' own popups. It needs code signing, and nothing here depends on it.

## What we know

- **The detector is the largest unknown.** Nobody has measured how much a detector without ML finds in your apps, or how much it finds that isn't clickable. So it comes before capture in the steps.
- **Hints are already many:** 598 per invoke at p50 and 877 at most, over the 1,802 invokes logged since 2026-11-14 (test runs included). Ten keys give 1,000 labels of up to three keystrokes. Vision has little room for guesses.
- **Candidates for a poor tree**, from your logs since 2026-11-14:

  | App | Walks that timed out or found it hung, all its windows | Clickable elements in its main window, p50 (max) |
  | --- | --- | --- |
  | Fusion 360 | 30 | 100 (106) |
  | Bambu Studio | 17 | 27 (126) |

  This says that their trees are slow. It doesn't say what is missing from them; Spike F finds out.
- **What Hootkey costs now**, one sample on 2026-11-25 of the build before the taskbar fix, over about 53 s while other apps were in use, so not idle: about 2% of a core in the accessibility worker. Three threads without a name woke 65, 65 and 121 times a second and took under 0.1% of a core each. Their start addresses, read the same day: the two at 65 are NVIDIA's driver's (`nvwgf2umx.dll`, which 73 of the 87 threads come from), and the third is one of Hootkey's own unnamed threads, most likely the WinEvent listener. That one follows what other apps do, so it says little about idle.
- **Every Direct3D device on the NVIDIA GPU costs a thread that wakes 65 times a second**, drawn to or not (`spikes/driver-threads`, 2026-11-25, driver 32.0.15.9647). Off screen, after 60 empty frames, 30 s per run, two runs each, with the machine in use:

  | Devices | Waking driver threads | Process total, % of a core | Threads |
  | --- | --- | --- | --- |
  | One per GPU (1 NVIDIA, 1 Intel) | 1 | 0.11, 0.06 | 24–25 |
  | One per monitor (2 NVIDIA, 1 Intel), as the overlay has | 2 | 0.09, 0.12 | 41 |
  | Two per monitor (4 NVIDIA, 2 Intel) | 4 | 0.17, 0.15 | 77–78 |

  - The number of waking threads was the same in both runs of each case. The cost isn't settled: single runs differ by almost 2×, so sharing a device isn't shown to be cheaper than one per monitor. Two per monitor cost more than either in both runs.
  - The Intel GPU's driver had no waking thread.
  - `PREVENT_INTERNAL_THREADING_OPTIMIZATIONS` and `SINGLETHREADED` change nothing here: two waking threads at 65 a second with each flag and with none, two runs each. The first leaves 6 fewer NVIDIA driver threads, and none of Intel's; those didn't wake anyway.
- **CPU time can't measure "near zero".** Windows counts it in ticks of 15.6 ms, and read 0.000% in runs where the cycle counters showed steady work. `scripts/idle-run.ps1` counts cycles, and so does the bar in the table above.
- **Capture** (D-007 to D-010, Spike B): under 1.1% of a core per monitor at 60 changed frames a second. No move rects. Each read of pixels has a fixed cost of 0.5–2 ms. A dirty rect says where to look, not what changed.
- **Limits of Desktop Duplication**, from its documentation:
  - A wait in `AcquireNextFrame` can't be cancelled.
  - A frame's pixels are gone once it is released.
  - A process can duplicate an output only once. `--measure` already does, so it has to take its frames from the capture backend.
  - A rotated monitor's image comes unrotated, with the desktop sideways or upside down in it. The backend keeps it so, and turns what it gives: the rects of what changed, and the pixels as a read copies them out, on the CPU.
    - **Cost:** at 90°, a read of 16 tiles took 0.6 ms longer than the 1.0–1.1 ms at 0°, and one of a whole 2560 × 1600 image 1.7 ms longer than its 4.1–4.2 ms. At 270° it was 0.5 and 2.2–2.4 ms, and at 180° 0.2 ms and nothing. These are p50 of 100 reads, in two runs on Windows' software renderer (2026-12-22, `turning_cost` in `win.rs`), so a GPU's own copy isn't in them. On the laptop's Intel GPU the same day, during the check below, p50 for 16 tiles was 1.7, 2.2, 1.9 and 2.3 ms at 0°, 90°, 180° and 270°, and for the whole image 4.8, 6.3, 5.2 and 7.7 ms.
    - **Turning a monitor while Hootkey runs** ends the duplication, and the next one says the rotation. So it went when the laptop's own panel, on the Intel GPU, was turned by 180° and by 90°, and back each time (2026-12-22): the next duplication opened within 0.1 s and said the new rotation, on the output listed before the turn too. What vision found before the turn is dropped as soon as the duplication ends, and everything is read anew once the next one opens.
    - **Checked on a real monitor**, that same panel, against what GDI reads from the screen (2026-12-22, about 15 s in each rotation): the picture is the right way up in all three, 270° included. Dirty rects are in the unrotated image, as in Microsoft's sample (`DXGIDesktopDuplication`): taken so, they held every pixel that changed, and at 270° none of them if taken to be on the monitor. Some 400 of the 4.1 million pixels, nearly the same number in every check of a rotation, differed from GDI's while turned but not at 0°; why isn't known. In the first check after the turn to 270°, 774,105 did, and in the next one 380.
    - **Not seen on a real monitor:** the turned hints themselves, and move rects, which Windows never sent; they are taken to be in the unrotated image too. Tests with a fake monitor cover all four rotations. Also not tried: an NVIDIA monitor, and whether a tablet's panel that is built for portrait counts as rotated in landscape.

## How it works

1. **Accessibility says where it is blind.** Each window's walk already returns every control element, clickable or not. The areas of a visible window that no element accounts for are its **gaps**: a canvas, a 3D view, a remote desktop, or a whole window whose walk never succeeded.
2. **Vision works only in the gaps.** In the background, a tile that overlaps a gap and has been still for 150 ms is read, hashed and, if its hash is new, searched for elements.
3. **At the hotkey**, only the cursor's monitor's unsettled tiles are read and searched, within a deadline. Everything else comes from the cache.
4. **The two are merged**, labelled and shown, as in M1.

### Gaps

`A11ySnapshot` gets two lists per monitor, made when it is composed, in z-order and with covered parts cut away as for elements:
- `known`: the bounds of what accessibility accounts for, plain text included. That an element is there and *isn't* clickable is worth as much as that one is: without it, every word on a web page would get a hint.
- `gaps`: the visible area of each window, less `known`. The Windows desktop has none (D-078).

Which elements count as known, from Spike F (D-027): an element smaller than a quarter of its window that is clickable or has no smaller element inside it, and a Text or Edit element of any size, or a Document of any size with nothing inside. A large container says nothing about what's drawn in it, but large text does: VS Code reports its whole editor as one Text. "Inside" is by bounds, so deciding it costs no extra UI Automation calls.

Blank areas are gaps too, and cost little: they rarely change, and nothing is found in them.

A window whose newest walk failed keeps its old `known`. One that was never walked is all gap. So is a monitor the provider has nothing for, as when the system gave no window list: `snapshot()` says why instead of composing an empty desktop (D-077).

### Capture

`hootkey-capture` gets the Desktop Duplication backend (D-010), with all that Spike B found it must survive. New for M2:
- **A shadow copy per monitor (D-034):** each frame's dirty rects are copied into a texture of ours on the same GPU, and the frame is released at once. Tiles are read from that. It takes 15–16 MB of video memory per monitor, 46 MB for all three. While scrolling at 60 frames a second, it costs 0.17 ms (NVIDIA) to 0.40 ms (Intel) of GPU time per frame, and the capture thread 0.35–0.93 points more of a core. Without it, a still screen can't be read: a read waits for the next frame.
- **A capture device per monitor (D-034),** used by its capture thread alone: `AcquireNextFrame` holds the device's lock while it waits. Two monitors on one device lost a third to three quarters of the busy one's frames, with gaps up to 2 s. This replaces D-010's device per adapter.
- **Who reads (D-034):** the overlay's device for that monitor, through the shadow shared with a keyed mutex. A tile takes about 1 ms, 16 tiles 2.5–4.4 ms at p50 and under 10.5 ms at most, the whole frame 4.5–12 ms at p50. When most tiles are wanted, the whole frame is read, since overlapping tiles cost more. Step 5 checked that reads and the overlay's drawing get along (D-036): whole-frame reads back to back on the overlay's device made its hand-off to the compositor 1.3 ms later at p50, and the time to the screen didn't change measurably.
- **Devices and the idle bar:** on NVIDIA that is four devices, two more waking driver threads than today, about 0.06 points against the 0.028 that step 1 left. Step 7 makes room: the overlay on one device per GPU, capture closing its devices while nothing happens, or listing windows less often.
- **Long waits:** 1 s, so three monitors wake 3 times a second when nothing changes, against 30 in Spike B.
- **Move rects count as dirty,** both ends. None has ever come, but if one did, ignoring it would leave a stale cache. This replaces D-007's "keeps reporting move rects".
- **Reopening backs off:** every 20 ms for half a second after access is lost, then every 250 ms, so a locked machine isn't busy retrying.
- **`--measure`'s observer moves here** and reads its marker from the same frames.

### Tiles

`hootkey-tilecache`, platform-free and tested on mocks. The grid is 256 logical px with 32 px overlap (D-035), so 84 tiles on each 2560×1440 monitor and 40 on the laptop panel.
- **States:** clean, dirty since a time, or hot. A tile is **settled** when its last change is 150 ms old. It is hot when it changed in most frames over the last second, and in at least 7 of them (D-035), and is then only looked at on demand until it has been still for a second.
- **Hash:** xxh3 of the tile's pixels at logical resolution. Each tile keeps its last four results by hash, so a blinking caret, or hints that come and go, cost a read and a hash but no detection.
- **Rate limit:** one background read per tile per second.
- **Seams:** an element wider than the overlap is cut where tiles meet. Boxes that touch a tile's cut edge are joined with the neighbour's that they meet. The bench counts what is lost there, and picked the tile size (D-035).

### The detector

`hootkey-vision`'s classical baseline, no ML, our own code on plain slices so that it runs and is tested on all three OSes:
1. **Luma and local contrast**, so dark themes and light ones look alike.
2. **Edges** to connected components, then boxes: buttons, icons, fields.
3. **Text:** small components, merged sideways into words and lines. A line with nothing around it is a menu entry or a label.
4. **Rules** by size, aspect and nesting, giving each box a confidence.

The threshold for showing a box, and the rules, come from the bench.

### Background loop and power

In `hootkey-engine`, against the traits, so the mocks can test it.
- **One vision worker thread**, below normal priority, sleeps until the next tile settles. With no dirty tile in a gap it doesn't wake.
- **All tiles of one monitor that settled together share one read** (D-009).
- **Cap:** 4 background passes a second.
- **Gaps in the background** are composed again only after accessibility reports a change, at most once a second, and without the per-element `WindowFromPoint` check. At Spike C's 3.3 µs each, that is most of the 2.1 ms composing takes at p50. It is still made at the hotkey.
- **Our own hints are on screen too**, and capture sees them. From the show until the first frame that can't show the hints any more, or 250 ms after the hide if no such frame comes, the loop holds back on that monitor. On Windows that is a frame shown 20 ms or more after the hide, and on the Mac 150 ms or more ([D-n8e97](decisions/2026-12-19-D-n8e97.md)). A hotkey that comes before then uses the cache. The frames in that time still dirty their tiles, but don't make them hot or put them behind a repeating tile's wait (D-049). (Hiding the overlay from capture with `WDA_EXCLUDEFROMCAPTURE` would be simpler, but then `--measure` and screenshots couldn't see hints either.)

| When | Background loop | At the hotkey |
| --- | --- | --- |
| Normally | on | reads and searches unsettled tiles, within the deadline |
| Battery saver (`GUID_POWER_SAVING_STATUS`, an event, not polled) | off | the same; more tiles are then unsettled |
| A full-screen app on that monitor, and no input for 10 s ([D-zykja](decisions/2026-12-18-D-zykja.md)) | capture closed there | accessibility only at the first hotkey after it: the first image comes too late (D-043) |
| `vision = "on-demand"` in the config | off | as on battery saver |
| `vision = "off"`, or the tray's switch | capture closed everywhere | accessibility only |
| Locked, or a UAC prompt | capture closed until it can be reopened | hotkey not available |

M1's full-screen rule counts Alt-Tab as a full-screen app. With this it would also close capture, and every tile would be dirty afterwards, so that is fixed first.

### The invoke path

| Step | Budget | From |
| --- | --- | --- |
| Hotkey to engine | 0.2 ms | p95 over the 1,802 logged invokes |
| Compose accessibility; meanwhile the vision worker reads unsettled tiles | 8 ms | p95 over the same 1,802 invokes (3.3 ms in M1's step 7) |
| Read, hash and search, all on the worker | 10 ms from the hotkey | the brief's "under 10 ms for 0–3 tiles"; `vision_budget_ms` |
| Merge and labels | 1 ms | the brief |

- **What to read** comes from the gaps of the last background composition, so the worker can start at the hotkey instead of after the compose.
- **Nearest the cursor first.** When the deadline comes, tiles that aren't done use their last result, without the boxes found in a window that isn't on top there any more (D-079). The log says how many.
- **Only the cursor's monitor is refreshed.** The others use the cache, by the same rule.
- **Hints never change after they are shown.** The brief lets other monitors finish a moment later, but a label that moves while you type it is worse than one that's missing.

### Merge

In `hootkey-core`, with unit tests.
- A vision box is dropped if its click point is in no gap, if its click point lies on a `known` area, or if its IoU with one is at least 0.5. The bench tunes both.
- Vision elements rank after accessibility ones at the same distance from the cursor, and there are at most 200 per monitor, the most confident first.
- **M1's double hints** in VS Code's file list and on File Explorer's icons are accessibility elements inside accessibility elements. A rule drops the inner one when it has no action of its own, and keeps it when it has, such as a tab's close button.
- **An icon for a larger element's click (D-053):** an image with no action gets a hint of its own when the smallest control or clickable element holding it is clickable by an action alone, and at least 100 times the image's area. Reddit draws each comment's collapse button that way and handles the click on the whole comment. The image is known, so vision couldn't hint it either.
- **A link over two rows (D-058):** a link whose first text starts its second row at its left edge, as a Google result's title does below the site's row, gets its hint and its click on that text. Before, the hint sat on the site's icon, a row above the title.

### Log and report

`invokes.jsonl` gets, per invoke: vision hints shown, tiles read, hashed, searched and late, the time of each, why the tiles wanted weren't clean (D-049), the boxes left out because their window was gone (D-079), and, for an action, whether its element came from accessibility or vision. `hootkey report` adds them, and the share of actions on vision hints per app. Still no titles, text or pixels.

## Bench and fixtures

- **`hootkey-bench run`**: each stage's p50 and p95 (downscale, hash, search, seams, merge), and per image:
  - **recall**: accessibility elements with a detection's click point inside them
  - **extras**: detections whose click point is in no accessibility element, and each one after the first on the same element (since 2026-12-18). These are the hints nobody wants.
- **Committed fixtures** are pages of our own, drawn twice: as normal elements, which gives the truth through accessibility, and on a canvas, where accessibility sees nothing. Light and dark, at 100% and 150%. The Mac's, in `fixtures/mac/`, are the same pages at 2×, captured at points by Hootkey's own capture with `scripts/capture-run.sh fixtures` (D-050).
- **`hootkey-bench collect`**, on Windows and the Mac, only when you run it: saves the screen as PNG and the accessibility boxes as COCO JSON (the brief's format) into `corpus/local/`, which is git-ignored. Screenshots of your apps are never committed (open question 3). On the Mac it runs as `hootkey-bench.app`, with its own Accessibility and Screen Recording grants, and saves each display at its points, as Hootkey's capture reads it (D-050).
- **Golden tests:** detections on the committed fixtures, so a change in what's found shows in the diff.
- **The CI gate** is the brief's 20%, but measured by building the base commit too and running both in turns on the same runner. Shared runners differ too much from one run to the next to compare with a stored number. Recall and extras on the fixtures are exact, and any drop in recall fails. Since 2026-12-18:
  - The base and this commit take turns to go first.
  - The time of a whole monitor is gated at 100% and at 150% on their own too, and a tile's search at p95 as well as p50. The p50 over both scales was always a 100% image's time.
  - **Not the full 20%:** a search slower at one scale alone. The report has no search time per scale, and the p95 over both catches that only from about 30%.
  - A gated time missing from either report fails, and so does a bench that fails. The gate is skipped only for a base whose report has another version. A fixture the base can't run goes in a pull request after the one that fixes it.

## Trait changes

```rust
// hootkey-capture: a frame says what changed, and pixels are read apart from it.
pub struct Frame<'a> {
    pub monitor: MonitorId,
    pub presented_at: Timestamp,
    pub size_px: (u32, u32),
    /// Move rects included.
    pub dirty: &'a [Rect],
}

pub trait MonitorStream: Send {
    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame<'_>>, CaptureError>;
    /// Usable on another thread while `next_frame` waits.
    fn reader(&self) -> Result<Box<dyn PixelReader>, CaptureError>;
}

pub trait PixelReader: Send {
    /// Copies `areas` of the newest frame into `out`, in one GPU read.
    fn read(&mut self, areas: &[Rect], out: &mut PixelBuffer) -> Result<Timestamp, CaptureError>;
}

// hootkey-a11y: where accessibility is blind.
pub struct A11ySnapshot {
    // as today, and:
    pub known: Vec<Rect>,
    pub gaps: Vec<Rect>,
}

pub trait AccessibilityProvider: Send + Sync {
    // as today, and, for the background loop:
    fn gaps(&self, monitor: MonitorId) -> Arc<[Rect]>;
}

// hootkey-vision: what the engine reads, as with accessibility.
pub trait VisionProvider: Send + Sync {
    /// Starts refreshing `monitor`, nearest `cursor` first. Doesn't wait.
    fn refresh(&self, monitor: MonitorId, cursor: Point);
    /// The newest elements, waiting for a refresh until `deadline`.
    fn snapshot(&self, monitor: MonitorId, deadline: Timestamp) -> Arc<VisionSnapshot>;
    /// Hints are about to be shown: hold back until they are gone.
    fn hints_shown(&self);
    /// The frame without hints was handed over at `at`.
    fn hints_hidden(&self, at: Timestamp);
}
```

- `Engine` takes a `VisionProvider` as well, with a "none" implementation for `vision = "off"`.
- `Detector` stays as it is.
- `hootkey-capture` can no longer `forbid` unsafe code. As in D-017, its one Windows file allows it, with a reason.

## Pinned versions to add

| Crate | Version | For | Licence |
| --- | --- | --- | --- |
| xxhash-rust | 0.8.21 | tile hashes (xxh3) | BSL-1.0 |
| png | 0.18.1 | fixtures, in `hootkey-bench` only | MIT OR Apache-2.0 |

Versions and licences checked on crates.io on 2026-11-25; `deny.toml` already allows both. No image-processing crate: `imageproc` 0.27.0 pulls in `nalgebra` and `rand`, for a few loops that have to be fast. No `rayon`: std threads (D-002).

## Steps

Each step ends in commits that compile and pass CI, and every run that needs you hands-off gets your OK first.

1. **Idle baseline.** Name Hootkey's own threads, measure Hootkey on a still screen for 10 minutes, and find out what wakes the driver's two threads (done, see What we know: the devices themselves, and no flag stops it). Fix `measure-run.ps1`, which measures only the cursor's monitor and closes your File Explorer windows.
   - Hands-off: 10 minutes, best while you're away.
   - **First idle run, 2026-11-25, not usable as the baseline:** 0.407% of a core over 600 s, but there was input before it ended, and the script only compared the start with the end. NVIDIA's driver threads took 0.100% of that, about half of the bar. The script now measures in one-minute slices and counts only the still ones, so the run is to be done again.
   - **Second idle run, 2026-11-25: no baseline either, but it found the largest cost.** You came back during it. Its three slices without input (180 s) read 1.65% of a core, eight times the bar. Nearly all of it was the accessibility worker. A Chrome window raised about one event a second, and Hootkey walked it 51 to 60 times a minute, about 80 ms each, and found nothing changed in any walk of the two full minutes. Which page it was isn't known. What raised the events is not recorded. In the first run the same app was walked about once in two minutes.
   - **The fix, with a 3 s cap (D-025):** after three walks in a row that followed events and found nothing, the gap between walks doubles, up to 3 s. On a page that ticks and changes, it halves the walks (64 to 32 a minute) and the cost (0.8% to 0.4% of a core). A change of one button on such a page is seen 0.7 s late at p50, 3 s at most; larger changes aren't later. A cap of 10 s would save only a little more there, and be 7.6 s late. On a page that only ticks, 3 s leaves an estimated 0.6% of a core, against about 0.17% at 10 s; you chose 3 s anyway on 2026-11-26.
   - **Third idle run, 2026-11-26, with the fix: 1.03% of a core, no baseline either, since the screen wasn't still.** 9 of 10 slices had no input (540 s). The accessibility worker took 0.89% of a core and woke 183 times a second; NVIDIA's driver threads took 0.09%. The Chrome window on the left monitor was open again. Its page renames something about once a second (`EVENT_OBJECT_NAMECHANGE` on the page's client, counted after the run), and Hootkey walked it 20 times a minute, as the cap allows, against 59–63 in the minutes before, with the old build. Each walk took about 117 ms and none found a change. That's less than the 0.6% estimated: the cost fell from 1.65% to 1.03%, less than the walks did, so by these numbers a walk cost about 27 ms of a core today against 17 yesterday. Two slices read 1.6%, the others 0.83–0.90%, and the walk log shows nothing different in them. The baseline still needs a run without that page.
   - **Fourth idle run, 2026-11-26, with that Chrome window minimized: 0.47% of a core over the 540 s without input, but 0.15–0.19% in the last six minutes, under the bar.** By slice: 1.02, 1.07, 1.05, then one with input, then 0.16, 0.15, 0.19, 0.15, 0.31 and 0.15. NVIDIA's driver threads took 0.09% throughout, so Hootkey's own threads took about 0.1% in the quiet minutes. The first three minutes were nearly all the accessibility worker, and the walk log has no walk of the Chrome window then; minimized windows aren't walked. The cost stopped about five minutes after the window was minimized, which is when Chrome starts slowing the timers of hidden pages, but nothing in the code shows how a minimized window's events would cost that much. The worker woke 130 times a second over the run, and it doesn't log its wakeups, events or relists, so the run can't say what it did.
   - **Not reproduced on a hidden desktop**, 2026-11-26, with `calm-run.ps1 -Cases on -Once -Minutes 9 -MinimizeAfter 120`: when Edge's window on `calm.html` was minimized, it stopped raising events nearly at once (about one a minute after that), and the worker was left with its listing every 2 s, about 10 ms of a minute, 0.01% of a core. That page's tree is small and its events are shows, hides and reorders, unlike the Chrome page's renames, so it says little about that page. The worker now logs once a minute what woke it, which apps' events of which kinds came (and whether their window could be walked), and the time its listings and walks took. `idle-run.ps1` now also counts threads started during a run; before, it read only those there at its start.
   - **Fifth idle run, 2026-11-26, found it: Launchy, not Chrome.** With the worker's log line, and the Chrome window minimized again: 0.29% of a core over 540 s, by slice 0.36, 0.16, 0.15, one with input, 0.15, 0.16, 0.15, 0.16, 0.60 and 0.73. In the costly minutes, a small layered tool window of Launchy's (a Qt app) reported a move about 30 times a second, 1,300–1,860 a minute, for about two and a half minutes, every ten minutes (seen at 13:19, 13:29, 13:39 and 13:49). It didn't move: sampled every 200 ms, its frame stayed put until it was hidden. Each report made the worker list every window again, 400–540 times a minute instead of 30, taking 340–460 ms of each minute, and those minutes cost 0.6–0.7% of a core. The minimized Chrome window raised about one event in ten minutes. The third run's two costly slices and the fourth run's first three minutes were most likely Launchy too: their times fit, and the worker walked nothing then.
   - **The fix:** a reported move leads to a listing only if the window's frame isn't where the newest listing has it, or the window isn't listed and would be. In the 13:49 burst, with the fix running, about 3,100 reported moves led to no listing, and the worker listed 38–51 times a minute, as in the minutes before. Not yet measured in cycles with an idle run.
   - **Left at idle:** in the quiet minutes, Hootkey took 0.15% of a core: NVIDIA's driver threads 0.10%, and the listing every 2 s about 30 ms a minute, about 0.05%. That leaves vision about 0.05 points under the bar, its own limit too. Listing less often while nothing happens would leave more.
   - **Sixth idle run, 2026-11-26, with both fixes: 1.20% of a core over the 540 s without input, no baseline either.** By slice: 0.84, 0.60, 0.58, one with input, 0.69, 0.73, 0.65, 2.35, 3.18 and 1.16. Two causes, both in the worker's log. A Chrome window in view renamed something about three times a second all through, since it was left open this time, and was walked 20 times a minute, as the 3 s cap allows, about 75 ms each, finding nothing: that is the 0.6–0.7% of the quiet minutes. And for two minutes, windows Hootkey has never listed raised 3,000–7,700 events a minute (renames, state changes, moves, creations); the log doesn't name their app. Launchy's tool window reported no moves this time, so the Launchy fix is still measured only in listings, not cycles.
   - **Renames alone wait up to 10 s (D-026)**, which doesn't help that page: besides its renames it adds, reorders or moves something about every 3 s, so it stayed at 20 walks a minute. The worker's log line now names the app of windows it has never listed.
   - **Seventh idle run, 2026-11-27, with the Chrome window minimized and Launchy no longer running: 0.92% of a core over the 540 s without input**, steady at 0.82–1.02% by slice (1.23% in the first). Task Manager was minimized and raised 9,100–9,900 events a minute all through, mostly renames (5,400–5,900) and value changes (about 3,600), from its live graphs. Nothing changed on the screen, so this run counts for the bar, and Hootkey misses it. It walked nothing of Task Manager, but the events cost three of its threads: the event listener woke 328 times a second (0.24% of a core), the worker 160 (0.19%), and the main thread 121 (0.38%, against 4 a second and 0.01% in the earlier runs). The main thread hooks only foreground changes, and its timers fire once a second and once a minute, so what wakes it isn't known yet.
   - **Two changes after it.** Content events of a window that can't be seen (minimized, cloaked, covered or never listed) now reach the worker at most once a second; events about a window itself, and system events, still always do, so it is walked when it shows again. And the main thread logs once a minute what reached it: messages from its queue, messages other threads sent its windows, and foreground changes. In four minutes of use afterwards, with Task Manager still minimized, 485–5,300 events a minute were held back, and the main thread got about 65 messages a minute (its 1 s timer), none sent by other threads, and 2–5 foreground changes. So Task Manager didn't wake it then. The 121 wakes a second were from a build that had run for 20 hours, and stay unexplained; if they come back while the messages stay this few, they don't come as messages.
   - **Eighth idle run, 2026-11-27, the baseline: 0.172% of a core over the 540 s without input, under the bar.** By slice 0.14–0.18%, one 0.24%. NVIDIA's driver threads took 0.097%, Hootkey's own 0.076%: the worker 0.05% (6.6 wakes a second), the event listener 0.02%, the main thread 0.01% (4.2 wakes a second, and about 61 messages a minute, nearly all from its 1 s timer). The build was the one with events held back, 66 minutes up. Task Manager and the Chrome window were minimized as in the seventh run, but Task Manager raised only about 550 events a minute this time, against 9,500, so this run doesn't show what holding back saves at that rate; about 490 a minute were held back. The listing every 2 s took 20–26 ms a minute.
     - **What it leaves for vision:** 0.028 points under the bar, less than the 0.05 the bar allows vision. A Direct3D device on the NVIDIA GPU adds a driver thread at about 0.05% (What we know), so capture must add none: Spike G (step 4) has to share a device, or cut cost elsewhere, such as listing less often while nothing happens.
   - **Launchy itself is far busier**, with Hootkey running or not: 54% of a core over 9 minutes with Hootkey, and 49% over 11 minutes with Hootkey quit. Each time it's one thread that runs at 70–97% of a core for 6–7 minutes, about every 10 minutes, which fits its catalog rescan (`updatetimer=10`, one folder ten levels deep). Over its 11 days up it averaged 13%. Idle runs here share the machine with that.
   - **Open:** while Launchy's tool window is shown, a quarter of the time, it's listed as covering what is under it, a 200 × 97 px area of the primary monitor. Whether it can be seen through isn't known; if it can, hints there are missing then.
   - **Latency before vision**, 2026-11-25, with the rewritten `measure-run.ps1` on bab87f8: 90 invokes, 10 per window and monitor, with 643–916 hints. All 90 got their t2, and no snapshot was incomplete.

     | Hotkey to screen (t2) | p50 | p95 | max | n |
     | --- | --- | --- | --- | --- |
     | Laptop panel, 150% | 18.8 ms | 32.1 ms | 34.2 ms | 30 |
     | Middle monitor | 25.3 ms | 33.9 ms | 37.2 ms | 30 |
     | Left monitor, negative x | 26.2 ms | 29.7 ms | 31.8 ms | 30 |
     | All | 25.1 ms | 31.8 ms | 37.2 ms | 90 |

     To the compositor (t1): 6.8 ms at p50, 9.6 at p95. M1's sign-off run had 15.6 and 22.1 ms to the screen, with 333–369 hints, in other windows and on another day. One run can't say whether the difference is the hints, the machine's load or the code; since then the code has had its `unsafe` confined (D-017, measured as no change), raises a covered overlay (D-023), and names its threads.
   - **Latency after step 1**, 2026-11-27, the same run on the build with everything above: 90 invokes, 795 hints at p50 (943 at most), none incomplete. To the screen (t2): 18.9 ms at p50, 31.6 at p95, 71.5 at most; to the compositor (t1): 6.1 and 9.6. So p95 is as before. Two invokes in File Explorer on the left monitor took 55.9 and 71.5 ms, where before that monitor's slowest was 31.8; one run can't say whether that is the code or the machine, and both are well under 100 ms.
2. **Spike F: what accessibility misses**, `spikes/gaps`. For every visible window, the share of its area that is a gap, under two or three rules for "known". It sends no input. It also has the first version of `collect`, which needs your OK (open question 3).
   - Targets: Fusion 360, Bambu Studio, Chrome, VS Code, Slack, Outlook, File Explorer, and any remote desktop or canvas app you use.
   - Result: the rule for `known`, the app for the done check, and the first corpus.
   - **Done 2026-11-27** ([spikes/F-gaps.md](spikes/F-gaps.md), D-027). Three runs, the seven apps in one or two arrangements each; no remote desktop or canvas app is in use. No walk timed out, Fusion 360's included (85 ms).
     - **`known` is rule C**, chosen by the user: small leaves and clickable elements, and text of any size. Gap under C: Bambu Studio 82–88%, Fusion 360 69% (its 3D view), File Explorer 63%, Chrome 34–48%, Outlook 14%, Slack 13%, VS Code 6%. Outside Bambu Studio and Fusion 360's 3D view, the gaps are background. Under the plan's starting rule (A), VS Code was 93% gap, its whole editor included, so vision would have hinted its code.
     - **The done check is Bambu Studio**, chosen by the user: its tabs, the toolbars around the plate and the settings panel's icons aren't reported. 41–67 clickable elements per window.
     - **Gaps spare few tiles:** 50–91% of all tiles hold a gap cell, since background counts. Gaps cut what vision may hint, not what the background loop reads.
     - **Bounds can be wrong:** an owned dialog's elements come in the owner's walk too, and one of them made 0.27 MP of Bambu Studio's plate count as known. Step 8 should drop them, if `FindAll`'s order allows it (not checked).
     - **First corpus:** 9 monitor images, 2,956 boxes (1,584 clickable) as COCO JSON, in the main checkout's `corpus/local/`, git-ignored. `collect` is in `spikes/gaps` until step 3 moves it into `hootkey-bench`.
     - **Not explained:** a Chrome window, not in front, that reported nothing of its page (124 elements, its page area all gap), where another Chrome window not in front reported its page.
3. **Bench and detector**, on the fixtures and the local corpus.
   - **Then stop and look together.** If it finds too little or too much in the real apps, the choices are: more rules, vision only in apps you list, or M5's model earlier. That is decided here, before capture is built.
   - **Built and measured 2026-11-27** ([bench/classic-baseline.md](bench/classic-baseline.md)): the classical detector in `hootkey-vision`, downscale, hash and seams in `hootkey-tilecache`, the merge rule in `hootkey-core`, and `hootkey-bench run`, `gate` and `collect` (moved from Spike F's tool). 8 committed fixtures, golden files, and a CI job with the gate against the base commit.
     - **Fixtures:** the canvas page's 100 buttons are all found on each of its 4 images, with 0–3 extras; the elements page 69 of 71. The rules were tuned on these pages, so they flatter the detector.
     - **Corpus, as if accessibility were blind:** 1,060 of 1,553 targets found (68%), 34% without lines of text. Bambu Studio 74% (n = 106), Chrome lowest at 55%.
     - **Hints vision would add in the gaps under C:** 173 in Bambu Studio's 3 windows (113 on lines of text, 48 icons, 12 outlines), 34 in Fusion 360, and 31 over the 15 windows of Chrome, File Explorer, Outlook, Slack and VS Code, whose gaps are background.
     - **Bambu Studio's 173, looked at by eye on 2026-12-01** (n = 2 images): 48 on a control (28%), 116 on nothing that clicks (67%: 80 on the 3D model and bed, 31 on settings labels), 9 unclear. About 34 of some 68 unreported controls get a hint; the toolbar above the plate is the main miss, 12 of 44 icons, because neighbouring icons join into one line of text.
     - **Two more rules, chosen by you on 2026-12-01:** a toolbar's icons stay apart, and a line whose every word is taller than 24 px (lettering on the model, headings) gets no label hint. Keeping hints out of shaded 3D areas was tried first and measured not to work: Bambu Studio draws its model flat. In Bambu Studio now: 73 of 182 hints on a control (40%), 100 on nothing (65 on the model, 31 on settings labels), and 58 of about 68 unreported controls hinted (toolbar 36 of 44). 1.4 wrong hints per right one, from 2.4. The other apps: as if blind 71% (from 68%), 28 hints in gaps (from 31). Fixtures and time unchanged.
     - **A whole monitor's tiles on one core:** 10–16 ms at 100%, 21–23 ms at 150%, p95 24 ms over 90 runs: under 50 ms, so scroll offsets stay out (open question 4).
     - **Seams:** 6.6% of elements change. On this corpus 320 px tiles with 32 px overlap did a little better than 256 / 32; step 6 picks.
4. **Spike G: pixels on demand**, `spikes/shadow-copy`. The shadow copy's cost while scrolling, and the time from asking for 1, 4, 16 and all tiles to having them, on both GPUs, while a capture thread waits. Also the time from opening a duplication to having its first frame, for full-screen apps.
   - Hands-off: about 15 minutes, with Spike B's scenario windows.
   - Result: a decision on the shadow copy and on who reads.
   - **Done 2026-12-01** ([spikes/G-shadow-copy.md](spikes/G-shadow-copy.md), D-034, accepted by the user the same day). Four hands-off runs; the first full run was cut short by Modern Standby after the display's 5-minute timeout, and the spike now keeps the display on while it runs.
     - **A shadow copy, yes.** Without one, none of 14 reads on a still screen was served within 1.5 s. With one, a tile takes about 1 ms.
     - **The reader can't share the capture device,** and two monitors can't share one: `AcquireNextFrame` holds the device's lock while it waits. Reads there took 1.9–24 s on quiet monitors. So capture gets a device per monitor, and the reader uses the overlay's device through a shared texture.
     - **Idle:** that's two NVIDIA devices more than today, about 0.06 points by single samples, more than the 0.028 left. Left to step 7.
     - **Full-screen apps:** with its device kept, a duplication gives its first image 8–9 ms after opening at p50, 15.6 ms at most, under a full-screen window of ours too. So capture can close for full-screen apps and open at the hotkey. A new NVIDIA device takes about 110 ms. Whether that window was in independent flip isn't known.
5. **Capture backend**, with `--measure` moved onto it.
   - **Done 2026-12-02** (D-036, accepted by the user the same day). `hootkey-capture` has the Desktop Duplication backend:
     - a shadow per monitor, with a keyed mutex, on that monitor's own device
     - 1 s waits, and reopening that backs off
     - a switch that closes and opens capture, keeping the device
     - readers that read tiles, or the whole frame when most are wanted

     Its parts without Windows (rects, retries, the switch, the capture thread, pixel buffers) are tested on a mock. `--measure` reads its marker from capture's frames. Two hands-off runs, both approved by you.
     - **Reads stay on the overlay's device.** With whole-frame reads back to back on it, the overlay's hand-off to the compositor came 1.3 ms later at p50 (n = 180 shows), and the time to the screen didn't change measurably. On a device of their own, neither changed. Reads took the same either way: 2.6–4.1 ms for the whole frame at p50.
     - **Opening with the device kept:** the first image came after 9.0–10.9 ms at p50 and 15.7 ms at most, and all were all dirty (n = 30), as in Spike G.
     - **`--measure` on the backend:** 90 invokes, all with their t2. To the screen: 20.4 ms at p50 and 29.8 ms at p95 (step 1: 18.9 and 31.6).
     - **Idle: not measured.** Capture starts only with `--measure` so far, so the everyday build has no new devices yet. The bar is step 7's.
     - **Left to step 7:** closing capture while a full-screen app is in front, and opening it at the hotkey. The switch is there, but nothing drives it yet.
6. **Tile cache:** states, hashing, hot tiles, seams.
   - **Done 2026-12-01** (D-035, accepted by the user the same day): `TileCache` in `hootkey-tilecache`, one per monitor, platform-free, with 20 unit tests of its own.
     - **In:** each frame's dirty rects, move rects included, in physical pixels, with the frame's time: what step 5's frames carry, as `hootkey_core` types, so it doesn't depend on `hootkey-capture`.
     - **Out:** the tiles due in the background (dirty, settled, not hot, not read in the last second), and when the next one will be, so the worker can sleep until then. At the hotkey, every tile that isn't clean, nearest the cursor first. Both only for the tiles it is told to watch, the gaps; all of them until then.
     - **Hot:** in most of the monitor's frames over the last second, and at least 7 times (D-035). Without the floor, one change on a quiet monitor is "most frames". A caret blinking twice a second isn't hot; typing is.
     - **Results by hash:** the last four per tile. A read whose pixels hash as one of them makes that result current again without a search. In a test, a caret blinking for 10.6 s cost 10 reads and one search.
     - **Reads:** for each tile, the physical area to read, every physical pixel its logical ones cover; and its logical pixels from what was read, the same as from the whole image (`pixels::downscale_from`, new). The rate limit counts reads at the hotkey too.
     - **Late frames:** a read says which image it saw. A frame that comes after a read of its image changes nothing, and a read of an older image leaves the tile dirty since the first change it missed.
     - **Seams:** a monitor's list is every tile's current result through `seams::join`, joined again only after a result changed. Tiles not done yet give their last result.
     - **Its own work is small:** a frame 0.2–2.3 µs, what's due 0.5 µs, joining 48 µs after a result changed (release, 2560 × 1440, this Mac's devcontainer).
     - **The tiles stay 256 / 32** (D-035). On the fixtures 256 / 32 finds 676 of 684 targets against 670, with 3 extras against 7, and searches a tile in 111 µs against 171; the CI gate would fail 320 / 32 on both. Step 3's corpus run, with the first version's rules, had 320 / 32 ahead by 24 of 1,553 targets. The corpus isn't on this Mac, so it wasn't run again; D-035 has the commands.
     - **For step 7:** a caret blinking in a watched tile is read once a second, about 1 ms each (Spike G), so about 0.1% of a core while it blinks, more than the 0.05 points vision may add on a still screen. The cache sees when a tile's hashes repeat, so it could read such a tile less often; that is step 7's to decide.
7. **Background loop and power policy**, with the Alt-Tab fix, the tray's switch and the config.
   - **Done 2026-12-02** (D-037, D-038, D-039, accepted by you the same day). Two hands-off runs, both approved by you.
     - **The loop:** one worker thread in `hootkey-engine`, below normal priority. It sleeps until a tile is due, reads a monitor's due tiles at once, and starts at most 4 passes a second. It holds back while hints are up. It asks accessibility for gaps at most once a second; until step 8 there are none, so every tile is watched.
     - **The power table,** as planned, plus one row: **capture parks after 60 s without input** and lets its devices go, NVIDIA's waking threads with them (D-037). Waiting for a still screen too wouldn't work: the taskbar's clock changes every minute.
     - **Battery saver** comes as an event. **`vision`** in the config is `"on"`, `"on-demand"` or `"off"`. **"Pause vision"** in the tray means `"off"` until you turn it on again.
     - **Full-screen apps** close capture on their monitor after 2 s, keeping the device. **Alt-Tab and Task View no longer count as full-screen apps**, nor does any window of explorer.exe (D-038). In M1's logs, 232 of 397 full-screen spells lasted under 2 s. Since 2026-12-18 it closes only after 10 s without input too ([D-zykja](decisions/2026-12-18-D-zykja.md)).
     - **The caret:** a tile whose reads keep finding pixels it held before is read less often, down to once in 16 s (D-039).
     - **Idle, 10 minutes:** 0.218% of a core over the 9 slices without input, over the bar. The quiet minutes, parked, were 0.151–0.176% (n = 5), as in step 1's baseline. Parked, vision's thread used 0 cycles. The costly minutes were Claude's own window being walked, File Explorer's events, and one minute with capture open after an input. That minute cost about 0.13 points more than the quiet ones, more than the 0.05 vision may add. So vision stays within its 0.05 points because capture parks, not because an open capture is cheap.
     - **Latency:** 90 invokes, all complete. To the screen 26.5 ms at p50 and 36.0 at p95: under the 100 ms bar and the 50 ms aim, but 6 ms later than step 5's run. The loop read and searched all through the run, since each invoke dirties the tiles under the hints. Listing windows, which vision doesn't touch, was twice as slow too, and there were 20% more hints, so one run can't say how much is the loop. A run with `vision = "on-demand"` would split it.
     - **Not tried:** a real Alt-Tab, full-screen app, lock, UAC prompt, battery saver switch or tray click. Each needs input.
     - **For step 8:** the app switches capture after the hotkey is handled, so a hotkey that reads tiles must open capture first, or use the cache. After a park, making the devices again took 10–61 ms, and the first image comes about 10 ms after that. The plan parks on no input before it looks at the hotkey, and whether the swallowed hotkey counts as input wasn't checked.
8. **Gaps, merge and the invoke path**, with the log, the report and the double hints.
   - **Done 2026-12-02** (D-040 to D-043, accepted by you the same day). Two hands-off runs, both approved by you: one before a fix to the deadline and one after it.
     - **Gaps and known areas:** each snapshot has both per monitor, cut by the windows above. Known areas are rule C's exact rectangles; gaps are whole 8 px cells (D-041). In the background they are composed at most once a second, when something changed: 9 times a minute in the run, 5–6 ms a minute in all.
     - **The hotkey:** the engine lists the cursor monitor's tiles that are in the gaps and not clean, and the worker reads them in one read while accessibility is composed. At 10 ms from the hotkey the engine takes what there is; tiles not done give their last result (D-042). Capture opens before the hotkey is handled, and after capture was closed or parked its tiles give nothing until read again (D-043).
     - **The merge:** vision hints only where accessibility is blind, ranked after its own at the same distance, at most 200 per monitor.
     - **Double hints:** an element inside a list item, tree item or tab gets no hint unless it has an action of its own (D-040).
     - **Log and report:** `invokes.jsonl` has the vision hints and boxes, the tiles wanted, read, hashed, searched and late with their times, and each action's source. `hootkey report` adds them, and the share of actions on vision hints per app.
     - **First measure run,** `measure-run.ps1 -PerCase 10`, 90 invokes, all complete, all with their t2:

       | | p50 | p95 | max | Budget or bar |
       | --- | --- | --- | --- | --- |
       | Hotkey to engine | 0.2 | 0.6 | 1.2 | 0.2; step 7's run had 0.54 at p95 |
       | Snapshots | 4.8 | 7.9 | 24.9 | composing in 8 |
       | Waiting for vision, after them | 0.4 | 9.5 | 10.9 | |
       | Hotkey to vision's end | 2.3 | 14.7 | 18.6 | 10 |
       | Merge and labels | 0.4 | 0.8 | 6.3 | 1 |
       | Hotkey to screen (t2) | 25.9 | 41.8 | 65.6 | 100, aim 50; step 7: 26.5, 36.0 |

       Times in ms.
     - **The read is what misses the budget.** Reads of 40 tiles or more took 10.0 ms at p50 and 14.6 at p95 (n = 27: only reads that came back before the engine took the results are logged). The 32 invokes that wanted 40 tiles or more had t2 at 32.5 and 62.4 ms. All 25 invokes with late tiles were among them, and in 19 every wanted tile was late. Reads of fewer tiles (n = 42) took 1.0 ms at p50 and 3.9 at p95, and none was late. Hashing took 1.4 ms at p95 and searching 2.0.
     - **Many tiles were wanted on display 5:** 52 at p50 there, against 1 and 2 on the others. Most are probably the tiles under the last invoke's hints: the run invokes every 1–2 s, and D-039 makes those tiles back off in the background. Which tiles they were wasn't logged.
     - **The engine met the deadline late.** Where the worker wasn't done by 10 ms, the engine took its boxes at 10.2–15.0 ms from the hotkey. Windows rounds a timed wait up to its clock tick. **Fixed after the run:** the engine now spins the wait. A read that would be thrown away because our hints may still be in the image is no longer made. Both are in the second run.
     - **Vision hints:** 70 per invoke at p50, 173 at most, over all three monitors, from 834 boxes at p50 before the merge.
     - **Accessibility's own hints fell in all 9 cases,** by 5–27%: with the window in front, from 832 in step 7's run to 663. The screen wasn't the same as in that run, so not all of it is D-040.
     - **Second measure run,** after the fix, the same script, 90 invokes, all complete, all with their t2:

       | | First run | Second run |
       | --- | --- | --- |
       | Hotkey to vision's end, p50 / p95 / max | 2.3 / 14.7 / 18.6 | 5.3 / 10.0 / 14.9 |
       | Snapshots, p50 / p95 | 4.8 / 7.9 | 3.6 / 5.5 |
       | Merge and labels, p95 | 0.8 | 0.6 |
       | Hotkey to screen (t2), p50 / p95 / max | 25.9 / 41.8 / 65.6 | 24.2 / 35.3 / 47.0 |
       | Invokes that wanted 40 tiles or more | 32 | 42 |
       | Of them, read back within 10 ms of the hotkey | 13 | 25 |
       | Their t2, p50 / p95 | 32.5 / 62.4 | 27.2 / 36.5 |
       | Invokes with late tiles; with every wanted tile late | 25; 19 | 32; 17 |
       | Tiles wanted on display 5, p50 | 52 | 79 |
       | Vision hints, p50 / max | 70 / 173 | 51 / 153 |
       | Hints, p50 | 796 | 634 |

       Times in ms.
     - **The deadline now holds.** 31 of the 32 invokes with late tiles ended at 10.0–10.1 ms from the hotkey. In the other, the snapshots took 18.4 ms, so the engine came to vision after the read had ended, at 14.9 ms.
     - **A read of most of a monitor still often misses.** 16 of the 42 reads of 40 tiles or more hadn't come back by the deadline, so every wanted tile gave its last result. A read can't be stopped once it has started. Since only reads that came back in time are logged, read times aren't compared between the runs.
     - **No read was skipped** because our hints might still be in the image (n = 90).
     - **The screen wasn't the same in the two runs:** the second had fewer hints and more tiles wanted. So not all of the faster t2 is the fix's.
     - **Not measured:** the share of actions on vision hints, since the run cancels every invoke; the first hotkey after a park; the cost of the spin.
     - **Not done:** dropping an owned dialog's elements from its owner's walk (step 3's outcome). Accessibility's own 5 ms snapshot budget waits the same way as vision's did, so it may be met late too.
9. **Measure and try:** the done table above, M1's 39-action check again with vision on (its driver isn't in the repository, so it is written again and committed), and then your daily use.
   - Hands-off: about 25 minutes for the measured runs.
   - **Measured 2026-12-02,** with step 8's merged build (badf9a8), vision on, in one hands-off run of about 23 minutes that you approved, after two short smoke runs. The new driver is `scripts/check-run.ps1` with `scripts/check-page.js` (D-044). D-044 and D-045 accepted by you the same day. All four measured rows pass, idle on the minutes that are truly still, as you chose after it was run again (D-045). Bambu Studio was judged on 2026-12-03, below. Your daily use was counted on 2026-12-09, and main's build checked again the same day, both at the end of this step.

     | Done table | Bar | Measured | |
     | --- | --- | --- | --- |
     | Canvas page | at least 95 of 100 buttons clicked on each monitor | 95, 100 and 100 (n = 100 each) | passes, just, on the 150% monitor |
     | Bambu Studio | judged by you | works, by your try on 2026-12-03 with D-047's build: 4 actions in it, all on vision hints | passes, with D-047 |
     | `hootkey-bench run` in CI | per-stage p50 and p95 on the committed fixtures | downscale, hash and search per tile, and the seams, on the 8 fixtures, on main at badf9a8 and on this step's PR | passes |
     | Idle, 10 minutes | 0.2% of a core; vision at most 0.05 points more | On truly still minutes (D-045): 0.185% (n = 8) and, run again, 0.177% (n = 8); vision's log has no frames or wakes in them. On every minute without input, as the script counts: 0.361% (n = 10) and 0.288% (n = 9) | passes on still minutes |
     | Hotkey to screen (t2), p95 | under 100 ms, aim 50 | 36.0 ms (n = 90) | passes |

     - **Canvas page,** `check-run.ps1 -Check canvas`: each button once on each monitor, in a Chrome app window with a viewport larger than 1280 × 800, so that rule C doesn't make the page known. All 295 buttons clicked were clicked on vision hints. Hotkey to compositor (t1): 12.6 ms at p95 (n = 300). t2 wasn't measured, since the check runs without `--measure`.
     - **The 5 misses were all on display 1, at 150%,** in one row ("Icon and text": a faint fill, an icon and a word), every other column. Each click landed on the button below, one row (80.5 px) down, so vision had no box for those 5. Display 1 had 122 vision hints in each of its 100 invokes, so it isn't timing. A likely cause is the tile seams: the bench loses 5 of 121 detections at seams on the same page at 150%. Not checked. **Later, not the seams (D-051, accepted by you 2026-12-05):** the light fill has no outline at 150%, but one edge of each box can land on a column of its own, and the detector took it for a letter. As its line's tallest piece it widened the gap to the next button's icon, so 2–3 buttons became one label. A stroke's height no longer sets that gap. Display 1 then clicked 100 of 100, in a hands-off check you approved, with only display 1 connected.
     - **The seams on the canvas page (D-052, accepted by you 2026-12-05):** D-051's sweep still lost whole rows where a row lay across a tile seam: 534 misses on the light page and 506 on the dark, in 693 placements each. A tile that saw only a sliver of a row took it for one wide element, and the join made the row one box. Such a sliver now gives way to the tile that saw the row whole. The sweep then misses none at 150%, and display 1 again clicked 100 of 100.
     - **Clicks go to the centre of vision's box,** not the button's: within 1 px of the button's centre in 140 of 200 at 100% and 53 of 95 at 150%, at most 62 px off, all on the button.
     - **M1's 39 actions, vision on,** `check-run.ps1 -Check actions`: **39 of 39** did what they should and landed within 1 px of their target's centre: 12 clicks, 9 right clicks, 9 double clicks and 9 moves, in Chrome, File Explorer, VS Code and the canvas page, on all three monitors. Each was read back from the app. 3 were on vision hints (the canvas clicks), 36 on accessibility's. t1: 21.2 ms at p95 (n = 39).
     - **Chrome's boxes aren't quite the page's:** Chrome's accessibility box for a page element was up to 2 px off where the page drew it at 150% (n = 4), and 1 px at 100% (n = 8). Hootkey clicks Chrome's box, so the check measures against it and logs the difference.
     - **VS Code still has two hints on each file:** a row holds a group with an action of its own, 8 px in from the left, so D-040 keeps its hint. On displays 1 and 5, the first label went to that group's hint, and the actions landed within 1 px of its centre and did what the row's would (8 of 12). On display 6 they went to the row's (4 of 12).
     - **Hotkey to screen,** `measure-run.ps1 -PerCase 10`, 90 invokes, all complete, all with their t2:

       | | p50 | p95 | max | Step 8's second run, p50 / p95 |
       | --- | --- | --- | --- | --- |
       | Hotkey to engine | 0.1 | 0.3 | 0.6 | |
       | Snapshots | 3.2 | 4.5 | 17.6 | 3.6 / 5.5 |
       | Hotkey to vision's end | 1.5 | 10.0 | 10.0 | 5.3 / 10.0 |
       | Merge and labels | 0.3 | 0.4 | 0.4 | 0.6 at p95 |
       | Hotkey to screen (t2) | 21.5 | 36.0 | 76.9 | 24.2 / 35.3 |

       Times in ms. Vision hints: 24 at p50, 71 at most. Hints: 622 at p50. Invokes with late tiles: 9, against 32 in step 8's second run; 12 wanted 40 tiles or more, against 42.
     - **Idle,** `idle-run.ps1 -Minutes 10`, the everyday build: **0.361% of a core** over 600 s, all 10 slices without input. Over the bar.
       - By slice: 1.702, 0.430, 0.236, 0.204, 0.229, 0.155, 0.164, 0.143, 0.194 and 0.152. The last 7: 0.177 on average, 0.143–0.229.
       - The first two slices were mostly Chrome: windows of it that Hootkey doesn't walk raised 1,079 and then 96 events a minute, mostly renames, creations and removals, against 2–68 a minute from all apps later. In the first minute the worker listed windows 136 times, against about 30 later. Which Chrome window it was isn't known. Capture was open for the first slice's first 3 s, after an input before the run.
       - By thread, over the whole run: the accessibility worker 0.12% (20.5 wakes a second), the event listener 0.11% (65.4), NVIDIA's driver threads 0.098% (two at 64.8), the main thread 0.01, vision 0.01, and the three capture threads under 0.005 each. Not split by slice. In step 1's baseline, the event listener took 0.02%.
       - Vision on against off wasn't measured as a run, as you chose. By its threads, vision took about 0.01 points. Capture was parked from the first slice's fourth second on.
     - **Idle again,** the same day, with your approval: `idle-run.ps1 -Minutes 10` on your held Hootkey, the same build, 10 minutes after it started. **0.288% of a core** over the 9 slices without input (0.302% over all 10). Over the bar again.
       - By slice: 0.208, 0.141, 0.136, 0.433 (input), 1.171, 0.170, 0.175, 0.148, 0.173 and 0.266. Without the slice after the input: 0.177 on average (n = 8), as in the first run's last 7.
       - **The costly slice was capture's.** An input in the fourth slice opened capture for 60 s, as D-037 has it, and in that minute 1,177 frames came, about 20 a second, so the screen wasn't still. What drew them isn't known. Capture's threads, vision's, and the driver thread that came with capture's devices took about 0.1 points of the run, about 0.6 s of a core, nearly all in those two slices. In the parked minutes they took nothing.
       - By thread: the accessibility worker 0.08% (12.9 wakes a second), NVIDIA's driver threads 0.141% in all, the capture threads 0.04, 0.01 and 0.01, vision, main and the event listener 0.01 each. The event listener woke 4.3 times a second, against 65.4 in the first run, so that was Chrome's burst.
       - **What the two runs say:** in minutes with no input, no burst of events from other apps and capture parked, Hootkey took 0.177% of a core, under the bar, and vision nothing. The script counts every minute without input, and both runs had a minute or two that cost more: other apps' events in the first, and in the second, capture open after an input while the screen changed. An open capture with frames coming costs about a point of a core: step 7 measured 0.13 points more for its open minute; its frames weren't counted.
       - **You chose to count only the minutes that are truly still** (D-045): no input, capture parked all through, and not in or right after a burst of more than 100 events a minute from other apps. On those: 0.185% of a core in the first run (n = 8: all but the burst and the minute after it) and 0.177% in the second (n = 8: all but the input's minute and the open capture's). With the minute after the burst counted, the first run would be 0.212% (n = 9). The 100 events and the minute after a burst were my proposal; you accepted them.
       - Threads: the run saw 157 and the process had 90 just after, so the 35 started during the run (capture's devices made again) ended too.
     - **Reads at the hotkey still miss the budget** (D-042's open question). Over the three runs, 429 invokes:
       - 69 of the 80 invokes that wanted 40 tiles or more had late tiles. In 61 of them the read hadn't come back by 10 ms, so nothing was hashed. 2 made no read, since our hints might still have been in the image.
       - Reads that came back took 0.09–0.20 ms a tile at p50 by run (reads of 10 tiles or more, n = 127). At that rate, 74 tiles, the usual count on display 5, take 7–15 ms.
       - 87 of the 156 invokes that wanted fewer than 40 had late tiles too, 86 of them on display 1, at 150%. There the read came back (5.2 ms at p50), but hashing took 0.4 ms a tile, so 10 of 30 tiles were hashed at p50. Why hashing costs that much there wasn't looked into.
       - The check runs change the screen and invoke about once a second, so they want more tiles than daily use may. Daily use isn't measured.
     - **Follow-up of D-042: reads in chunks, nearest the cursor first** (D-046, accepted 2026-12-03). At the hotkey, vision now reads only the tiles nearest the cursor that it can read, hash and search by the deadline less 1 ms, in a few reads, the first planned in half the time. Tiles not read stay dirty. Measured 2026-12-03 with `measure-run.ps1 -PerCase 10` and the PR's build (392045a), in a hands-off run of about 3 minutes that you approved: 90 invokes, all complete, all with their t2.

       | | Step 9's run | Step 8's second run | With D-046 | With the fix |
       | --- | --- | --- | --- | --- |
       | Invokes that wanted 40 tiles or more | 12 | 42 | 38 | 30 |
       | of them, nothing hashed | 8 | 17 | 0 | 1 |
       | of them, 8 tiles or more hashed | 4 | 19 | 35 | 28 |
       | of them, tiles hashed | 297 of 904 | 1,086 of 2,783 | 1,419 of 2,429 | 775 of 1,867 |
       | Invokes with a read not back by the deadline | 8 | 16 | 3 | 4 |
       | Invokes with tiles late | 9 | 32 | 33 | 30 |
       | Tiles wanted, all invokes | 1,075 | 2,914 | 2,607 | 1,960 |
       | Vision hints, p50 / max | 24 / 71 | 51 / 153 | 26 / 148 | 66 / 82 |
       | Hotkey to vision's end, p50 / p95 / max | 1.5 / 10.0 / 10.0 | 5.3 / 10.0 / 14.9 | 3.5 / 10.0 / 10.5 | 1.7 / 10.0 / 10.3 |
       | Hotkey to screen (t2), p50 / p95 / max | 21.5 / 36.0 / 76.9 | 24.2 / 35.3 / 47.0 | 22.3 / 33.1 / 37.7 | 27.4 / 51.6 / 106.0 |

       Times in ms; n = 90 invokes in each run, all complete. "With D-046" is its first build (392045a); "With the fix" is 251fc58, measured later the same day (below). Reads and hashing go nearest the cursor first, so 8 tiles hashed are the nearest 8.
       - **A read not back** is the new log field (`tiles_reading`) here. In the earlier runs, which made one read, it is the invokes with late tiles and nothing read. The 3 were each a second read, of 15, 15 and 3 tiles. The first read came back in all 90 invokes.
       - **This run wanted 2.4 times the tiles of step 9's,** about as many as step 8's second run. Display 5 wanted 52–84 tiles in all 30 of its invokes. Display 1 wanted all 40 in 8 of Edge's 10, where step 9's run wanted them once and then 2. The canvas check below wanted 3 times step 9's tiles on the same page, so this is likely this change's own doing, not the screen's. Vision's log had 2,632, 1,807 and 1,808 frames a minute, against 1,287, 1,624 and 888 in step 9's run.
       - **Display 1, at 150%,** hashed 1–12 of its 40 tiles (n = 8). A tile costs 0.45 ms there at p50, for the downscale. 3 hashed fewer than 8. In one of them the worker was still in a background read and started at 7.4 ms. **Later (D-054, accepted by you 2026-12-05):** the downscale now sums in 16 bits, 8 at a time, with the same bytes. In a canvas check with only display 1, hashing took 0.15 ms a tile at p50, against 0.42 ms in D-052's run, and invokes that wanted 20 tiles or more hashed 69% of them, against 35%. 14 of 100 invokes still had tiles late, against 21; in those the read is now the larger part.
       - **Invokes that wanted 40 or more stopped at 8.6 ms at p50** (n = 31 with tiles late), when the next read no longer fitted before the 1 ms margin.
       - **Fewer than 40 wanted:** 2 of 38 had late tiles, against 0 of 37 in step 9's run. One was on display 1 (9 of 20 hashed). One was on display 6, whose second read, of 3 tiles, wasn't back (12 of 15 hashed). One read of all 15 might have been back: each read costs about 1 ms of its own.
       - **The 10.5 ms for vision's end** was an invoke that reached the engine at 9.8 ms and wanted no tiles.
       - **Canvas page,** `check-run.ps1 -Check canvas`, the same day and build, in a hands-off run of about 6 minutes that you approved: **95, 100 and 100 of 100 buttons clicked, as in step 9,** all 295 on vision hints. The 5 misses were on display 1 again. t1: 12.5 ms at p95 (n = 300), against 12.6.

         | At the hotkey, n = 300 | Step 9's canvas run | With D-046 | With the fix |
         | --- | --- | --- | --- |
         | Invokes that hashed nothing | 51 | 9 | 3 |
         | Invokes with a read not back by the deadline | 51 | 10 | 4 |
         | Tiles hashed | 1,218 of 6,549 (19%) | 7,175 of 19,555 (37%) | 3,293 of 6,894 (48%) |
         | Tiles wanted, p50: displays 1, 5 and 6 | 26, 74 and 0 | 39, 84 and 82 | 32, 28 and 0 |
         | Tiles wanted, mean: displays 1, 5 and 6 | 25, 39 and 1.7 | 37, 82 and 77 | 24, 26 and 19 |
         | Invokes with tiles late | 132 | 280 | 136 |
         | Vision hints, p50: displays 1, 5 and 6 | 122, 136 and 137 | 128, 136 and 192 | 175, 183 and 140 |

         Step 9's are the first 300 Chrome invokes of its check run in the invoke log.
       - **3 times the tiles were wanted on the same page.** Vision's background read about 3,700 tiles a minute, against 6,400–7,200 in step 9's canvas run. Tiles counted as repeating rose to 199 a minute, against at most 105.
       - **Why: a loop.** A diagnostic build logged at each hotkey why each wanted tile hadn't been read in the background, in a canvas check on displays 1 and 6, 40 buttons each, that you approved. 2,479 of the 2,547 wanted on display 6, and 1,269 of the 1,275 on display 1, were waiting out the background's limit of one read a tile a second. Most of them were repeating, which doubles the limit. The hotkey's read of a tile counted toward that limit, and as a repeat when it found the pixels the tile had. So the background didn't read the tile before the next hotkey, which found it dirty again. In step 9's canvas run, the hotkey hashed no tile on display 6, so the loop couldn't start there.
       - **The fix:** a read at the hotkey now cleans the tile and gives its result, but leaves the background's schedule alone (D-046). In the same check with it, which you approved: no tile was repeating at any hotkey, and 38 and 40 of 40 buttons were clicked.

         | Tiles at the hotkey | Step 9's canvas run | Without the fix | With it |
         | --- | --- | --- | --- |
         | Display 6: wanted a hotkey, mean | 1.7 | 64 | 36 |
         | Display 6: invokes with tiles late | 2 | 37 | 17 |
         | Display 1: wanted a hotkey, mean | 25 | 32 | 40 |
         | Display 1: invokes with tiles late | 81 | 39 | 39 |

         n = 100 hotkeys a display in step 9's run, 40 without the fix, and 40 and 39 with it.
       - **Two effects of our hints' frames remain** in the check, where hotkeys come 1.1 s apart. Each hotkey dirties every tile on its display, as our hints' frames count as changes. Display 6 wanted 75 to 84 tiles at every other hotkey: those tiles kept 1 repeat each, so the background reads them every 2 s. Display 1 was hot from its second hotkey on, as our hints' frames kept it from a second with no change, and hot tiles are read only at the hotkey. Both start by chance. D-046 has the details. D-049 ends both (below).
       - **The measure run and the full canvas check with the fix** (251fc58), the same day, in hands-off runs of about 9 minutes that you approved. Their columns are in the two tables above.
         - **Canvas page: 95, 100 and 100 of 100 buttons clicked,** as before, all 300 actions on vision hints. The tiles wanted are back to step 9's: 6,894, against 19,555 with the first build and 6,549 in step 9's run. 48% of them were hashed, against 37% and 19%. Display 5, which hashed 6% in step 9's run, hashed 70%. The background read 4,000–6,700 tiles a minute, against about 3,700 and 6,400–7,200, and repeating tiles were 29–66 a minute, against up to 199 and 105. The two effects showed again: display 5 wanted 39–58 tiles at every other hotkey, and display 6 wanted 84 at about every fourth or fifth.
         - **Measure run:** 1,960 tiles wanted, against 2,607 with the first build. Of the 30 invokes that wanted 40 or more, 1 hashed nothing and 28 hashed 8 or more. Display 1 wanted all 40 in Edge's 10 invokes, and display 5 wanted 53–83 in 20 of its 30.
         - **t2 was slower in the measure run:** 27.4 ms at p50 and 51.6 at p95, against 22.3 and 33.1. Not vision's: it ended by 10.3 ms in all 90 invokes. The screen had more on it, 938 hints at p50 against 648. The slow invokes were in the Claude app, where the accessibility snapshot took up to 84 ms and t2 was 100.2 ms at p95 (n = 30). In Explorer and Edge, t2 was 39.1 and 38.5 ms at p95 (n = 30 each), against 31.4 and 33.5.
       - **Not measured:** daily use; how far the learned costs were from each read's; how often the two effects start; how much of the slower t2 was the screen's.
     - **Bambu Studio, first try, 2026-12-03,** with main's build (4915ef9):
       - You found no hints on the Prepare tab's top bar, and none on the update dialog's buttons.
       - Hootkey's walk reports those as panes with no action. Rule C counted them as known, so neither accessibility nor vision hinted them. On the dialog's buttons, a paragraph of its release notes also runs past the page's edge.
       - **D-047, proposed the same day:** such panes are a gap, and a page's elements are cut to the page. On Spike F's corpus that gives Bambu Studio 90 more vision hints, and no other app any. By eye, 73 of the 90 are on a control that had no hint before (the tabs, the title bar's buttons, Slice and Print, the settings panel's lists and tabs, and the dialog's 3 buttons), 9 more are a second hint on one of those, and 8 are on something that doesn't click.
     - **Bambu Studio with D-047's build (dda6637), the same day: it works,** your verdict. You then accepted D-047. From the invoke log, in about a minute of use:
       - 4 hotkeys with Bambu Studio in front, and 4 actions in it, one of them from a hotkey on another display. All 4 were on vision hints. The last of the 4 hotkeys clicked another window, on accessibility's hint. (Corrected 2026-12-09: this said 5 actions in it, all on vision hints.)
       - 97–167 vision hints a hotkey (131 at p50, n = 4). t1 10.2–10.8 ms.
       - 3 of the 4 hotkeys had late tiles: 20–39 of the 78–84 tiles they wanted. The 4th wanted 57, and none were late.
       - One walk of Bambu Studio's window gave up at its 500 ms limit, so the 2 hotkeys after it had an incomplete accessibility snapshot. Its walks took 198–431 ms at p50 and up to 1,038 ms (n = 39 over 3 minutes), as with main's build earlier that day (284–442 ms at p50). D-047 doesn't change the walk.
       - **Not measured:** which controls you clicked, since the log keeps no names; whether the late tiles or the cut walk hid a hint you wanted; the 8 wrong hints in use.
     - **Our hints' frames (D-049, accepted by you 2026-12-04),** D-042's other option, in two hands-off runs that you approved. Our overlay presents its whole monitor, so what else changed in a frame with our hints can't be told apart. Those frames still dirty their tiles, but no longer make them hot or put them behind a repeating tile's wait. D-049 has the table.
       - **Canvas page: 95, 100 and 100 of 100 buttons clicked,** as before. 1,072 tiles wanted, against 6,894 with D-046's fix, and 21 invokes with tiles late, against 136 (n = 300). D-046's two effects are gone.
       - **Measure run:** 1,467 tiles wanted, against 1,960, and 24 invokes with tiles late, against 30 (n = 90). None of the tiles wanted had changed only under our hints. 6 invokes hashed nothing, against 1, all on display 1 in Edge within 8 s.
       - **The background reads more while hotkeys come:** 2.0–2.7 s of the worker's time a minute in the canvas check, against 1.4–1.8 s.
       - **The log says why tiles were wanted:** capture had stopped, changed only under our hints, hot, just changed, waiting to be read again, or due.
     - **Your daily use, from the invoke log,** counted on 2026-12-09: from D-047's build on 2026-12-03 12:46 to 2026-12-05 23:17. Left out are 1,213 invokes from the check runs, Spike K's builds and D-053's session. Your hotkeys came on 3 days: the afternoon of 12-03, the morning of 12-04, and the evening of 12-05. Three monitors were connected on 12-03 and 12-04, and display 1 alone on 12-05.

       | Daily use | D-047's build | D-049's (9bc9671) |
       | --- | --- | --- |
       | Hotkeys | 158 | 65 |
       | Actions, all clicks | 138 | 57 |
       | Of them on vision hints | 7 (5.1%) | 0 |
       | Vision hints a hotkey, p50, of all hints | 19 of 569 | 8 of 422 |
       | t1, p50 / p95 / max, ms | 10.7 / 16.4 / 44.1 | 10.4 / 21.9 / 26.9 |
       | Incomplete snapshots | 2 | 0 |
       | Hotkeys with tiles late | 98 | 38 |
       | First hotkeys after a park | 2 | 3 |

       - **Vision hints are rarely what you click.** 6 of the 7 actions on vision hints were in Bambu Studio, and they were all its actions. With D-049's build, none of the 57 actions went to Bambu Studio. Yet nearly every hotkey showed vision hints: 156 of 158, and 62 of 65. Whether those you didn't use were wrong or in the way isn't logged.
       - **t1 is far under the 100 ms bar:** 17.1 ms at p95 over all 223 hotkeys. t2 wasn't measured, since daily use runs without `--measure`.
       - **Tiles were late in 136 of the 223 hotkeys,** so some vision hints came from older results. With D-049's build, display 1 at 150% had late tiles in 24 of its 32 hotkeys, display 5 in 10 of 20, and display 6 in 4 of 13. D-054 makes display 1's hashing faster, but its build has no daily use.
       - **The first hotkey after a park** had no vision hints on its monitor, as D-043 says: 5 of the 223 hotkeys came before any other input had opened capture again. The hotkey after each of the first 4, 4–8 s later, had 134, 213, 7 and 7 vision hints. In the other 18 hotkeys after a park, other input had opened capture 12 s or more before.
       - **Hints were gone for about 5 waking hours on 12-04.** At 16:02 a display change restarted the hints, and the start failed: the old WinEvent listener was still running. Nothing tried again until the next display change, the next evening. It was 1 failure in 10 such restarts since 11-23. D-059 fixes it.
       - **Not measured:** daily use with main's build; which hints were wrong, since the log keeps no names; how often you wanted a hint that wasn't there.
     - **Main's build checked again, 2026-12-09** (81f8a35, with D-047 to D-059), in hands-off runs that you approved, on the three monitors:

       | Done table | Bar | Step 9, badf9a8 | Main, 81f8a35 |
       | --- | --- | --- | --- |
       | Canvas page | at least 95 of 100 on each monitor | 95, 100 and 100 | 100, 100 and 100 |
       | Idle, truly still minutes (D-045) | 0.2% of a core | 0.185% and 0.177% (n = 8 each) | 0.196% (n = 8) |
       | `hootkey-bench run` in CI | per-stage p50 and p95 | passes | passes, on main at 6b0a852 |
       | Hotkey to screen (t2), p95 | under 100 ms | 36.0 ms | not measured; t1 12.6 ms in the canvas check (n = 300) |

       - **Canvas page:** all 300 clicks on vision hints. Within 1 px of the button's centre: 54 of 100 at 150%, against 53 of 95, and 140 of 200 at 100%, as before. At most 29 px off, all on the button.
       - **But the hotkey wanted 5 times the tiles of D-049's check:** 5,244 against 1,072, and 4,492 of them had changed only under our hints, against 421. 94 hotkeys had tiles late, against 21. The pace was the same: a hotkey every 1.09 s, with the hints on screen for 0.63 s. D-054's check on display 1, with 3adf912's code, didn't show it, so it came with D-055 to D-059, perhaps the soft labels' shadow. Why wasn't looked into.
       - **Idle, run twice on the held build.** The first run had Task Manager open, which redraws every second: 0.254% of a core on its 8 still minutes, as accessibility walked it for 53–575 ms a minute. That is under D-045's burst of 100 events a minute, so those minutes count. With it closed: **0.196%**, under the bar by 0.004. Minutes without events from other apps cost 0.157–0.164%. Vision took nothing while parked: no frames and no wakes.
       - **Not measured:** t2; vision on against off as a run; M1's 39 actions; Bambu Studio with this build.
     - **Not measured:** Bambu Studio past 2026-12-03 (6 actions in it in all, all on vision hints); vision on against off as a run.
     - **Left for after M2:**
       - On the 100% dark canvas page, D-052's sweep still misses one button at 21 of 693 placements.
       - At the hotkey, reading is now the larger cost on display 1: 4.8 ms at p50 against 3.2 ms for hashing, in the 14 hotkeys with tiles late in D-054's check.
       - The tiles changed only under our hints in the check above.
       - Accessibility's 5 ms snapshot wait still uses `Condvar::wait_timeout` (`hootkey-a11y/src/win/mod.rs`), so it may be met late, as vision's was.
       - An owned dialog's elements still come in its owner's walk.
       - D-048's second, signed build with uiAccess was made on 2026-12-10, and gives hints over Lenovo System Update, which runs as administrator. A lock and unlock, a quit sent from a normal-integrity program, and the tray menu all work with it.

**Left out unless it pays: scroll offsets.** The brief wants vertical shifts found by per-row hashes, so that detections move along with a scroll. Searching the tiles again after a scroll may cost so little that it isn't worth it. Step 3 gives that cost: if a whole monitor's tiles take more than 50 ms of one core, scroll offsets become a step between 6 and 7 (open question 4).

## Where this differs from the brief

| The brief | This plan | Why |
| --- | --- | --- |
| Vision fills gaps; keep vision-only elements above a threshold | Only inside gaps, and never on what accessibility knows isn't clickable | Hints are already at 598 of 1,000 at p50, and web pages are full of words |
| Other monitors may finish a moment later | Never after the hints are shown | Labels would move while you type |
| Re-detect once the screen is still | Per tile | D-008 |
| Scroll offsets | Only if measured to pay | Searching again may be cheap enough |
| CI fails on 20% slower | The same, against the base commit on the same runner | Shared runners vary |

## Risks

- **The classical detector may not be good enough** for the apps that need it. Step 3 finds out before most of the work is spent.
- **Gaps may be wrong.** An app can report one element per region, or elements whose bounds don't match what's drawn. Then vision stays off where it's needed. Spike F measures it on the real apps, and a config list could force vision on for an app.
- **Clickable text that accessibility calls plain text**, such as a web page's own click handlers, gets no hint from either side. It gets none in M1 either.
- **Moving 3D views are hot tiles,** searched only at the hotkey, possibly a whole monitor of them. A full read took up to 16 ms at p95 in Spike B, so the 10 ms deadline will cut some off.
- **A full-screen remote desktop or canvas app** is where vision is needed most. So capture stays open there while there is input, and closes after 10 s without any ([D-zykja](decisions/2026-12-18-D-zykja.md)). Whether an open duplication costs such an app, or a game, independent flip isn't known. The same check is still open for the overlay (D-011).
- **Screen pixels are sensitive.** They stay in memory, are never logged, and are only saved by `collect`.

## Not settled from M1

These stay in M1's list and don't block M2: Ctrl+Alt+Del while hints show, the untested items, and the two unexplained events there. No run since 2026-11-23, when Hootkey began recording how runs end, has left a warning or a panic about an unexplained exit. The taskbar fix (D-023) still needs a look by eye on your desktop.

## Open questions for you

Answered on 2026-11-25 by approving the plan as drafted. Two are left for later.

1. **Which app is the done check?** I suggest Fusion 360 or Bambu Studio, whichever you use more, once Spike F says what its tree misses. Or name another, such as a remote desktop.
   - **Left until Spike F** shows what each tree misses.
   - **Answer, 2026-11-27, after Spike F:** Bambu Studio (D-027).
2. **Vision only where accessibility is blind,** as planned, or everywhere? I suggest only there. And on by default, since pixels never leave memory?
   - **Answer:** only there, and on by default.
3. **May `collect` save screenshots of your real apps** into a git-ignored folder, only when you run it, for the local corpus? Without it, the detector is tuned on our own pages alone.
   - **Answer:** yes.
4. **Scroll offsets only if step 3 shows they pay:** is that OK, or do you want them regardless?
   - **Answer:** only if it pays.
   - **Step 3, 2026-11-27:** a whole monitor's tiles take 10–16 ms of one core at 100% and 21–23 ms at 150%, under the 50 ms bar, so they don't pay.
5. **"Near zero" as 0.2% of a core** for all of Hootkey on a still screen: is that the bar you had in mind? Step 1 may show that today's Hootkey is already above it.
   - **Answer:** yes.
6. **After M2:** the brief's next milestone is macOS (M3), and M0's plan says there is no Mac here. Is there one by now? If not, I suggest M4 (webcam) before M3, since it needs only this machine and the C920. It doesn't change M2.
   - **Left until M2 ends.**
   - **Put to you again on 2026-12-09, as M2 ends.** There is a Mac now. M3's plan was approved on 2026-11-27, and its Part A, M1's hints on the Mac, was built and measured by 2026-12-03. Its Part B, vision on the Mac, was approved on 2026-12-04, with step 8 and Spike L done (D-050). Part B's next steps wait for M2's sign-off, so that what they reuse stops changing (M3.md). M4 has only notes on prior art ([plans/M4-prior-art.md](plans/M4-prior-art.md)). So the choice is M3's Part B or M4 next.
   - **Answer, 2026-12-09:** both, on different machines. M3's Part B goes on in parallel on your Mac, with a session there. On this Windows machine, M4 (webcam) comes next.
   - **Since then, 2026-12-18:** the Mac app shows vision's hints, and Part B has its measuring left, step 13 ([plans/M3.md](plans/M3.md)).
