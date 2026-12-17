# Decisions

Newest first. Each entry: date, context, options, measurements, decision. Decisions without numbers say so.

## D-080 · 2026-12-17 · A new window is read by accessibility until it stands still, not once

- **Context:** with D-079's rule, Task View still had 47, 81 and 179 vision hints at three presses in a row on 2026-12-16. A window seen for the first time was walked at once, and after that only when it raised events. Task View's thumbnails slide and grow into place as it opens, and it raises no event when they get there. So a walk in the middle of that could be its last until Task View closed. A thumbnail that walk missed counts as a gap, and everything vision finds in it gets a hint. Each opening makes new windows, so each can go wrong.
- **Options:**
  - **(a) New windows, until they stand still:** walk again, half a second apart, until a walk finds what the one before did, up to a limit.
  - **(b) New windows, once more,** as Chromium's were (D-013). If that walk is in the animation too, its areas stay.
  - **(c) Every window, after every walk that found a change.** It would also cover an animation inside a window that was already open.
  - **(d) A walk at the hotkey.** Task View's take 33 ms at p50 and 61 at most (n = 9), and other apps' more, on the path that has 100 ms in all.
  - A rule for Task View's class was ruled out, as in D-079.
- **Measurements:**
  - **The cause, live:** on 2026-12-17, Task View opened twice, with a second copy of the accessibility provider reading both monitors about 5 times a second. In the first opening it had two of the main monitor's five thumbnails missing and two more at sizes they only had on the way, and it stayed so for the 6 s Task View was open. 134–141 of vision's boxes there counted as in a gap, 127 of 134 inside the two missing thumbnails. In the second opening all five were right, and 1–4 boxes did.
  - **Before and after, live:** the same day, 12 openings in a run you approved, 6 with the old walks and 6 with the new, in the order old, new, new, old. Each opening was judged by a walk asked for 2 s after it, of the 11 thumbnails on both monitors:

    | | Old | New |
    | --- | --- | --- |
    | Walks of each window without an event | 1 | 3 |
    | Thumbnails wrong at 0.3 s, of 11 | 10 in all 6 openings | 10 in all 6 |
    | at 0.6 s | 10 in all 6 | 0 in 5, 4 in 1 |
    | at 0.9, 1.2, 1.6 and 2 s | 10 in all 6 | 0 in all 6 |

    The second walk, about half a second after the first, always found the final places, and the third found the same. A walk took 8–44 ms, but for one of 523 ms.
  - **Hootkey with the fix,** in the same 12 openings, one press 1.2 s after each: 0 or 1 vision hint each time, against 47–179 on 2026-12-16. The hints were ready (t1) in 9.6 ms at p50 and 11.4 at most.
  - **What (c) would cost,** from your logs of 2026-12-03 to 12-17 (6,934 minutes): 16.3 walks a minute today, and 60,355 of 115,300 found a change. So up to 8.7 more a minute, 53%, about 1 s a minute at each app's median time.
  - **What (a) costs:** at most 3 more walks for each window seen for the first time: 1 if it stands still, and 2 for Task View. Chromium's windows already had 1. How many new windows there are isn't logged.
  - **Tests:** 5 new ones for the scheduler. With a fixed number of repeats, 4 of them fail.
- **Decision:** (a), with at most 3 more walks, for every window on Windows.
  - **The first walk always gets a second,** since there is none before it to compare with. That covers the skeleton that Chromium and Electron return first, so they need no rule of their own any more.
  - **"The same" means the same clickable elements in the same places,** as for the pace after events (D-013).
  - **After the 3, or once it stands still,** a window is walked after its events only, as before.

  Accepted by the user on 2026-12-17.
- **What stays wrong:**
  - **A press in the first half second or so** can still meet areas from the middle of the animation.
  - **A window that was already open and animates without an event at the end,** such as a panel that slides out, or one that is shown again, such as Start. That is (c), and no such case has been measured.
  - **Task View in the default build,** as in D-079: its window isn't listed there, so it isn't walked at all.
- **The Mac:** nothing changes. Its provider asks for no repeats.
- **Not measured:** daily use; other apps that animate as they open.

## D-079 · 2026-12-16 · Vision's older results are kept with the windows they were read from, and at the hotkey a box is left out when another window is on top there now

- **Context:** on 2026-12-16 you pressed the hotkey in Task View, with the `uiAccess` build, and got 226–241 hints, 171–186 of them from vision, on things that don't click. A fresh read of Task View gave 1 vision hint a monitor, so they weren't from its own picture. Two causes were found: older results, which are this decision, and thumbnails that accessibility had in the wrong place or not at all, which is D-080. How many hints each gave that evening isn't known. At the hotkey vision reads the cursor's monitor until 10 ms (D-042, D-046), and tiles not done by then give their last result, as every tile of the other monitors does. An opening animation makes tiles hot, and hot tiles aren't read in the background until a second after they stop changing. Nothing recorded which window a result came from, so the old window's boxes met the new window's gaps.
- **Options:**
  - **(a) By window:** leave out an older result where another window is on top now. Per tile, or per box, since a tile can span several windows.
  - **(b) By change:** leave out the result of every tile that changed, other than by our own hints, and wasn't read again.
  - **(c) Read sooner** in the background after a window change. It shortens the time, but a hotkey within it still gets the old boxes.
  - A rule for Task View's window class was ruled out: the taskbar's previews have the same class, and only vision can find what is in them ([K-uiaccess.md](spikes/K-uiaccess.md), section 2).
- **Measurements:**
  - **The cause, in tests:** with a fake capture, a window switch and every tile late, all 24 of the old window's boxes were given, on the refreshed monitor and on the other one. With the rule, none are.
  - **In a real Task View,** on 2026-12-17, with the rule, opened twice with three presses each: 29–192 hints were left out at each press, 113 and 192 of them at the first press of each opening, 0.7 and 0.2 s after Task View came up. Vision showed 0, 3, 3, 15, 1 and 1. On 2026-12-16 the same build still had up to 179, which led to D-080. With both, at 12 presses 1.2 s after Task View opened, 58–130 hints were left out and 0 or 1 shown.
  - **What (b) would cost,** from your invoke log of 2026-12-16 (n = 333 hotkeys where vision refreshed and hints were shown): at least 150 (45%) had 20 or more late tiles that had changed by something other than our hints, and at least 231 had one. Each would lose those tiles' hints, in the same window too. 6 of the 10 actions on vision hints that day were in such hotkeys; whether on a hint from a late tile isn't logged.
  - **The rule's time at the hotkey,** i7-12700H, release build: 84 tiles at 150% with 855 boxes and 40 windows, the middle of three runs of 1,000 rounds on 2026-12-17. Joining the tiles' results again is what a hotkey already does after any result changed:

    | | p50 | p95 |
    | --- | --- | --- |
    | Joining again, as before | 0.37 ms | 0.50 ms |
    | The rule, no window gone | 0.09 ms | 0.11 ms |
    | The rule, 418 boxes left out; includes joining the rest again | 0.29 ms | 0.41 ms |
    | Counting the hints left out, after the show, all 855 boxes | 0.89 ms | 1.08 ms |

  - **Listing the windows,** on the worker: 0.27 ms at p50, 0.87 at p95 and 2.3 at most (200 calls, 13 windows). That is once for each monitor a background pass reads, so at most 4 times a second for each, and never on a still screen or for the hotkey's own reads.
  - **The canvas check,** on 2026-12-17, with D-078 and D-080 in the build, the camera off, and two monitors at 150%, in a run you approved: 100 of 100 buttons clicked on each, all on vision hints. t1 was 12.7 ms at p95 (n = 200).
    - The rule left out 81 hints, all in the first three presses after the page was moved to display 5. Those three clicked their buttons too.
    - 13 presses on display 1 had tiles late, against 52 in the check of 2026-12-09, and 77 on display 5, against 23. Something other than our hints changed 48 of display 5's 84 tiles about every 13 s. What it was isn't known. The rule doesn't touch when a tile counts as changed or is read.
  - **Tests:** 26 new ones. With the windows noted but the rule left out, 6 of the engine's fail, and those for what must stay pass. Seven other ways of breaking it each fail at least one test.
- **Decision:** (a), per box.
  - **Each tile's result is kept with the windows that were listed when it was read,** with their frames. Ids and frames only, in memory: no titles, and nothing of it is logged.
  - **At the hotkey, a box is left out when its tile changed since it was read, and the window on top at its click point now is another one, or the same one with another frame.** "Now" is the list the accessibility snapshot was composed from, so the hotkey lists nothing more. A window that moved or was resized counts as gone, since its boxes are in the wrong place.
  - **A clean tile is never judged:** its result is what is on screen. So the taskbar's preview, whose window covers the whole monitor but is clear around the preview, takes no hints from tiles that didn't change.
  - **On every monitor,** refreshed or not.
  - **Boxes are left out before neighbouring tiles are joined,** so a box that a clean tile saw too stays. A joined box is then judged at its own click point, which can be under a menu that covers neither part's middle.
  - **Which windows a tile was read from:** in the background, those listed for its monitor just before the read. At the hotkey, those of that hotkey, the same list as "now", made while its first tiles are read. A list from before a read fits its pixels better than one from after, since a window is listed before its first frame is on screen.
  - **Windows not known, no judging:** a result whose windows couldn't be listed keeps its boxes, and so does a hotkey with no list, such as on a monitor accessibility has nothing for (D-077).
  - **The same window keeps its older results,** so a caret, a video or a second hotkey in a row loses nothing.
  - **The log:** `vision_dropped`, the boxes left out, and `vision_dropped_hints`, those that would have been hints within a monitor's limit of 200, in `invokes.jsonl`. A box that a neighbouring tile still gives, whole or in part, isn't counted. `hootkey report` shows both for the invokes with hints, and in how many of all invokes hints were left out, those with nothing left to hint too.

  Accepted by the user on 2026-12-17. The review of its PR the same day added the joined box's click point, when the windows are listed, and what the counts leave out.
- **What is lost:**
  - **Right after a switch, the new window has vision's hints only in tiles that have been read since,** at the hotkey nearest the cursor first. A canvas app just brought to the front can have few until the background has read it.
  - **With the `uiAccess` build, correct boxes under the taskbar's preview,** in tiles that changed and weren't read again: the preview's clear window is on top of them.
- **What stays wrong:**
  - **Task View in the default build.** Without `uiAccess`, `EnumWindows` leaves its window out, so `desk::list` gives only the windows underneath. They count as still on top, and the old boxes stay. The taskbar's previews are left out the same way.
    - **The default build:** on 2026-12-16, `desk::list` run without `uiAccess`, with Task View in front, gave 4 windows, none of them Task View's. A listing later that day, without Task View, left out 68 of 439 top-level windows: every one in bands 3 to 15 and 17. The previews are in band 7.
    - **The `uiAccess` build** (D-048) lists them all (9 of 9 hotkeys in K-uiaccess.md, section 3), so there the rule should cover Task View. At your presses none of the hints underneath were logged as covered by another window, which fits Task View having been listed.
    - **An ordinary window switch** is covered in both builds.
    - `FindWindowEx` finds these windows without `uiAccess`. Listing them that way would change accessibility's hints too, so it is a decision of its own.
  - **A change inside one window,** such as another browser tab, still leaves the old boxes in late tiles. So does Task View's own animation, if a tile was read during it.
  - **A window that is listed but not painted yet:** a tile read in that moment keeps the old window's boxes as the new one's, until it is read again. The other way round, a window that opens while a read is under way: its boxes can be kept as the old window's, and be left out if the tile changes before it is read again.
- **The Mac:** nothing changes. It has no vision yet, and its provider doesn't give its windows, so nothing would be judged.
- **Not measured:** the live runs above again with what the review added; a hotkey press right after switching between two apps' windows; the measure run with this change; daily use, which the new counts are for. `hootkey-bench` searches fresh images only, so it can't show this change.

## D-078 · 2026-12-16 · The Windows desktop is never a gap, so vision puts no hints on the wallpaper

- **Context:** you pressed the hotkey on the desktop on 2026-12-16 and got hints that matched no file or folder. The log had 366 hints over two monitors: 79 from accessibility (37 in the desktop, 42 in the taskbars) and 287 from vision. The desktop is a window like any other to `compose`, so all the wallpaper between the icons was a gap (D-041), and vision takes a photo's shapes for labels and icons. With that many hints, 296 of the 366 labels had three letters; 79 hints need no more than two.
- **Options:**
  - Raise vision's threshold. Over four photos, 439 of the wrong hints came from the icon rule, at a confidence of 0.60–0.70, so this would end that rule in every app.
  - Teach the detector what a photo is. Keeping hints out of shaded 3D areas was much the same, and was measured not to work (PLAN.md, M2 step 3).
  - Count the desktop's rectangle as known when it is walked. A desktop never walked would still be a gap.
  - Never count the desktop as a gap, told by its window class when the windows are listed.
- **Measurements:**
  - **`hootkey-bench run`** on four Windows Spotlight photos, each as a `Progman` window without icons, at 150%: `main` at 8e3cbcf, then this change. The window is our light canvas fixture, 1920 × 1200, which accessibility knows nothing of. Hints, summed over the four photos:

    | | 3840 × 2160, before / after | 2560 × 1600, before / after |
    | --- | --- | --- |
    | Bare wallpaper | 795 / 0 | 677 / 0 |
    | Under a window: on the wallpaper | 397 / 0 | 309 / 0 |
    | Under a window: in the window | 403 / 478 | 460 / 478 |

    The wallpaper also took places from the window above it: a monitor gets at most 200 vision hints, and on one photo the window had 73 of its 120.
  - **The hotkey path:** listing the windows now reads each listed window's class. One read took 0.6 µs at p50 and 0.8 at most at p99 (three runs of 200,000, release build, i7-12700H), so 40 windows would take about 0.02 ms.
  - **Unit tests:** 4 new ones, on all three OSes. The desktop gives no gap walked, never walked or after a failed walk, and keeps its icons' elements; windows above it, walked or not, keep their gaps; the classes; and the bench's masks. With the rule taken out, the first two fail.
- **Decision:** the desktop is never a gap.
  - **What the desktop is:** a top-level window of class `Progman`, or `WorkerW`, which some Windows versions move the icons to. `desk::list` sets `WindowNow::desktop` from the class, so it holds whether or not the desktop has been walked.
  - **`compose` treats its visible area as if no window showed there.** Its elements, its known areas and `complete` are as before, so the icons keep their hints.
  - **The background loop follows:** `gaps()` composes from the same list, so vision no longer reads tiles that show only the desktop.
  - **The bench has the same rule,** so its counts match what Hootkey shows.

  Accepted by the user on 2026-12-16.
- **What is lost:**
  - Controls drawn on the desktop that accessibility doesn't report, as some wallpaper apps might have, get no hints.
  - A window's edge over the desktop can be up to one cell (8 logical px) short as a gap, as next to something known (D-041). A target of 16 × 16 logical px or more still has its middle in a gap.
- **The Mac:** nothing changes. It has no vision yet, and its window list leaves Finder's desktop out, so that is no gap already. If Finder's desktop is listed one day, for its icons' hints, it needs `desktop: true`.
- **Not measured:** a hotkey press on the real desktop with this change, and a Windows version that shows the icons in a `WorkerW`.

## D-077 · 2026-12-13 · A provider that has nothing for a monitor says so, and the engine counts all of that monitor as a gap, so vision's hints still show there

- **Context:** #82, from the code review of `main` at 0726eab on 2026-12-12. When accessibility had nothing for a monitor, its provider returned a snapshot that read as complete with no gaps. Vision's merge keeps a box only in a gap, so vision's hints on that monitor went too, and nothing said why. It came in three ways:
  - **A monitor the composition doesn't have:** Windows, the Mac and the mock each built `A11ySnapshot { complete: true, ..default }`. No way to reach it is known today: the provider and the engine are built from the same monitors, and `compose` gives each monitor one snapshot.
  - **The Mac's failed window listing:** `listing()` was `try_listing().unwrap_or_default()`, an empty desktop.
  - **Windows' failed window listing:** `all_windows` dropped `EnumWindows`' error, so a failed enumeration was an empty or short list.

  A press with nothing to hint wrote no line to `invokes.jsonl`, so where vision found nothing either, no line said why.
- **Options:**
  - **(a)** A state on the snapshot in place of `complete`, as `Composed { complete } | Unavailable(why)`. The unavailable state would still carry elements, known areas and gaps.
  - **(b)** `snapshot()` returns a snapshot or why it has none, and the snapshot stays as it is: as a `Result`, or as a named enum of the same shape.
  - **(c)** A field `unavailable: Option<why>` beside `complete`, so "unavailable, complete, with elements" could be built.
  - The reason: a closed enum, or text.
  - A monitor the mock was never given: composed and empty, as before; or unavailable, as the real providers say.
  - A press with nothing to hint: a line in `invokes.jsonl`; or a warning in the app log only.
- **Measurements:**
  - **Unit tests:** 10 new ones run on all three OSes, one replacing an old one, and 3 changed. The engine with the mock: an unavailable monitor keeps vision's boxes anywhere on it, under the usual confidence rule, while a monitor accessibility has keeps them only in its gaps, and the invoke says which monitor and why (1); a press with nothing to hint keeps its stats, with the monitors in the invoke's order (1), and takes no older invoke's late frame for its own (1); the list of unavailable monitors keeps its order and its first 8 (1). The mock: a monitor never given is `UnknownMonitor`, one given nothing is composed and complete, and one set unavailable stays so until it is given elements again (3). The invoke log: the new field round-trips and is left out without it, the engine's list becomes display numbers and names, and the report counts presses with nothing and where accessibility was unavailable (3). **A mutation check:** with the whole-monitor gap taken out, with `complete()` ignoring the unavailable monitors, with a press with nothing to hint keeping no stats, or with no unavailable monitor recorded, one or two of the engine's tests fail each time.
  - **Times, `measure-run.ps1 -PerCase 30`,** 2026-12-13, in two hands-off runs you approved, back to back: a release build of `main` at 0726eab, then one of this change. One monitor was connected (display 1, 2560 × 1600), so each run had 90 invokes, 30 a window, all with hints and none incomplete, with 295 and 297 hints at p50. Gaze was off.

    | | `main`, p50 / p95 / max | This change, p50 / p95 / max |
    | --- | --- | --- |
    | Snapshots | 1.5 / 4.3 / 16.6 ms | 1.6 / 3.0 / 4.2 ms |
    | Listing windows | 0.5 / 1.0 / 2.6 ms | 0.6 / 0.9 / 1.2 ms |
    | Composing | 0.9 / 2.0 / 4.2 ms | 1.0 / 2.3 / 3.2 ms |
    | Merge and labels | 0.2 / 0.3 / 2.6 ms | 0.2 / 0.3 / 0.4 ms |
    | Hotkey to compositor (t1) | 5.0 / 11.7 / 19.0 ms | 5.3 / 12.5 / 15.1 ms |
    | Hotkey to screen (t2) | 12.7 / 23.8 / 39.2 ms | 14.3 / 27.8 / 33.1 ms |

    The steps this change touches, the snapshots and the merge, moved within noise. t2 is 1.6 ms slower at p50 and 4.0 at p95, all of it after t1: from the compositor to the screen took over 14 ms in 20 of this change's invokes, 11 of them in a row in Explorer's case, against 5 of `main`'s. After a show the app does the same work in the same order as before, so this is likely the screen's doing, not the change's, but one run each doesn't prove it.
- **Decision:** (b), as a `Result`.
  - **`AccessibilityProvider::snapshot` returns `Result<Arc<A11ySnapshot>, Unavailable>`.** Nothing is ever unavailable because of `compose`. It is unavailable only when a provider has no composition at all, or one without the monitor. So `A11ySnapshot` and `Composition` stay as they are, and `complete` still means only "the refresh hit its time limit". `Result` is the language's own type for a value or why not.
  - **`Unavailable` is closed:** `NoWindowList` (the system gave no list, so nothing was composed) and `UnknownMonitor`. The invoke log names them `no_window_list` and `unknown_monitor`.
  - **`A11ySnapshot` has no `Default`.** An empty snapshot says the monitor has nothing on it, the answer a failed provider gave. With a `Default`, `unwrap_or_default()` on the `Result` would bring the bug back, as it brought it on the Mac. `A11ySnapshot::empty(taken_at, generation)` builds a composed, complete one with nothing on it.
  - **No list isn't no windows,** on both platforms, as `under` already had it on the Mac (D-064):
    - **The Mac:** `desk::listing()` is gone. The hotkey's composition and `compose_now` use `try_listing()`. `list()`, for the rest, still reads a missing list as empty.
    - **Windows:** `desk::try_list()` returns `EnumWindows`' error. Our callback never stops the enumeration, so an error is the enumeration's own, and the windows listed before it are thrown away: a short list would read as fewer gaps. `compose_now` returns it as `NoWindowList`, and logs a warning that names the error. The worker's relist and `inspect` still read it as an empty list.
    - **Vision's background loop is unchanged.** When the worker's listing fails, `gaps()` keeps the last gaps it composed, and the loop goes on reading those. It reads all of a monitor only when there are none yet. So on a press with no window list, vision is up to date only in the last gaps. Elsewhere on the monitor it has only what it read there before, if anything, and that can be out of date.
    - **The wallpaper** is never a gap (D-078), but only the window list tells where it is. Without one, a box vision has there is kept.
    - Each provider keeps one answer per press, a composition or a failed listing, so all the monitors of one press are answered from one listing, as before.
  - **The engine counts all of an unavailable monitor as a gap,** in its own physical pixels (D-001), with nothing known. Vision's boxes are kept anywhere on it under the usual rules, as on a window never walked (D-047). That monitor's elements went with its snapshot.
  - **`InvokeStats` stays `Copy`:** `composed_complete` (no composed snapshot hit its time limit), and `unavailable`, up to 8 monitors with why, in the invoke's order, as many as the choice keeps (`MonitorOrder::MAX`). `complete()` is worked out from both, so they can't disagree.
  - **The mock answers a monitor it was never given with `UnknownMonitor`,** as the real providers do, and `set_unavailable` sets either reason. No test relied on the old default: the rig gives both its monitors.
  - **The invoke log** (`invokes.jsonl`):
    - **`a11y_unavailable`:** the monitors by display number, and why, as `[{"display":2,"why":"no_window_list"}]`. It is left out when accessibility had every monitor, and older lines read as none.
    - **`complete`** is false too when a monitor was unavailable.
    - **A press with nothing to hint writes a line,** with outcome `nothing` and 0 hints. Its step times run up to vision; labels, the show and the marks didn't run, so they are 0 ms. It drew nothing, so it has no t1 or t2: a frame that comes after it is an older invoke's, drawn late (`InvokeStats::first_frame`). `hootkey report` counts only lines with hints for its times, so those don't move.
    - **`hootkey report`** says how many presses had nothing to hint, and in how many invokes accessibility was unavailable, on how many monitors, by reason.

  Accepted by the user on 2026-12-13.
- **Not measured:** a failed `CGWindowListCopyWindowInfo` or `EnumWindows`. Neither can be caused by hand, and nothing stands in for either in a test, so the providers' changes were checked by lint and review only, and the engine's with the mock. No real trigger of `UnknownMonitor` is known, so #82's manual check, an invoke right after plugging in a monitor, wasn't made. The Mac's hotkey path wasn't timed: its change is `listing()` to `try_listing()`, the same call with its result checked.

## D-076 · 2026-12-13 · The menu bar's walk goes into each status item bar down to depth 3, so Apple's status items get accessibility hints

- **Context:** the menu bar's walk read each bar to depth 1: the front app's menu titles, and the status items of every app with an `AXExtrasMenuBar`. MenuBarAgent's items (Wi-Fi, battery, Bluetooth, the clock, Control Center and the others macOS shows) are each inside a SwiftUI group (`AXGroup`, subrole `AXHostingView`), so the walk read the groups and stopped. A group has no action, so it got no hint, and under rule D (D-047) a small group with nothing inside and no action is a gap. M3's step 10 (D-075) found that only vision hinted these items, 9–10 hints a run on the active display's strip, all on the items, and left a deeper walk undecided. `walk.rs` already went down to depth 3 (`STATUS_DEPTH`) for the `live` example's scan.
- **Options:**
  - Keep depth 1 and leave the items to vision. Vision needs Screen Recording, and the Mac has no capture backend yet (M3's step 11), so Hootkey hints none of Apple's status items today.
  - Walk MenuBarAgent's bar alone deeper, by its executable name.
  - Walk every status item bar to depth 3. A status item (`AXMenuBarItem`) is a leaf, so the walk doesn't go below one. A bar whose items are its children, as every other app's are here, is read as at depth 1, and the closed menus below FluidVoice's and Amphetamine's items aren't read.
- **Measurements:** MacBook Air M1, macOS 27.2.1, the Dell at 3008 × 1692 pt with the built-in display beside it, the Dell active. The `live` example's `scan` walks the menu bar as the worker does, with the status item bars to depth 1 and to depth 3 in turn, and counts the hints per display strip as the worker does (`on_strip`). It ran 4 times, 30 walks at each depth per run. The front app was Claude, whose menus give 8 hints.
  - **What MenuBarAgent's bar holds:** 9–10 groups, one per item, each with one `AXMenuBarItem` at depth 2. Each group spans the bar's height, 30 pt; its item is 22 pt high, 4 pt below the group's top, with the same left and right edges. Nothing was deeper than 2. The other 8 apps with status items each have one `AXMenuBarItem` at depth 1.

    | Status item bars walked to | Elements | Hints | MenuBarAgent's items with a hint | On the item's own frame | Gap under D, active strip | Other strip | Walk p50 / p95 / max, ms |
    | --- | --- | --- | --- | --- | --- | --- | --- |
    | depth 1, before | 35 | 16 | 0 of 9 | | 79.5% | 100% | 32.3–33.5 / 43.8–48.3 / 44.4–59.3 |
    | depth 3, now | 44 | 25 | 9 of 9 | 9 | 72.6% | 100% | 35.4–36.7 / 50.6–52.6 / 52.3–55.7 |

  - Every other app's bar gave the same hint at both depths, 1 each, on its item's frame.
  - **The walk costs 2–4 ms more at the median and 3–7 ms more at p95,** for 9 more elements read and 9 more children asked for, both of MenuBarAgent.
  - **The gap left on the active strip** is the bar's empty middle and the 4 pt above and below each of MenuBarAgent's items, inside its group. The groups now hold their items, so they're no longer leaves under D.
  - **Hootkey's own walk summary** (`hootkey::mac::walks`), with your OK, 2026-12-13: main's `Hootkey.app` and this change's, each run alone for 2.5 minutes while `open -b` switched the front app between Finder and System Settings 30 times, 2 s apart. Your Hootkey was quit for the run and started again after. Each build walked the menu bar 47 times. Per minute, with each front app, as the lines give them:

    | Build | Front app | Walks | Clickable | p50 per minute, ms | Max, ms |
    | --- | --- | --- | --- | --- | --- |
    | main | Finder | 24, 4 | 15 | 45, 111 | 158 |
    | main | System Settings | 14, 3 | 13 | 62, 61 | 114 |
    | this change | Finder | 22, 3 | 24 | 87, 45 | 144 |
    | this change | System Settings | 18, 4 | 22 | 66, 31 | 128 |

    The app gives 9 more clickable elements on the menu bar with either app in front, MenuBarAgent's 9 items. A walk right after an app switch waits on the app that just came forward, so its time spreads from 31 to 158 ms under both builds. That's far wider than the scan's 2–4 ms difference, which these lines can't show.
  - **Unit tests,** with no Mac calls: the depth of each kind of bar, and `on_strip` on three of MenuBarAgent's items with the frames above: no hint and no known area with the groups alone, one hint each, on the item's own frame, with the items inside their groups, and nothing on another display's strip.
- **Decision:**
  - **Every status item bar is walked to `STATUS_DEPTH`, 3** (`walk::Bar::Status`), and the front app's menus to depth 1, as before (`walk::Bar::Menus`). No app is named: a SwiftUI menu bar extra of another app's would be reached the same way.
  - **Apple's status items get accessibility hints,** as menu items, on their own frames. Vision isn't needed for them, though rule D still leaves it the slivers above and below them.
  - The other display's menu bar still has no elements: macOS reports the items on the active display only (D-075). Vision will hint that one.
- **Not measured:** each walk's own time in the app, which logs one line a minute per app; light mode; a bar with Now Playing, screen sharing or the microphone indicator showing, which may add items; a third-party SwiftUI menu bar extra with groups of its own; the time a hint takes to show after an item appears or moves.

## D-075 · 2026-12-13 · Rule D stays on the Mac, Obsidian is woken by default, and Spotify is the Mac's app with a thin tree

- **Context:** M3's step 10 asks whether rule D (D-047) holds for the Mac's roles, settles Obsidian's setting (open question 9: woken, in `Config::wake` by default, answered 2026-12-04 from Spike H's counts alone), and gives the Mac its first corpus. On the Mac, roles map to Hootkey's kinds by the role table (step 5): a group, a split group, a scroll area and the like have no kind, as a UIA pane has none, so D's "small leaf of no kind with no action" is the Mac's group with nothing inside and no action.
- **Options:**
  - Keep D; go back to C; or count only clickable elements as known, so vision looks everywhere else.
  - Obsidian woken by default; or asleep, with vision hinting its window.
- **Measurements:** `hootkey-bench collect` on the Mac, the night of 2026-12-12, MacBook Air M1, macOS 27.2.1, the Dell at 3008 × 1692 pt left of the built-in display at 1680 × 1050, both 2×, dark mode. Six runs, one app's main window over each display, placed by the driver's `place`; then `hootkey-bench run` with each rule, one to three rounds. Gap is a share of each window's visible area; hints are vision's in that window's gaps, classic detector, threshold 0.5.

  | Window | Run | Visible | Elements | Clickable | Gap: A | B | C | D | Hints under D | On a control, by eye |
  | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
  | Finder, in front | 1 | 1.53 MP | 517 | 293 | 8.0% | 1.3% | 8.0% | 9.1% | 0 | |
  | Finder, behind | 1 | 1.08 MP | 286 | 160 | 42.9% | 34.2% | 42.9% | 44.4% | 0 | |
  | Activity Monitor | 2 | 1.53 MP | 379 | 350 | 14.5% | 0.6% | 14.5% | 15.6% | 1 | 0 |
  | System Settings | 3 | 0.70 MP | 152 | 111 | 36.4% | 32.7% | 36.4% | 38.4% | 0 | |
  | Claude | 2 | 4.67 MP | 823 | 331 | 50.7% | 14.8% | 47.4% | 47.4% | 3 | 1 |
  | Chrome, a Wikipedia article | 1c | 3.60 MP | 763 | 212 | 78.4% | 61.8% | 75.7% | 78.8% | 2 | 0 |
  | Chrome, a plain-text page | 1 | 3.60 MP | 105 | 71 | 90.6% | 81.3% | 90.6% | 90.7% | 2 | 0 |
  | Obsidian, woken | 3, 4 | 4.67 MP | 352 | 63 | 56.8% | 49.1% | 56.8% | 56.9% | 1 | 0 |
  | Obsidian, asleep | 3a | 4.67 MP | 10 | 3 | 100% | 100% | 100% | 100% | 165 | 64 |
  | Spotify | 4 | 1.53 MP | 14 | 3 | 99.9% | 99.9% | 99.9% | 99.9% | 173 | 83 |
  | The Dock | all | 0.12 MP | 22–24 | 21–23 | 6.8% | 6.8% | 6.8% | 6.8% | 0 | |
  | The menu bar, the active display's | all | 0.05–0.09 MP | 34–36 | 15–17 | 40–67% | 40–60% | 40–67% | 57–77% | 9–10 | all |
  | The menu bar, the other display's | all | 0.05–0.09 MP | 0 | 0 | 100% | 100% | 100% | 100% | 23–26 | all |

  - **Full trees leave white space.** Chrome's page elements are its text runs, links and buttons; rule D knows them, and its gap is the space between and around them. The plain-text page is one text element of about 520,000 characters on one line. Claude's, System Settings' and Finder's back window's gaps are margins and empty rows.
  - **By eye, of the 7 hints in full trees,** 1 is on a control: Claude's Remote Control, in its sidebar. The others are on two toolbar separators, a window's edge, a scroll bar, Activity Monitor's CPU graph, and between Obsidian's tab close and new-tab buttons.
  - **What D holds back:** with only clickable elements known (`--rule clickable`), vision adds 46 more hints in Finder, Activity Monitor, System Settings and Chrome. 34 are on text, titles and numbers, 12 on controls. 8 of those 12 are disabled back, forward and stop buttons; the others are Finder's share and tag buttons, a path bar item and a file's name, which the tree reports but not as clickable. Claude's window is all known under that rule, since a clickable group covers it.
  - **Hints per rule, over the corpus,** clickable only / A / B / C / D: the menu bars 200 / 146 / 145 / 146 / 200, Chrome 28 / 11 / 5 / 10 / 10, Finder 20 / 0 / 0 / 0 / 0, Activity Monitor 12 / 1 / 0 / 1 / 1, Claude 0 / 5 / 1 / 3 / 3, System Settings 3 / 0 / 0 / 0 / 0; Obsidian and Spotify about the same under every rule. **The 54 menu bar hints D adds over C are Apple's status items:** MenuBarAgent's SwiftUI groups, which the menu bar's walk reaches at depth 1 only as small groups with no action. All 54 are on the items.
  - **Obsidian asleep, by eye:** 64 hints on controls (its ribbon, its sidebar's buttons and 16 files, the tabs, the panels' buttons), 87 on its graph view's dots, 14 on headings and lines of the note. Woken, the sidebar's files are 14 clickable groups among 63, and the graph view is one known element, so vision leaves it alone.
  - **Spotify, by eye:** 83 hints on controls (the playback bar, search, the filter chips, the library's rows, the cards' titles and links), 88 on spots inside album art and photos, which open their card when clicked but several times over, and 2 on lyrics.
  - **The other display's menu bar** has no elements: macOS reports the menu bar's items on the active display only, while the other display shows a copy that opens the same menus. Vision's 23–26 hints there are all on its titles and status items.
  - **Obsidian's tree woke without being switched on** three times: twice after the driver's `place` launched it, raising it and setting its frame during start-up, and once while you used the Mac. Launched with `open` and walked during start-up and after, it stayed asleep, 0 of 3, and Hootkey's own walks didn't wake it. Another accessibility client may: AltTab and FluidVoice run here. The asleep run kept is a fresh launch, checked asleep (10 elements).
  - **The corpus:** 6 runs, 12 display images, 11,193 boxes (5,904 clickable: button 1,610, other 1,412, link 1,222, list item 545, edit 412, tree item 261, tab 215, menu item 98, combo box 84, radio button 31, check box 14), 61 MB, in the main checkout's `corpus/local/`. Each box keeps its role and subrole besides Spike F's fields. Vision finds 1,734 of the corpus's 2,248 targets at 0.5 (77%); links least, 27%. All of a display's tiles take 13.5–14.8 ms on one core on the Dell (112 tiles), 5.2–7.3 on the built-in display (40).
- **Decision:**
  - **Rule D stays Hootkey's rule on the Mac, unchanged.** In full trees vision adds next to nothing and D keeps it off text; its one change from C is what lets vision hint Apple's status items.
  - **Obsidian is woken by default,** as open question 9 answered: woken, accessibility gives about as many hints on controls as vision would asleep, without vision's hints on the graph and the text. Step 12 adds it to `Config::wake`.
  - **Spotify is the Mac's app with a thin tree for step 13,** as Bambu Studio is Windows' (D-027): its tree is nearly empty, waking doesn't help, and vision is all it has. Obsidian stays in step 13 for daily use.

  Accepted by the user on 2026-12-13.
- **Not decided here:** walking MenuBarAgent's bar deeper (`walk.rs` already knows its items are at depth 3), so that Apple's status items get accessibility hints and vision isn't needed there; and giving the other display's menu bar the active one's elements. Vision hints both today.
- **Not measured:** light mode; other states of the apps, such as Finder's other views and menus open; Spotify's other pages; Chrome with a page that has a `<canvas>`; how many of vision's hints a person would use, beyond whether they land on a control; Obsidian with a vault larger than this one.

## D-074 · 2026-12-12 · In `config.toml`, a value of the wrong type or a name Hootkey doesn't know costs only that value, with the dot; only text that isn't TOML gives every default

- **Context:** #81, from a code review of `main` at 0726eab. `File` and its two tables were read by serde with `deny_unknown_fields`, and `parse` took any error as text that isn't TOML. So a value of the wrong TOML type, such as `snapshot_budget_ms = 5.5` or `restore_cursor = "yes"`, or a name Hootkey doesn't know, such as `hotky`, reset every setting, the hotkey and the label keys included. The README promised that value's default alone, with the dot (D-065). A name Hootkey doesn't know also hits an older build run with a config a newer one wrote. D-070 recorded that an older Hootkey starts with every default when it meets `gaze` or `camera`, and made the tray's switch refuse to write a file that wouldn't load as Hootkey's config.
- **Options:**
  - **Reading:** drop `deny_unknown_fields` and keep the derive, which ignores an unknown name with no note and still drops the whole file on a wrong type; a deserializer of its own for each field, to pass a note out; or parse a `toml::Table` and take each known key out of it, as its field's type.
  - **The tray's check on what it writes:** the file, read back, gives `gaze` as written, with no note about `gaze`; it gives no note at all, so one typo anywhere stops the switch; or no check beyond `set_top_level`'s.
- **Decision:**
  - **`config::read` parses a `toml::Table` and takes each key out of it** as its field's type. A missing key takes its default, as before. A value of the wrong type takes its default with a note, such as `snapshot_budget_ms: 5.5 is not a whole number, 0 or more; using the default`. `[actions]` and `[style]` work the same way, with dotted names. A table of the wrong type, such as `actions = 5`, gives each of its keys its default, with one note. Types convert as serde converted them, so an integer is still a number (`border_width = 1`), and a file that loaded before loads the same.
  - **The keys left once every known one is taken are unknown:** a note each, such as `hotky: this Hootkey has no such setting, so it is ignored`, an unknown table once, and nothing else changes. Taking keys out as they are read keeps the list of names in one place. "Setting", not the issue's "unknown key", since in Hootkey's notes a key is a key on the keyboard, as in `hotkey: unknown key "F99"`.
  - **Only text that isn't TOML gives every default,** with the note it had.
  - **`parse` is `read`, then `resolve` as before,** read's notes first. They come in the order the fields are read, and each table's unknown names come after its known ones, by name, so the tooltip's first note is the same at each reload. `File` no longer derives `Deserialize`, so there is one way to read the file.
  - **The tray's switch writes a file only if `read` gives `gaze` back as written, with no note about `gaze`.** A note about another value doesn't stop it, as that value alone takes its default, so a file with a typo elsewhere can be switched. `set_top_level` still checks that every other value is as it was.
  - **D-070's lines on a name Hootkey doesn't know are superseded** from the release with this change. Releases before it still start with every default on `gaze` or `camera`.
  - **D-065's rule covers both:** a value of the wrong type and a name Hootkey doesn't know put the dot on the owl, and never stop the app.

  You chose a decision of its own, and the tray's check, on 2026-12-12. Accepted by the user on 2026-12-13.
- **Measurements:** nothing timed: the file is read at the start and at a reload only.
  - **Unit tests in `config.rs`,** on Windows. A full config with no value at its default: a test takes out each of its lines in turn and checks that the file reads differently. Then each of `snapshot_budget_ms = 5.5`, `vision_budget_ms = -1`, `camera = 920`, `restore_cursor = "yes"` under `[actions]`, `font_size = "big"` under `[style]` and `alphabet = ["KeyQ", 5]`: that value takes its default, every other is as written, and one note names it. `hotky`, `middle_click` under `[actions]`, `colour` under `[style]` and a table `[sound]`: nothing changes, and one note each. `actions = 5` and `style = "big"`, an integer where a number is read, text that isn't TOML, and the tray's check.
  - **The same tests on the old reader:** the five on wrong types, unknown names, tables of the wrong type, the switch's file with `visoin` in it, and the tray's check failed, each because the whole file was refused.
- **Not measured:** the app itself with such a file: that would change the config of the Hootkey running here.

## D-073 · 2026-12-12 · On Windows, the watchdog gives back a grab the main thread stops answering in, and hides the hints with it, from its own thread; nothing ends the process

- **Context:** D-033 gave the Mac a watchdog and left Windows "until M2 ends". Windows' keyboard hook has a thread of its own too, and grabs at the hotkey before the main thread has done anything, so a hung main thread swallowed every key until the process ended. `exits.rs`'s stall watch only logged `stuck` and `unstuck`, after 15 s. Issue #80, from the code review of `main` at 0726eab.
- **Options:**
  - With hints up: end the process, as the Mac does, through `TerminateProcess`; or hide them from the watchdog's thread. Windows allows that, as each monitor's overlay has a render thread of its own that takes its commands through a channel.
  - When to hide them: after 12 checks (3 s), where the Mac ends; or with the release, after 4 (1 s). Once the grab is released, keys go to the app under the hints, so the labels can't be used.
  - The main thread's answer: the one-second timer that raised the beat; or a message posted for each question. Windows makes `WM_TIMER` only when the queue is empty, so at 250 ms the timer would miss checks during an ordinary grab, and the watchdog would release it.
- **Measurements:**
  - **The hang check,** 2026-12-12, a release build with `--features stall` and the user's config, with the user's OK. A script injected Caps Lock, and asked Windows every 50 ms whether an injected left Shift went down: a key the hook swallows never does. One run of each case.
    - Hints up, then `hootkey stall`: Shift got through 1,246 ms after `hootkey stall` was started, counting that process's own start. `exits.jsonl` had `stuck`, then `released` 265 ms later ("the keyboard and the hints, after 4 checks without an answer"), then `unstuck` ("after 7 checks") 20.0 s after that. A screenshot after Shift got through, with the main thread still held, showed no hints. Once the main thread answered, the invoke ended with the outcome `released`.
    - `hootkey stall`, then the hotkey 1 s later: Shift was swallowed at first and got through 1,091 ms after the hotkey. `released` said "the keyboard", and `unstuck` came 20.0 s later. The hints the held-up hotkey put up once the main thread answered were cancelled with the outcome `released`.
    - Caps Lock's state was the same after both.
  - **Unit tests,** run on Windows, and linted for Linux and the Mac. The watchdog's tests run with both ways of taking hints down: a main thread that answers is left alone. With `Hints::Hide`, a hung one with the keyboard grabbed and hints up is logged `stuck` after 3 checks and released, keyboard and hints, after 4; it is never ended, and once the main thread answers, `unstuck` is logged. Hints up without a grab are released alone after 4. With `Hints::End`, the Mac's results are as before. `GrabRelease` ends a `WinKeyboard`'s grab, and the overlay's `Hider` says when hints, a dot or a note are up, and sends each render thread a hide.
- **Decision:**
  - **The grab goes as on the Mac (D-033):** after 4 checks at 250 ms without an answer (1 s), the watchdog releases it, and again at each check if the hotkey grabs again during the stall. The hook's waker wakes the watchdog when a grab starts. Idle, a stall is only logged, after 3 checks at 5 s.
  - **Hints, calibration's dot and its note are hidden in the same check,** from the watchdog's thread: the overlay's `Hider` sends a hide straight to each monitor's render thread. Nothing ends the process, so a Hootkey whose main thread comes back goes on. The line in `exits.jsonl` is `released`, which says what went: the keyboard, the keyboard and the hints, or the hints. Windows writes no `ended`. Hiding, and hiding with the release, chosen by the user on 2026-12-12.
  - **The platform-free watchdog takes the platform's way with hints:** `Hints::End` for the Mac, `Hints::Hide` for Windows. `Watched::end` became `take_down`, which ends the process on the Mac and hides the hints on Windows.
  - **The main thread answers a posted `WM_APP` message** in the window procedure, so it answers in a nested loop such as the tray menu too. The timer no longer raises the beat.
  - **Once the main thread answers again,** at the end of its next pump, after the key presses waiting: unless the hotkey has grabbed again since, a calibration ends, and hints up are cancelled with the invoke outcome `released`. That includes hints a hotkey pressed during the stall put up without a grab.
  - **`exits::Stall` is gone:** the watchdog does its work on both platforms.
  - **`hootkey stall`, with the `stall` feature,** asks the running Hootkey to hold its main thread for 20 s, as SIGUSR1 does on the Mac. It is never in a build for use.

  Accepted by the user on 2026-12-12.
- **Not measured:** a real hang, rather than a main thread held in a sleep; whether 1 s feels right on Windows; how long the hints a held-up hotkey puts up stay before they go. A main thread that never comes back leaves a Hootkey whose tray doesn't answer, and whose hotkey swallows keys until the next check, at most 250 ms; `stuck` in `exits.jsonl` says so.

## D-072 · 2026-12-11 · Caps Lock is the hotkey on every platform: on the Mac, Hootkey maps it to F18 in `UserKeyMapping` while its tap listens, and puts it back however it ends

- **Context:** D-032 made ⌘⇧Space the Mac's hotkey, because an event tap can't stop Caps Lock switching caps lock. Spike I's run 8 ([I-keys.md](spikes/I-keys.md), "Caps Lock remapped") found that Caps Lock mapped to F18 in `UserKeyMapping` passes the rule's two counts: macOS applies the mapping before it delays Caps Lock and switches caps lock, and an ordinary signed app can set it. On 2026-12-11 you chose Caps Lock, remapped, as the Mac's default. Left open: who owns the mapping, which outlives the process; how it is put back when Hootkey dies; what Caps Lock does where Hootkey can't see keys; and what Shift + Caps Lock does.
- **Options:**
  - Keep ⌘⇧Space; or Caps Lock through the remap.
  - The mapping set while Hootkey's tap listens; or set once and left, as hidutil in a launch agent or Karabiner-Elements would, which leaves Caps Lock dead whenever Hootkey isn't running.
  - Putting it back after a crash: the next start only; a guard process watching a pipe from the app; or a launch agent.
  - Where Hootkey can't see keys, under secure input: leave the mapping, so Caps Lock does nothing there; or lift it while secure input is on.
- **Measurements:**
  - **A driven run of `Hootkey.app` through this code,** 2026-12-11, MacBook Air M1 (MacBookAir10,1), macOS 27.2.1, the built-in keyboard, with `hotkey = "CapsLock"` in the config. You pressed the keys. A sampler read caps lock's state from the HID system every 10 ms throughout (n = 1 run of each):
    - **Caps Lock, then Esc,** quick taps, and a 2 s hold, more times than asked: 15 hint sessions, 14 ended by Esc or another press of Caps Lock and 1 by a label's click. Presses weren't counted apart from sessions, but no run of sessions came from the hold's repeats. Caps lock never changed. The tap's lines for those minutes: each hotkey at most 0.3 ms after its event's timestamp.
    - **Shift + Caps Lock, four times:** caps lock went on, off, on, off, 0.9–1.8 s apart, with no other change in the 10 ms samples, so no flicker, and no hints.
    - **Pause from the menu:** the mapping was put back 9 ms after the pause, and Caps Lock switched caps lock on and off itself. Unpaused, F18 was set again 26 ms later, and Caps Lock gave the hints.
    - **Terminal's Secure Keyboard Entry:** the watch lifted the mapping at its next look, and Caps Lock switched caps lock on and off itself in Terminal. When it was switched off, F18 was set again, and Caps Lock gave the hints in Terminal.
    - **The locked screen,** before the run: loginwindow holds secure input there, and the log showed the mapping lifted 5 ms after Hootkey set it at a start. No key was pressed on the lock screen.
    - **Ends:** quit, and the mapping was put back, its file deleted and the guard gone. `kill -9` on the app: the guard put it back within 1.5 s and added a `caps-lock` line to `exits.jsonl`. `kill -9` on the app and the guard: the mapping and its file stayed, and the next start put it back 1 s after it began, once the old guard's second was up, then set its own.
  - **After the PR's review,** the same day, through the rebuilt app, without keys, with F19 → F20 added by hidutil while Hootkey listened: quit, `kill -9` on the app, and `kill -9` on the app and the guard followed by a start each took out Caps Lock's entry alone and kept F19 → F20. A leftover file of bytes that aren't UTF-8 took Caps Lock to F18 out and kept F19 → F20. With the old run's guard lock held by another process, the start waited 3 s, logged it, and refused the remap, leaving that run's F18 alone; the next start, with the lock free, put it back and remapped. After the review's third round, the same checks again from an empty mapping and with F19 → F20, and the guard alone: it wrote its ready byte 6 ms after it started, and with its lock held by another process it ended in 20 ms without putting anything back, noting so in `exits.jsonl`. After the fourth, on the locked screen: a start set the mapping and lifted it at once, its empty mapping reading back as a value; with `caps-remap.lock` held by another process a start refused the remap after 3 s, and a leftover was kept and the remap refused; with the lock free, the next start cleared the leftover and remapped. After the fifth: with F18 set by hidutil after `kill -9` on both, a start put it back when the lock named the leftover's run, and left it, dropping only the old file, when the lock named another. After the sixth, the same with the record in its own file; `mac-keys unmap` while the app had Caps Lock remapped was refused after 3 s, the mapping kept; and `hook` while the app ran refused to remap after 3 s, naming the app's file. After the seventh: a leftover saved like an example's, named in the record, with F18 set, was put back by the next start; a start, and `kill -9` on both followed by a start, went as before. Then pause and resume from the menu, clicked by hand, as computer use can't reach the menu-bar app: the pause put Caps Lock back, its guard still holding its lock; with a remap left as a dead example's while paused, F18 set, its file saying Caps Lock was itself, and its name in the owner record, the resume skipped the run's own file, put the example's back 15 ms after the click, and mapped Caps Lock to F18 again from itself, the record naming the app's file; the hints were ready 67 ms after the click. After the eighth, with secure input switched on for 3 s by a script (`EnableSecureEventInput`): while it was lifted, the built-in keyboard was set to Caps Lock to F18, as a half-done reapply leaves it, and F19 to F18 on the USB receiver. The reapply was refused for F19's sake; before the fix the built-in keyboard stayed on F18, after it Caps Lock was itself there and F19 → F18 was kept. With F19's entry gone, the next look mapped all three keyboards.
  - **Unit tests,** run on all three OSes, none touching IOKit: 13 in `macremap.rs` (Caps Lock's entry replaced alone, undone and redone over a mapping changed meanwhile, what a remap saves and when it refuses, the saved form and a file cut short, not UTF-8, of another tool or with an entry short of a field refused, another key already going to F18, which hotkeys need the remap, F18 seen as Caps Lock by `grab.rs`, and which presses switch caps lock), and the config's default.
- **Decision:**
  - **`Hotkey::DEFAULT` is Caps Lock on every platform,** as D-014 has it on Windows. **Existing config files keep their line:** 0.2.x wrote `hotkey = "Cmd+Shift+Space"` into the Mac's file, and a user switches by changing it to `"CapsLock"`. The config's help on the Mac says what CapsLock does. With any other hotkey, nothing below happens.
  - **`MacKeyboard` owns the mapping.** `start()` sets it after the Accessibility check when the hotkey's key is Caps Lock, alone or with modifiers; `stop()` and `Drop` put it back after the tap has ended. Pausing, reloading the config and every restart of the engine stop the keyboard, so Caps Lock is itself whenever Hootkey isn't listening. **Only Caps Lock's entry is Hootkey's:** every change reads each keyboard's `UserKeyMapping` as it is then and replaces that one entry, so an entry changed meanwhile, by System Settings or hidutil, stays, and a keyboard where Caps Lock isn't F18 is left alone when the remap is undone. A keyboard that can't be read means nothing is written. The remap is refused when another key already goes to F18, since the tap would take that key for Caps Lock. A start that can't set it fails as any failed start does, and the log says `hotkey = "Cmd+Shift+Space"` needs no remap.
  - **Setting it:** `IOHIDEventSystemClientSetProperty` on a simple client, as run 8 did, then the property on each keyboard service if that doesn't hold. When the keyboards' mappings differ, as a keyboard connected later may, each is set on its own. When the client-level call doesn't hold, the keyboards are read again before each is set, so that an entry changed during the wait isn't written over. It counts as set once every keyboard changed reads it back, within 500 ms. A keyboard whose mapping reads as none counts as having none only if its keyboard filter, which keeps the mapping, answers for caps lock's state (`HIDCapsLockState`) right after, and the mapping, read again, still gives none: a failed read gives nothing too, and taken for "no mapping" it would let a put-back skip a keyboard still on F18 and delete the saved file. Otherwise nothing is written and the file stays. A failed read can still pass this, but only as two failed mapping reads either side of one that answered. None can't simply count as unproven: a keyboard connected after the remap reads none (run 8's hidutil), and a put-back that could never finish would refuse the remap for good. A unit test feeds the reads in, a failed one included. That state comes from the filter each time, about 0.2 ms as the mapping does, measured here; `PrimaryUsagePage`, tried first, comes from the client's copy in 0.01 ms and proves nothing. **A write counts only when the value reads back:** measured on both keyboards here, 2026-12-12, a mapping written either way, an empty one too, reads back as an array, so reading nothing, which a failed read also gives, never proves a keyboard put back. No hidutil: a child process could set the mapping after Hootkey had put it back.
  - **In the tap,** F18 (`kVK_F18`) is translated to Caps Lock's scan code, so `grab.rs` runs unchanged, but only while Caps Lock is known to be F18: not while secure input has lifted the mapping, nor after a reapply that failed or was refused, when an F18 may be another key's. A press that began while it was F18 stays Caps Lock to `grab.rs` through its release, so a lift in the middle of a press doesn't leave Caps Lock held there. A real F18 key acts as Caps Lock too while the mapping is set. A remapped Caps Lock that `grab.rs` passes is swallowed rather than reaching apps as F18; its press, if not an autorepeat, asks the `hootkey-caps` thread to switch caps lock (`HIDCapsLockState`), and the press's repeats and release are swallowed with it. So Shift + Caps Lock, or Caps Lock with any modifier the hotkey lacks, switches caps lock. A request within 300 ms of the last switch starts from the state that switch set, since the HID system takes 20–40 ms to show it. Each switch is done under the remap's own lock, and only while the remap is there and hasn't been lifted since the press: each request carries the remap's count of lifts, which the tap reads before whether it's F18, and a lift counts after clearing that. So a request still queued when secure input lifts the mapping is dropped, even once it's F18 again, and one queued when losing Accessibility takes the remap to put back, which lets go of `caps-remap.lock`, is dropped too.
  - **Secure input lifts the mapping.** The keyboard's watch thread looks every 250 ms: while secure input is on, Caps Lock is itself, which is where the tap is blind anyway. It sets F18 again when secure input goes off, from the mapping as it is then, and puts the mapping back for good when Accessibility is lost. A lift or reapply that failed, perhaps on some keyboards only, is tried at each look until it holds. A reapply that fails or is refused first puts Caps Lock back wherever it is F18, as a failed first remap does: the tap doesn't take F18 for Caps Lock then, so a keyboard an earlier try left on F18 would send apps F18. Setting it at a start is followed by a look at once.
  - **Where Caps Lock went is saved first,** to `caps-lock-remap-<pid>.json` beside the config, whole through a temporary file and synced, before anything changes: the one entry, as a `UserKeyMapping` of Caps Lock alone, or none. It's saved afresh at each remap, and again when it changed while secure input had lifted the remap, each time from the very mappings the write is built from, so that what's saved is what's replaced. With a keyboard that already maps Caps Lock to F18, only this run's own file says where it went, and only if every keyboard without F18 agrees with it; without one the remap is refused, since saving F18 as where Caps Lock went would keep it F18. One saved destination stands for every keyboard, so a lift that put back only some keyboards is finished, from it, before another keyboard's new destination can be saved. Putting back changes only keyboards where Caps Lock is still F18, then deletes the file; with no keyboard to read, a mapping that can't be read, or a change that doesn't hold, the file stays. A file that can't be read as one, not UTF-8 included, takes Caps Lock to F18 out instead.
  - **A guard process, `hootkey caps-lock-guard <file>`,** is started with the first remap, and again before a remap if it ended, in its own process group, with a pipe from the app as its input; it ignores SIGINT, SIGTERM and SIGHUP. It holds a lock beside the file, `caps-lock-remap-<pid>.lock`, until it's done, and says on its output that it holds it; the app waits up to 3 s for that before it sets anything. A guard that can't take the lock puts nothing back, since whoever holds it is putting that run's remap back, and the app goes without one. When the pipe closes, however the app ended, it puts back that run's file only and adds a `caps-lock` line to `exits.jsonl` saying what came of it. After a clean stop it finds no file. The examples that remap Caps Lock start one of their own too, and don't remap without it. Their files go beside the app's, named the same way, so the app's next start, or an example's, puts back what their guard couldn't; each example puts back what earlier runs left before it remaps, and doesn't remap while one is left, a running app's included.
  - **The next start puts back what is left,** after taking the instance lock: every run's file or guard lock, its own process ID's included, which can only be an earlier run's then. It waits up to 3 s for each run's guard lock, so that two processes never write the mapping at once. **A leftover that can't be put back blocks the remap, and this run's guard:** the start logs it, while a hotkey without Caps Lock works as before. Every start of the keyboard with Caps Lock (unpausing, a reload) looks again first, whatever the last look found, since an example may have left one since. Until this run's first guard starts, it has neither a file nor a guard, so a leftover with its process ID, still held by that run's guard, is retried like any other rather than taken for this run's own; after, this run's own file is skipped, since its guard holds its lock and the remap reads it itself. A folder it can't read counts as one. Without the instance lock, another Hootkey may be running, so neither the scan nor a remap is done.
  - **One remapper at a time:** whoever has Caps Lock remapped, the app, one of its examples or Spike I's `mac-keys`, holds `caps-remap.lock` in Hootkey's support folder for as long as it does, and putting back a leftover takes it too. A remap or a leftover waits up to 3 s for it, then is refused, the leftover's file kept: the mapping is the whole system's, and two remappers could each take the other's F18 for their own. Under it, a run writes its name, its saved file's path, to the owner record `caps-remap.owner` before it installs F18: through a temporary file, synced, then a rename, so the record is always a whole name, the old one or the new. A leftover whose run isn't the one named there is dropped without writing: a later run installed whatever F18 there is, and putting the earlier run's entry back would undo that run's remap, whose own guard or file puts it back. With no record yet, a leftover is put back as before; a record that can't be read keeps the file. `mac-keys` keeps its own files, which put back its whole saved mapping, but only under the lock and while the record names its run, so its `unmap` can't undo the app's remap. Its watchdog knows its run by process ID and path, looked at every 100 ms; a new `mac-keys` run that got the same ID in between isn't guarded against, as macOS hands out IDs in turn up to 99,999.
  - **D-032's hotkey part is superseded.** Its tap and everything else stand.

  Chosen by the user on 2026-12-11, with the plan for it; the run above is that day's.
- **Not measured:** a keyboard connected while the mapping is set: hidutil shows services that came later without it, so a new keyboard's Caps Lock may switch caps lock until Hootkey restarts. Sleep and wake. Pressing Caps Lock on the lock screen, and fast user switching. From a press to its event's timestamp, with or without the mapping. Another remapper, such as Karabiner-Elements, running at the same time. A real F18 key. Whether the guard's restore runs at logout or shutdown before the session ends.

## D-071 · 2026-12-11 · The camera is read through Media Foundation's asynchronous reader, so an off, a pause or the stall ends a read that never returns; the close stays on the gaze thread

- **Context:** D-068's gaze thread read the camera with Media Foundation's synchronous source reader. A read that never returned showed as Lost after 3 s, but the thread couldn't act on an off or a pause: it couldn't close the camera, back off or try again, and dropping the source let go of the caller, not the camera. M4's done table needs the camera released within 1 s of an off or a pause. CodeRabbit raised it on PR #72, in a thread left open when #72 merged.
- **Options:**
  - Keep the synchronous reader, and shut the media source down from another thread so that a waiting `ReadSample` fails. Microsoft's pages say the synchronous read "blocks until the next sample is available", and nothing about ending it from another thread, or whether that is safe.
  - The asynchronous reader (`MF_SOURCE_READER_ASYNC_CALLBACK`): `ReadSample` returns at once, and the sample comes to a callback on one of Media Foundation's threads. The gaze thread waits for it with a timeout, and a change ends the wait.
  - If the close hangs: the gaze thread waits in it; or the close runs on a thread of its own, and the gaze thread refuses to open the camera until it ends.
- **Measurements:**
  - **One live run** through the new reader, 2026-12-11, on the i7-12700H with the C920, a release build, with the user's OK: an ignored test that opens the camera, reads 25 frames, ends 5 reads with a wake 50 ms after a frame, closes the camera with a sample still asked for, and opens it again. It prints counts and times only (n = 1 run).
    - Opening took 107 ms, and the first frame came 692 ms after the open began. 5.01 fps over 25 frames; one read gave no frame.
    - Each of the 5 woken reads ended 50 to 51 ms after it began, with no frame, the wake being 50 ms in. The sample asked for came to the next read each time, 140 to 141 ms later.
    - Closing with a sample asked for took 417 ms. The camera opened again at once and gave a frame 692 ms after that open began.
  - **Unit tests:** 15 new ones run on all three OSes. 13 drive the thread with the fake camera, whose read waits for a frame that never comes until a wake or its timeout ends it. They cover an off, a pause, new monitors and dropping the source during such a read; the stall during it and the tries after, with the back-off's waits; and a close that hangs. 5 cover a frame asked for before a change: it gives no estimate after new monitors, also when it was asked for between two changes, the second between two reads through a hook only the tests have; a refused one sets no No face; and a failure or a stall on one asked for before an off and on doesn't delay the next open. 1 covers a frame asked for after a read answered with none and a change, which gives an estimate at once. 2 cover a frame that comes by the stall while a change ends the read, or the wake one left does: it counts, and the camera stays open. 2 test the mailbox the read waits on. **A mutation check:** with the wake and the timeout both taken out of the thread, 10 of the thread's 13 new tests fail, all but the 3 whose frame comes without either; with the wake alone, the 7 that need one fail; with the timeout alone, the 2 tests of a stall with no frame fail. With every read able to make a stall, the 2 tests of a frame by the stall fail; with only a change during the read, or only one taken on before it, keeping a read from making a stall, the other's test fails. With every frame taken as asked for now, the 3 tests of a frame from before a change that isn't a failure fail; with each read taking the frame it gets as its own, those and the failed frame's fail; with every read ending what was asked, the 5 tests of a frame from before a change fail; with only a frame ending it, the test of a read answered with none fails. With the first fix's rule, where a frame was from before a change only if the control changed during a read that gave none, the test of two changes fails. With that frame setting No face when refused, its test fails; with a failure or a stall on it charged to the activation now, its test fails. The 106 tests from before pass, unchanged. Merged with the branches of PR #73 and PR #74 as they stand, the code has no conflict, only this file at the top, and the gaze tests pass (154 and 161).
- **Decision:**
  - **The camera is read through the asynchronous source reader.** A read asks for one sample, unless one is asked for already, and waits for it in a mailbox the reader's callback fills. Each sample comes to one read, so an ordinary read still gives one frame a call. The 200 ms schedule, the check before it, the stall and the back-off are as D-068 has them. The frame is lent on the gaze thread, from the sample's locked buffer: the callback hands over the sample, not its pixels, and nothing is copied.
  - **Each change the thread must see ends the wait:** an off, a pause, new monitors, a new calibration, and dropping the source. The control wakes the open camera's mailbox under its lock. A wake that comes while no read waits ends the next read at once, so a change just before a read isn't missed. A read ended this way keeps the sample asked for for the next read: new monitors don't close the camera. **That sample gives no estimate or state:** the thread keeps the generation each frame was asked for in, until it comes, and a frame asked for before the control last changed sets nothing: no estimate, no No face, and the face trackers stay as they are. A frame read across a change gave none before either: it was tagged with the old generation and refused. It still counts as read, as an error if it fails the check, and as the camera's progress for the stall if not. If it fails, or the stall's time runs out on it, after an off and on or a pause and resume the thread took on, that is the old activation's, as a failure was before: Lost isn't shown for the new one, and the camera is closed and opened again with no back-off. The camera says whether a frame it asked for is still to come (`Camera::asked`): a read its waker or its timeout ended leaves the frame asked for, and a read answered with no frame doesn't. A change between the thread's look at the control and the camera's ask can still make a fresh frame look old: one frame at most per change is dropped.
  - **A read waits no longer than the stall leaves:** 3 s since the last usable frame. Then the try is Lost, the camera is closed, and it is tried again after the back-off, 2 s doubling to 60 s, as for reads that give no frame. A read that a change ended, or that the wake of a change taken on just before it ended at once, makes no stall: the mailbox gives a wake before a frame, so a frame may have come meanwhile. The next read, with what time is left or none, takes that frame, or makes the stall.
  - **A pause now closes the camera without waiting for the frame:** within the close, plus the models' time if they are on a frame. D-068's floor of 2 fps stays.
  - **The close stays on the gaze thread.** The mailbox is closed first, so a sample that comes later is let go at once. The reader is released with a sample still asked for and no Flush, as Microsoft's MFCaptureD3D and MFCaptureToFile samples release theirs. Then the source and the activation object are shut down, as before.
  - **If the close hangs, the thread waits in it.** No other camera is opened alongside, and nothing else is done. Off and Paused still show at once, from the switches. On shows Starting, then Lost after the 3 s watchdog, until the close returns. Dropping the source gives up after its 2 s, as before, and the camera stays held until the close returns or Hootkey quits. A close on a thread of its own would add a state to the thread, and change nothing a user sees.
  - **The `Camera` trait stays platform-free:** `read` takes a timeout, and `waker` gives what ends its wait. The mailbox is platform-free too, and the fake camera waits on the same one.
  - **`windows-core` 0.62.2 is a direct dependency,** the version `windows` already uses: `#[implement]` names it in the code it writes. It is MIT or Apache-2.0, which `deny.toml` allows, and adds no crate to the build.

  Accepted by the user on 2026-12-11.
- **Not measured:** the gaze thread with the C920 through this reader: the live run drove the camera directly, so the control's wake, a pause and the stall ran only with the fake. A read that never returns on a real camera: no one has seen one, so the fix ran only with the fake. Whether releasing the reader, or shutting the source or the activation object down, hangs when the camera is stuck. An open that hangs: an off during the open is still seen when the open returns (D-068). A busy camera through this reader: D-063 saw `0xC00D3704` from the synchronous read's first call; it is taken as Busy whether `ReadSample` returns it or the callback gets it, but neither has been seen. The time from an off to the C920's light going off is still step 8's.

## D-070 · 2026-12-11 · The monitor gaze is sure of gets the shortest labels, the tray's "Camera" switches gaze and writes the config, and each invoke's line says what chose its monitor

- **Context:** M4's step 7 wires gaze into the app ([M4.md](plans/M4.md)): the engine reads it at the hotkey, labels go by the monitors' order, vision refreshes the target, the config and the tray switch it, and `invokes.jsonl` and `hootkey report` say what it did. D-068 left feeding `GazeControl` to this step, sleep included. D-069 left when the gaze thread starts, and whether the tray asks for a calibration only while gaze is on. Also open: what the engine holds, how monitors after the first are ranked, where vision's refresh starts, how the tray writes the config, and where the log's new fields go while the Mac's M3 code builds the invoke's record field by field.
- **Options:**
  - The engine's source: the `Gaze` itself; or a reader of it, with the app keeping the `Gaze` for calibration and its control.
  - At the hotkey: `current()` alone; or one read that also gives the newest estimate and the status, for the log.
  - After the first monitor: gaze's whole order; or the first, then the rest by the cursor's distance.
  - Vision's refresh: always the cursor's monitor; or the target, from the cursor when it is there, else from the target's middle.
  - The switch: the config alone; the tray for the session only; or the tray writing the config.
  - Writing the config: `toml_edit`, a new dependency; or replacing one line, checked by parsing the result.
  - The log's gaze fields: in `InvokeRecord`, which means changing the Mac's M3 code; or a record of their own, written beside it on Windows.
  - Asking for a calibration: whether gaze is on or not; or only while it is on.
  - Sleep: the lock and the idle pause only; or `PBT_APMSUSPEND` and the resume messages too.
  - "Both binaries": gaze in the Mac's app now; or the Mac unchanged until M4's Part B.
- **Measurements:** no live run: the camera wasn't opened, and no invoke was made with gaze. **Unit tests:** 29 new ones run on all three OSes, one of them replacing an old one: choosing the monitors' order with a sure gaze, an unsure one, an unknown monitor and no cursor (3); ranking by the order (3); the engine with a mock gaze, refreshing the target from its middle or from the cursor, sending the target's hints first, the primary without a cursor, and what each invoke records (5); a read's reasons for no estimate, and its default (2); the gaze thread's reads of an estimate too old or too unsure, of one kept while the status says no face, and of a dropped `Gaze` (4); the monitors' names (1); the config's `gaze` and `camera`, the switch however `gaze` is written, writing it, a file changed since it was read, and each write staged in a file of its own with old ones removed (8); the log's new fields and the report's new tables (3). 3 more run on Windows: the camera item's words, the ask, and the tooltip.
- **Decision:**
  - **The engine orders the monitors at each hotkey** (`choose`). Gaze's estimate, if it is at most 300 ms old, at least 0.6 sure, and for a monitor the engine has: that monitor first, then the others in gaze's order, and any it doesn't list after them. Else the monitor under the cursor first. Else the primary, or the first monitor. What chose is `gaze`, `cursor` or `primary`.
  - **Labels go by that order:** the first monitor's elements get the shortest labels, then the next monitor's. Monitors in no order come after, together; elements on no monitor last. Within a monitor, nearest the cursor first, as before. **The overlays are sent their hints in the same order,** the target's first. Each overlay draws on its own thread, so which screen shows its hints first wasn't measured.
  - **Vision refreshes the target,** not the cursor's monitor: nearest the cursor if it is on the target, else from the target's middle. t1 and t2 are the target's.
  - **The engine reads gaze through `GazeSource::read`:** one lock-free read of the status, the newest estimate even when too old or too unsure, and whether it may be used. The gaze thread publishes an estimate, then sets the status, so the read takes the status before and after the estimate, and reads again if it changed between, up to 4 times. An estimate is used only while the status says tracking. A default gives `current()` and `status()`, so other sources keep working. The app keeps the `Gaze` and gives the engine a `GazeReader`. `Option<G>` is a source that reads off when None, so the engine has none until the thread starts. A reader of a dropped `Gaze` reads off, and a control left over changes nothing.
  - **The config:** `gaze = "off"`, the default, or `"on"`; and `camera`, a part of its name or its device ID, `"C920"` by default. The default file says what gaze does, that "off" opens the camera only for "Calibrate camera", and that frames stay in memory and are never saved. On the Mac, `"on"` is a value Hootkey can't use: the dot, and gaze stays off. An older Hootkey doesn't know `gaze` or `camera`, so it refuses a file with either and starts with every default, `vision` included, as for any new name. The default file this one writes has both, so going back to an older build means removing those two lines.
  - **The tray's "Camera"**, below "Pause vision", is checked while gaze is on. A click switches it and writes `gaze` into `config.toml`. Only its value changes, found where TOML's parser finds it, a quoted key or a value over several lines included; without one, a line goes in before the first table, or at the end, at the first place the final check takes: a line inside a string or an array that only looks like a table's header isn't one. The result must parse, give the new value, leave every other value as it was, and load as Hootkey's config: a file it can't load, as with a name it doesn't know, it starts with every default, so the switch wouldn't hold. It is written to a staging file of its own beside the config, named for the process and the write, and renamed over the old file: each Windows session can run a Hootkey, and they share `%APPDATA%\Hootkey`. Just before the rename the file is read again: if it changed since it was read, as when an editor saved it, nothing is written, as the rename would undo that change. This narrows the window; it can't close it, as an editor takes no lock Hootkey could share. Staging files a minute old or more, left by a Hootkey stopped between its write and its rename, are removed before each write. A file the switch can't be written to is left alone: the switch holds until Hootkey quits, and the dot says it wasn't saved, until a switch is saved or the config is reloaded. No new dependency.
  - **The gaze thread starts** when gaze is on: at Hootkey's start, after hints, so it has the monitors before it opens the camera; from the tray; or from a reload. Calibrating starts it with gaze off, as in step 6, and uses the same thread with gaze on. It stays until Hootkey quits, or until the config's camera changes: then it is ended off the main thread, as its end waits up to 2 s for the camera, and started again. The new thread doesn't wait for the old one, so for up to those 2 s both can hold a camera; with the same camera, the new one finds it busy, says "trying again", and opens it once the old one lets it go. Waiting would block the app, as a close that hangs can't be ended (D-071). If it can't start, as without the models, the dot says why.
  - **The app tells gaze what pauses it,** at each change and on the one-second tick: the tray's "Pause hints", the session's lock, sleep, and the time since the last input, for D-068's 5 minutes. **Sleep is new:** `PBT_APMSUSPEND` sets it, and `PBT_APMRESUMEAUTOMATIC` or `PBT_APMRESUMESUSPEND` clears it. Windows gives about 2 s after the first. Sleep doesn't change hints or vision. Calibrating still outranks off, the pause and idle, but not the lock or sleep (D-069). **Sleep ends a calibration,** as D-069 left to this step: its dots, its timer and its grab go, and it is begun again from the tray.
  - **The tray says what gaze is doing,** in the item, "Camera: …", and while gaze is on in the tooltip, "Hootkey. Camera: …": off, starting, paused, not calibrated, no face, lost, trying again, unsure, calibrating, can't start, or the monitor it faces, named as calibration's report names it, such as "the left monitor" or "display 6". The tick looks each second; only a change reaches the menu or the tooltip.
  - **The tray asks for a calibration only while gaze is on.** On without `gaze.json`: the dot, "calibrate the camera to use it". On with other monitors, another camera or a file it can't use: D-069's ask, and "Calibrate camera again". Off: nothing, as the camera stays closed. After a calibration is saved the tray takes it as fitting, and checks it again: another camera may have taken the name since. A check that couldn't list the cameras asks nothing and logs why: gaze checks the file against the camera again as it opens it, and the camera item says "not calibrated" if it doesn't fit. The check still runs at each start of hints, so switching gaze on shows its answer at once. A lost camera gets no dot: another app may have it, and gaze tries again.
  - **`invokes.jsonl`:** `monitor` is now the monitor that got the shortest labels. Windows' lines add `chosen_by`; `cursor_monitor`; gaze's newest estimate, whether it chose or not: `gaze_monitor`, `gaze_order`, `gaze_confidence` to 3 places, `gaze_age_ms` to 0.1 ms, and `gaze_yaw` and `gaze_pitch` in degrees to 2 places; and `gaze_unused`, why gaze didn't choose: off, paused, starting, uncalibrated, no face, lost, waiting, stale, unsure, or unknown monitor. Numbers and angles only. They are written from a record of their own beside `InvokeRecord`, so the Mac's lines and its code are unchanged.
  - **`hootkey report`** adds, for lines that say what chose: invokes per chooser and their share; why gaze didn't choose, most first; gaze's age and confidence at the hotkey, p50, p95 and max; and of the actions, the share on the monitor with the shortest labels against the share on the cursor's monitor, for all and per chooser. Older lines and the Mac's are left out of these tables.
  - **"Both binaries":** the Windows app gets gaze. The Mac's keeps `NoGaze` and is unchanged: its gaze is M4's Part B (open question 1). No M3 file changed.

  Accepted by the user on 2026-12-11.
- **Not measured:** anything live. The camera opening at Hootkey's start with gaze on, a hotkey whose labels gaze ordered, the tray's switch writing a real `config.toml`, its words changing as you turn your head, and sleep and resume with the camera. Whether this laptop sends `PBT_APMSUSPEND` when it goes into Modern Standby: the lock and the idle pause close the camera there too. The time the read takes at the hotkey: it is lock-free, and wasn't timed. Step 8 measures gaze's share of invokes and where actions went.
- **Later:** D-074 (2026-12-12) supersedes the lines on a name Hootkey doesn't know. From the release with it, such a name is a note and is ignored, and the tray's switch checks that the file it writes gives `gaze` back as written, with no note about `gaze`, so a file with a typo elsewhere can be switched.

## D-069 · 2026-12-11 · Calibration draws its dots on the hint overlays, reads the camera on the gaze thread, saves only a calibration that fits, and asks again at each start of hints

- **Context:** M4's step 6 is calibration on Windows ([M4.md](plans/M4.md)). The plan fixed the flow: a dot at each monitor's centre, then its left and right edges, 1.5 s to settle and 1.5 s of samples each, a sound at the start and end of each sample, a "face not found" note, the report, and `gaze.json`. D-067 made the report and the file; D-068 left reading the camera without a calibration to this step. Left open: how a dot is drawn, how gaze reads for a calibration, which frames are samples, the sound, where the report shows, what is saved, and when the tray asks for a new calibration.
- **Options:**
  - Drawing: on the hint overlays, through `OverlayRenderer`; or a window of its own.
  - The Mac's overlay, an M3 file: give it dots too; or a default in the trait that refuses them.
  - Reading: a calibrating mode on the gaze thread, sending each frame's pose over a channel; or a second reader of the camera.
  - What wins: calibrating over "off", the tray's pause and idle, but not the lock or sleep; or calibrating over everything.
  - Samples: frames by the time the gaze thread read them, against a schedule fixed at the first frame; against when the app asked for each dot; against when the overlay drew it; or by when the main thread sees them.
  - The sound: `Beep`; a system sound (`MessageBeep`), which a sound scheme can silence; or a WAV in the program.
  - Saving: any finished calibration; or only one the classifier fits.
  - Asking again: at each start of hints, off the main thread; at each display change; or only when gaze opens the camera.
- **Measurements:** no live run: nothing in this record was drawn on a monitor, heard or run with the camera. **Unit tests:** 38 new ones run on all three OSes: the flow with fake frames (the order of the monitors and dots, the timeline, samples by time, a late tick, a dot drawn late or never, a first frame read too late, a gap in the frames, another camera after the first frame, the face-lost caption, the sounds, the ways it fails, a loss read after the last dot, the report's lines and names), the calibrating mode on the gaze thread with a fake camera (no calibration needed, the pause and the lock with the camera opened again after each, then tracking with the new file, a second calibration, a frame read for a calibration just replaced or just paused, a busy camera, a lost camera told before it closes, the back-off), the setup check with a monitor that has no device ID or a file without samples, the saved file, and the dots and notes in the mock overlay. 5 more run on Windows: the report's note, the tray's words and the tones. Four failed before their fix: a new calibration waited out the back-off's 4 s; a replaced calibration got the frame of a read under way, and so did a paused one; and a lost camera was told only once it had closed.
- **Decision:**
  - **The dots are drawn on the hint overlays,** through two new `OverlayRenderer` methods. `show_target` draws a dot, 14 px in radius with a ring and a pupil, and its caption below it, or above if there is no room. Both are in the labels' colours made opaque, with the labels' keyline round them if they have one, so a style with faint labels can't hide the dot. `show_note` draws a caption alone, centred. A note the overlay refuses, or can't send to its render thread, lets the keyboard go, as a key would close a note that isn't there. So does one not drawn in 3 s, as a fourth method, `note_drawn`, says, and one whose 30 s timer Windows refuses, as only a key would then take it down. Each dot and note has a number, and each monitor keeps the last one's, so an earlier draw there, even one finished after the new dot or note was sent, doesn't count: a calibration started again, whose first dot is at the same point, waits for its own. A new caption keeps its dot's number. A caption that can't be laid out fails the draw, so a dot isn't taken as drawn without its words. No window is made, and none takes focus. A backend without them refuses with `Unsupported`, so the Mac's overlay is unchanged. A dot the overlay refuses, or can't send to its render thread, ends the calibration, as its samples would be for a dot that isn't there. A third method, `target_drawn`, says when a dot was first handed to the compositor, from its render thread; a new caption doesn't change it. That is not when it reached the screen, which comes a frame or so later; no run measured the gap.
  - **Calibration needs hints running,** for their overlays and their keyboard hook; "Calibrate camera" is greyed out while they are off. Starting it cancels hints on screen. The keyboard is grabbed as for hints: Esc or the hotkey cancels, other keys go nowhere, and the mouse goes to apps as ever. A pause, the lock or new displays stop hints, and so end calibration. A full-screen app coming to the front ends it, or takes its report down, at once: its dot or note would stay over the app, which D-011's pass for an invoke doesn't cover. For the same reason it doesn't start while one is in front, checked afresh when "Calibrate camera" is picked rather than at the last second's check; only the log says so, as a note would cover the app too. A note isn't put up while one is in front either, checked afresh too: one that came to the front during a slow save hasn't been handled yet, as its foreground event waits for the main thread. Picked from the tray's menu, Hootkey's own window is in front, so a full-screen app behind it doesn't stop the start: you asked for it from the desk, and the app coming back to the front ends it.
  - **The flow is platform-free,** `hootkey_gaze::Flow`, ticked every 50 ms by the app. If Windows refuses that timer, calibration doesn't start, before it asks for the camera or grabs the keyboard: nothing else would move it on or end it but Esc. Monitors go left to right, by their origin. Each gets a dot at its centre, then at 6% and 94% of its width, as Spike N had them: 27 s for three monitors. Each dot's 3 s start when its overlay says it was drawn; the first dot's not before the camera's first frame either, so the camera's start, 0.95 s in D-068's run, doesn't cut its settling. A frame is a sample of the dot that was on screen when the gaze thread read it, if that was in the dot's 1.5 s of samples. So a late tick or a slow overlay delays the next dot, and the frames read meanwhile, with the last dot still up, are no dot's: a schedule fixed at the first frame, or starting when the app asked for the dot, would have given them to a dot not yet on screen. The caption says "Face not found: face the camera" after 0.5 s without a face. 0.3 s after the last sample the flow ends.
  - **The flow fails, and says why, when** the overlay doesn't draw a dot in 3 s (by the time the overlay gives, however late the app hears of it; each tick reads its time before it asks the overlay, so a dot drawn by then is never timed out), the camera gives no frame in 10 s, stops giving frames for 3 s, is lost (busy, unplugged, or the models fail) after its first frame, or is another camera after it. Before the first frame a loss isn't the end: the flow waits, within the 10 s, while the gaze thread tries again, and goes on if the camera opens. Frames go by when they were read: a first frame read after 10 s, or one after a gap of over 3 s, fails the flow, even when the app reads it before its next tick. The 3 s are checked before the end, so a tick that comes late after the camera stopped fails rather than finishes. It doesn't retry by itself: you start a new one from the tray, which tries the camera at once, whatever the back-off. A read that never returns ends at the 3 s stall, as D-071 has it: the flow fails, the gaze thread closes the camera, and a new calibration tries it at once. Only a close that hangs keeps the camera, until the close returns or Hootkey quits; no run measured how long a close can take.
  - **Gaze has a calibrating mode:** `GazeControl::calibrate` gives it a channel, and it opens the camera without a calibration. It sends the camera's ID when it opens, each frame's pose or none, and why the camera was lost, as soon as it is and before the camera closes, so the flow can't end as done meanwhile. Each is sent under the control's lock, so a calibration ended or replaced gets nothing more, not even the frame of a read under way; nor does one the lock or sleep has paused, as a frame is sent only if the control hasn't changed since it was asked for. It publishes no estimate meanwhile. **Calibrating outranks "off", the tray's pause and 5 minutes idle,** as you asked for it from the desk; the lock and sleep still pause it. The lock already ends it, as it stops hints. Sleep does once step 7 tells gaze of it (`PBT_APMSUSPEND`); until then the app doesn't. `end_calibration` closes the camera unless gaze is on.
  - **The sounds are `Beep`,** on a thread of its own as it blocks: 880 Hz for 120 ms when a dot's samples start, 660 Hz for 200 ms when they end. If two boundaries pass within one tick, only the newer sounds.
  - **The report is drawn on the primary monitor** until a key or a click, or for 30 s. It says whether it was saved, then D-067's report in words: the closest two monitors' separation with GazeSwitch's words, each monitor's share of samples put on it per dot, dots with a face in under 4 of 10 frames, and monitors with no face at any dot. Monitors are "the left, middle or right monitor" when two or three sit side by side, else "display N". The log has each dot's counts, the closest pair with its verdict, and the same lines: numbers only.
  - **Only a calibration the classifier fits is saved,** even when the separation is under 2: the report says it may be unreliable, and step 8 measures what that costs. A monitor with no samples can't be fitted, so nothing is saved, and the old file stays. At the end the app ends the calibration first, then reads what the gaze thread sent: as it sends under the control's lock, a loss sent since the last tick is read then, and nothing is saved. A read that fails after the calibration has ended isn't told to it and doesn't stop the save: every dot's samples were in by then, and the camera hadn't gone 3 s without a frame. Nor is it saved if Windows sent a display change while it ran, or if the displays, read again just before, aren't the ones it was made on: Hootkey handles a display change 500 ms late, so the dots could end first, and one undone within the 500 ms is never handled. The save runs on the main thread, so a slow disk delays the report. The hook's own thread keeps the keyboard grabbed meanwhile, so keys go nowhere, and one pressed meanwhile closes the report as soon as it shows. A lock during the save is handled once it returns: the report goes, and the grab with it. Letting the keyboard go for the save was tried and taken back: a key held across it reached the app in front, and the report's grab then swallowed its release, leaving it down there. No run measured how long a save takes. The file is `gaze.json` beside the config, `%APPDATA%\Hootkey\gaze.json`, written to a staging file beside it and renamed over the old one, so a failed write never leaves half a file. Each save stages in a file of its own, named for the process and the save, as the single-instance mutex covers one Windows session: two sessions of one user share the folder. Each then renames only what it checked, and the last rename wins. The samples go nowhere else, as far as Windows lets them be removed: a staging file whose write or rename fails is removed at once, and one left by a Hootkey stopped between the two is removed by the next save once it is a minute old. Both are best effort: a removal that fails, or a folder that can't be listed, leaves the file and its samples, and nothing says so. A save renames its file right after writing it, so another session's save under way is far younger; one held up a minute between its write and its rename would lose its file to the other's sweep and say it couldn't save, though the old file stays whole. Then gaze reloads it.
  - **The tray asks for a new calibration at each start of hints,** which covers Hootkey's start, the end of a pause or the lock, and new displays, when `gaze.json` is there and doesn't fit: other monitors, another camera, or a file that can't be read, is another version, or can't train the classifier, such as one without samples. Only a file that isn't there is missing: a folder in its place is unusable. A thread of its own lists the cameras through Media Foundation, without opening one; with the camera unplugged, only the monitors are compared. A list that fails isn't an unplugged camera: the check says the camera wasn't checked, logs why, and asks nothing. A monitor without a device ID counts as a change, as D-068's tracker refuses it. The owl gets its dot, the tooltip says why, and the item reads "Calibrate camera again". Without a file nothing is asked: gaze is off by default.
  - **Where step 7 meets this:** the app keeps one `Gaze`, started at the first calibration and kept until Hootkey quits, closed and idle in between. Step 7 starts it when gaze is switched on, gives the engine its source and feeds `GazeControl`; calibration then shares that thread. Step 7 also decides whether the tray asks only while gaze is on, and what it says when gaze is on without a calibration.

  Accepted by the user on 2026-12-11.
- **Not measured:** a calibration with you at the desk: how the dots and captions look on the three monitors, whether the sounds are heard and at what volume, how long one takes, and a report from real samples. Whether 10 s is enough for the first frame when the models load for the first time: D-068 timed the camera's open, not the load. How long the check takes to list the cameras.

## D-068 · 2026-12-11 · The gaze thread reads the camera itself, pauses when the app says, opens the camera only with a calibration that fits, and finds the models beside the program or in local app data

- **Context:** M4's step 5 is the Windows source in `hootkey-gaze`: the gaze thread, the camera, the models, publishing, pausing, locking, losing the camera, and the per-minute log line ([M4.md](plans/M4.md)). D-063 picked Media Foundation and D-066 the models; D-067 the core and the calibration file. Left open: how the thread reads and pauses, what it does without a calibration, which IDs the file keeps for the camera and the monitors, where Hootkey finds the models, and how `unsafe` is split now that one crate holds both.
- **Options:**
  - Reading: Spike M's synchronous source reader on the gaze thread; or the reader's asynchronous callback, with the models on another thread.
  - Pausing: gaze watches the session's lock, sleep and input itself; or the app tells it, from what it already watches.
  - Without a calibration that fits: read the camera and give no estimate; or keep the camera closed.
  - A monitor's ID in the file: its display number (`\\.\DISPLAY6`); its device interface path; or its EDID's serial.
  - The models' folder: beside `hootkey.exe`; `%LOCALAPPDATA%\Hootkey\models`; the folders above the program, which would find the repository's `models\` from `target\`; or a path in the config.
  - Missing or broken models: an eighth status; or Lost, with the reason in the log.
- **Measurements:**
  - **One live run** through this code, 2026-12-11, on the i7-12700H with the C920, a release build, with the user's OK: an ignored test that opens the camera, reads 150 frames, runs the face pipeline on each as the thread does, and prints counts and times only (n = 1 run). The pipeline runs YuNet on every 10th frame and whenever the box can't follow, then the 3DMM and PnP on the face it has.
    - Media Foundation listed the laptop's Integrated Camera and the C920; "C920" picked the C920. It gave YUY2 at 640×480, top down, at 5.00 fps.
    - Opening took 128 ms, and the first frame came 953 ms after the open began. Closing took 469 ms. One read gave no frame; the thread skips those.
    - A pose on 149 of 150 frames, with a face in view. YuNet ran on 16: every 10th frame, and once after the frame without a face.
    - 4.71 ms a frame at p50 and 8.20 at p95, wall time on the gaze thread for the whole pipeline. The test counted poses (149) and YuNet's runs (16), not the 3DMM's or PnP's: a pose needs both, so each ran on at least 149 frames. Spike N's pair averaged 4.05 ms a frame at the same cadence.
  - **Unit tests:** 61 new ones run on all three OSes, with a fake camera and fake models: pausing for each of the four reasons, the camera staying closed without a calibration or with a monitor it can't name, a busy, unplugged and hung camera, reads with no frame, models that fail on every frame, the back-off's waits between tries, monitors renumbered, an estimate from before new monitors, the state shown before a slow close, a 30 fps camera's schedule and a 5 fps camera's frames. 2 more read the monitors' device IDs, on Windows. The real ONNX Runtime 1.31.1 and both models, from files matching MODELS.md's SHA-256 sums, loaded and ran once through this code on a grey frame: no face, and 68 finite points on a made-up box (n = 1, an ignored test).
- **Decision:**
  - **One gaze thread reads the camera synchronously,** as Spike M did, and runs the models on each frame before reading the next. A frame is lent from the camera's buffer for that one call, never copied out: YuNet's half-size input and the 3DMM's 128×128 crop are made from it directly, without Spike N's full-frame conversion. For a camera that gives more than 5 fps, the models run on one frame every 200 ms, on a schedule: 30 fps gives 5 a second, not the 6 that a 150 ms gap gave. A frame up to 50 ms early or late keeps the schedule. A camera set to 5 fps or less isn't scheduled: each of its frames goes to the models, whatever its jitter.
  - **YUY2 at 640×480,** NV12 if a camera has no YUY2. 5 fps if offered (an exact 5 before 5000/1001), else the slowest rate above 5, else the fastest of at least 2 fps. A pause waits for the read to return, and a slower mode would put M4's 1 s out of reach: at 2 fps frames come 0.5 s apart, and closing took 469 ms in the one live run. That is a floor, not a bound: a read that stalls holds the camera longer, and the release within 1 s is step 8's toggle check, not measured here. A camera with nothing that fast is Lost.
  - **The estimate is published in a seqlock over atomics:** one writer, readers that never lock. A read that meets a write 64 times in a row gives None, so the hotkey never waits on the gaze thread. `current()` gives it through `usable` with D-067's floor of 0.6, and None at once when gaze is off or paused. Each estimate carries the control's generation: one made before the monitors, the calibration or a switch last changed is refused, as its monitor may be another one now.
  - **The app tells gaze when to pause,** through `GazeControl`: the tray's pause, the session's lock, sleep, and the time since the last input. Gaze pauses after 5 minutes without input (M4's open question 4), and input resumes it. Off ranks above paused. The thread sees a pause after the frame it is reading, or after the next one if the pause comes just as that read starts. While reads don't stall, that is up to about one frame interval, 0.2 s at 5 fps, plus the models' time on the frame; a stalled read holds it until the read returns. Then it closes the camera: 469 ms in the live run. Step 8 measures the whole, from the switch to the camera's release. It looks again after it makes the tracker anew for new monitors, before the next read. A pause or off during the open itself is seen when the open returns, and the camera is closed without a read: making the switch wait for the open would block the app's thread. While off, paused or uncalibrated it waits with no timeout, so it uses no cycles. Models stay loaded while paused, and are let go when off.
  - **Without a calibration that fits, the camera stays closed,** and its light off. The thread reads `gaze.json` and checks it against this camera and today's monitors (`same_setup`) before it opens the camera, and again when the monitors change. Every monitor must have a device ID: one without could be a monitor the calibration never saw. The control is checked again after the models load, so a pause or off during the load doesn't open the camera. `reload_calibration` makes it look again: step 6 calls it after saving.
  - **The camera's ID is Media Foundation's symbolic link.** The config's `camera` matches it exactly, or a part of the camera's name: "C920" by default.
  - **A monitor's ID is its device interface path,** from `EnumDisplayDevicesW` on its `\\.\DISPLAYn`. It stays when Windows numbers the displays anew, and two monitors of one model have different ones. The file's monitors are matched to today's numbers by it and by their rectangles. `calibrated_monitor` makes a monitor's entry, for step 6 too.
  - **The models are found in `models` beside `hootkey.exe`, then in `%LOCALAPPDATA%\Hootkey\models`.** No folder above the program is searched: Hootkey loads and runs the DLL from there, and any user of the machine can make a folder such as `C:\models`. So from `target\` the fetch script's default `models\` isn't found: fetch with `-Dest "$env:LOCALAPPDATA\Hootkey\models"`. `win::start` fails at once, naming both folders, when neither holds every file. ONNX Runtime is loaded by its full path, once per process, when gaze is first switched on. **Its telemetry is switched off:** Microsoft's builds send it by default.
  - **Lost** covers: no camera matches, it can't be opened, another app reads it (the first read fails with 0xC00D3704, D-063), a read fails, reads give no frame that passes the check for 3 s, or the models don't load or fail on every frame for 3 s; failed models are loaded afresh on the next try. A read that doesn't return shows as Lost after 3 s, but the thread can't cancel it: it holds the camera until the read returns or Hootkey quits. (D-071 changed this: an off, a pause or the stall now ends such a read, and the camera is closed.) Lost and Uncalibrated show as soon as the thread knows, before the camera has closed. A state the thread set before gaze was last switched on or resumed shows as Starting, as when a frame is read across an off and on, and the 3 s watchdog counts from that activation until the thread makes progress in it. Only frames that pass the check count as progress. A frame that fails it is refused before the 200 ms schedule: the estimate is cleared and the error counted, even between scheduled frames. Gaze tries again after 2 s, doubling up to 60 s, and starts over once the models have run on a frame, and with each activation: a pause, or an off and on the thread didn't see, leaves no wait behind. Models that fail on every frame wait longer each time. Each failed try is logged as a warning, with its reason and the wait, when either changes: tries that fail for the same reason with the same wait, as at the 60 s cap, add no line. The minute's line still counts each try as an error. Model files missing at the start are `win::start`'s error, not a status. Models that fail once gaze runs are Lost with their reason, so M4's 7 states stay as they are.
  - **The log,** once a minute while the thread is awake: frames the camera gave, frames the models ran on (not those refused before them), faces with a pose, YuNet's runs, errors, ms per frame at p50 and p95, and the state. One more line when it goes to sleep with frames uncounted. Each opening logs the time to the first frame, and each closing its time: step 8 reads both. A retry after Lost logs nothing of its own, neither its opening, its first frame, a model's failure nor its closing, until the models work on a frame, so the warnings stay the only lines while the camera is lost.
  - **`unsafe`:** `lib.rs` no longer forbids it for the crate. `win/camera.rs` and `win/displays.rs` hold the `unsafe` and allow it with their reason, as D-017 does. `lib.rs` and `win/mod.rs` carry no `forbid(unsafe_code)`, as it would bind the files below them; the workspace still denies `unsafe` in them. Every other file forbids it. The thread and its parts are platform-free; only `win` is built for Windows alone.
  - **Left to step 6:** reading the camera while uncalibrated, for the calibration's samples. Gaze has no mode for that yet. **Left to step 7:** feeding `GazeControl` from the app. The app has the lock and the input time already; sleep needs `PBT_APMSUSPEND`, which it doesn't handle yet.

  Accepted by the user on 2026-12-11.
- **Not measured:** the gaze thread with the camera: the live run drove the camera, the models and PnP directly, so pausing, losing the camera and the log line ran only with fakes. The time from a pause to the C920's light going off (step 8's toggle check). The cost in cycles at 5 fps, with Windows' camera service beside it (step 8's cost run). A call taking the camera, unplugging, sleep and resume. Whether a monitor's device path survives another port or a dock. Whether activating the C920, in an open that an off overtook, lights it before the close. A read that never returns: neither Spike M nor the live run saw one, and Media Foundation's synchronous read can't be cancelled from the thread. The right monitor through this code: Spike N's numbers come from the spike's own code.

## D-067 · 2026-12-11 · The gaze core solves the pose on Spike N's generic face, gives no estimate under a confidence of 0.6, and saves the calibration's samples only

- **Context:** M4's step 4 is the platform-free core in `hootkey-gaze`: our PnP, the One Euro filter, the classifier with floors, the confidence, hysteresis, the monitors' order, and the calibration's model, report and file ([M4.md](plans/M4.md)). M4 and D-066 left some of its numbers and the file's schema open. The step's brief also said PnP would use the 3DMM's own mean face, read from `meanFace.npy` at run time, while Spike N's numbers came from a generic face.
- **Options:**
  - The 3D face for PnP: Spike N's generic face, 10 points from rough anthropometric sizes; or the 3DMM's mean face at the same 10 landmarks.
  - The confidence: the gap between the two nearest monitors' distances; or the share the picked monitor would get of the two, as Gaussians with the pooled covariance. And a floor on it, from 0.5 (none) to 0.9.
  - The report's smallest separation: between monitors whose rectangles touch, or between any two.
  - The file: the fitted model, or the samples alone.
- **Measurements:** a replay of Spike N's three passes through the new crate, on the i7-12700H, 2026-12-11. Qualcomm's 10 landmarks as the spike logged them, about 1,350 sample frames per pass. Calibrated as you sit on one pass, tested on all 45 dots of another, over the 6 ordered pairs of passes, as in D-066. The replay was a throwaway program, not committed.
  - **The port is faithful.** The crate's PnP gave Spike N's logged yaw and pitch within 0.005° at p50 and 0.014° at p95. The replay gave Spike N's numbers back: 86.9% of frames on the right monitor (84.7 in the lowest pair), 95.0 at the middle column of dots, 74.7 at the side edges.
  - **The 3DMM's mean face was worse:** 83.9% (77.1 in the lowest pair), 92.2 at the middle column, 71.5 at the edges. Its yaw differed from the generic face's by 4.4–5.2° at p50, and its pitch by 2.3–2.9° on average.
  - **A floor on the confidence,** frame by frame, generic face, n = 8,090 test frames:

    | Floor | Frames with an estimate | Of those, right: all / middle column / side edges |
    | --- | --- | --- |
    | none | 100% | 86.9 / 95.0 / 74.7 |
    | 0.6 | 92.5% | 89.7 / 96.9 / 78.0 |
    | 0.7 | 83.8% | 91.2 / 97.9 / 79.5 |
    | 0.8 | 74.2% | 92.9 / 98.5 / 82.2 |
    | 0.9 | 57.8% | 94.6 / 99.0 / 86.3 |

  - **The whole tracker at 5 fps,** replayed as every other frame of the 10 fps passes (n = 4,048 test frames), with the filter, hysteresis of 0.5 and the floor at 0.6: an estimate on 91.2% of frames, 89.6% of those right; 97.1 at the middle column and 77.7 at the edges. With no floor and no hysteresis: 86.8% right. The hysteresis changed the share right by 0.0–0.3 points at each floor.
- **Decision:**
  - **PnP uses Spike N's generic face** (`FaceShape::GENERIC`), not the 3DMM's mean face. It was 3.0 points better across passes, and 7.6 in the lowest pair. This departs from the step's brief. The core takes the face as an input, so `FaceShape::from_3dmm_mean` stays, tested, for tuning.
  - **The plausibility check is in the core,** beside PnP, with D-066's limits.
  - **The floors are 1° for yaw and 5° for pitch,** GazeSwitch's, as Spike N's analysis used them.
  - **The confidence is the share the picked monitor gets of the two nearest:** 1 / (1 + e^−(d₂² − d₁²)/2), with d₁ the picked monitor's distance and d₂ its nearest rival's. It is 0.5 when they are equally near, and 0.88 at one monitor's mean with the other 2 units away. **Under 0.6, `current()` gives None and the cursor decides.** A monitor the hysteresis holds while another is nearer is under 0.5, so it gives None too. The estimate still carries its confidence for the log.
  - **Hysteresis of 0.5 Mahalanobis units, and the One Euro filter at 1 Hz with beta 0.3 per °/s:** Spike N's delay runs' values, which cost 0–80 ms at p50 after the head turned. Both start afresh after 500 ms without a face.
  - **The order** is the picked monitor, then the rest by distance: up to 8, in a `MonitorOrder` that is `Copy`. `GazeSource` gets `status()`, with M4's seven states.
  - **The report's smallest separation is between any two monitors' means,** not only neighbours' as M4 has it. It needs no rule for which rectangles touch. It can name two monitors that don't sit side by side, if their means are the closest.
  - **The file, version 1,** is JSON with `version`, `made_unix_ms`, `camera`, `monitors` (each `device`, `x`, `y`, `width` and `height`) and `points` (each `monitor`, `at`: `centre`, `left` or `right`, `frames`, and `samples`, each `t_ms`, `yaw`, `pitch`, `roll`, `x`, `y` and `z`). It holds no model: the classifier is fitted again at each load, so new floors apply to old calibrations. A file of another version is refused, and you calibrate again. A change to how poses are computed, such as the face or the camera's assumed field of view, makes a new version.

  Accepted by the user on 2026-12-11.
- **Not measured:** any of this on real invokes, which step 8's check does; flicker at a shared edge, since the replay's frames are from a still head in each dot's window; the 3DMM's mean face with more than these 10 landmarks, since Spike N's logs kept 12 of the 68; which floor is best for the fallback. In the gaze check the cursor sits on a random monitor, right 1 time in 3. In daily use it was right on 85% of actions.

## D-066 · 2026-12-11 · Gaze finds the face with YuNet and fits it with Qualcomm's 3DMM, and reads yaw and pitch at 5 fps

- **Context:** M4's gaze turns camera frames into a monitor ([M4.md](plans/M4.md)): a face detector, landmarks, our PnP, then the nearest calibrated monitor. Step 2, Spike N ([N-headpose.md](spikes/N-headpose.md)), was to pick the models, the features and the frame rate, with the user at the desk. M4 allows Hootkey 3% of a core at 10 fps with a face in view (open question 4), and wants the gazed monitor on 95% of invokes.
- **Options:**
  - YuNet's box and 5 points alone (OpenCV's zoo, MIT), at 640×480 or 320×240
  - MediaPipe's BlazeFace with its Face Landmarker (Apache-2.0), converted to ONNX by us
  - Qualcomm's Face-Det-Lite with facemap_3dmm, a 3D face model with 68 points (BSD-3-Clause, ai-hub-models v0.68.0)
  - A pair, added after two passes: YuNet at 320×240 for the box, then the 3DMM; with YuNet on every frame, or on every 10th, with the box following the last frame's points in between
  - As features: yaw and pitch; those and the head's x and y; or where the nose's line meets the camera's plane
  - 10 or 5 fps
- **Measurements:** Spike N, 2026-12-10 and 12-11, the i7-12700H with the C920 on the middle monitor. Three passes of 45 dots in three postures, about 1,350 sample frames each.
  - **Faces found:** 100% in every monitor and posture for YuNet 320, Qualcomm and the pairs (n = 148–152 frames per cell). MediaPipe lost the face leaning in towards the right monitor: 62–86% found. YuNet's 5 points failed the plausibility check on up to 47% of frames leaning in at 640×480.
  - **Right monitor, calibrated as you sit on one pass and tested on all of another,** mean of the 6 ordered pairs of passes, yaw and pitch, % of frames. All dots / the monitors' middle column / the side edges:
    - Pooled over the three monitors. Qualcomm's landmarks with our PnP: 86.9 / 95.0 / 74.7. The 3DMM's own angles: 87.1 / 96.6 / 72.9.
    - MediaPipe: 83.3 / 92.2 / 69.4.
    - YuNet 320: 80.5 / 86.7 / 71.2.
  - **The pairs** ran only in pass 3. There, with a posture left out of the calibration, they were 2–4 points below Qualcomm's own detector and 2–4 above MediaPipe: 87.2% for the following pair, 89.0 for Qualcomm and 84.5 for MediaPipe.
  - **Steadiness,** the yaw's spread within a dot, median: 0.67–1.12° for Qualcomm, 0.73–1.13° for MediaPipe, 0.82° for the following pair, and 1.52–1.98° for YuNet 320.
  - **Cost,** ms of one core per frame: YuNet 320 1.8, YuNet 640 6.2, BlazeFace 1.2, MediaPipe's landmarker 5.4, Face-Det-Lite 22.9, the 3DMM 3.7 (p50). The following pair averages 4.05 ms with YuNet on 1 frame in 10. Its whole process took 6.17% of a core at 10 fps and 3.08% at 5 fps, with the spike's full-frame conversion and a log line per frame. YuNet 320 alone took 4.62% at 10 fps.
  - **Delay:** 0.8–0.93 s from a dot being sent to its window to a settled estimate at p50, at both rates, most of it the person. 5 fps, replayed as every other frame of the 10 fps pass, added 0–100 ms at p50 after the head turned.
  - **Features:** the nose's line on the camera's plane did 0.4–1.9 points better than yaw and pitch on average, but worse in some pairs of passes. The head's x and y helped within some passes, and dropped to 63–75% when calibrated as you sit.
  - **A hand over the mouth** (n = 1 trial, 90 frames): Qualcomm 100% right, YuNet 320 95.6, MediaPipe 85.6.
  - **A second person** was in view during pass 2's first posture. The detectors saw two faces on 105–877 of its 1,350 sample frames. The pose used the largest face, most likely the user's: 100% found and posed, and that posture left out of the calibration was right as often as leaning in.
- **Decision:**
  - **YuNet at 320×240 finds the face,** every 10th frame, and at once when no plausible face came. **Qualcomm's facemap_3dmm fits it** on every frame, on YuNet's box, which is Face-Det-Lite's within a few percent. Between detections, the box follows the last frame's 68 points. Our PnP takes 10 of them. Not MediaPipe: it lost the face leaning in, its landmarker costs 1.5 times the 3DMM, and it was 3.6 points lower across passes. Not Face-Det-Lite: 23 ms a frame. Not YuNet's points alone: twice as noisy, and the lowest across passes.
  - **Yaw and pitch are the features,** as M4 planned. Not the head's position: it hurt when calibrated as you sit. The calibration still saves it, for tuning later.
  - **5 fps.** The camera is asked for 640×480 YUY2 at 5 fps, which it kept (298 frames in 60 s); D-063's API and size stay. M4's cost bar becomes 3% of a core at 5 fps. The pair took 3.08% in the spike, which also converted every whole frame to RGB and wrote a log line per frame; Hootkey won't. At 10 fps it would need about twice that.
  - **The plausibility check keeps M4's starting limits:** the eyes' spacing across, divided by the box's width, over 0.2; and up and down, divided by the box's height, under 0.7 times that. The landmark models failed it on 0–29 frames of about 2,200 per pass.
  - **The 95% bar is at risk near shared edges.** Head pose alone got 95–97% of frames right at the monitors' middle column, but 73–75% at their side edges. Step 8's check, with buttons anywhere, measures what that means for invokes. Eye signals stay the known next step.
  - **The training data isn't permissive:** WIDER FACE and the 5 points' labels in YuNet's are non-commercial, and Qualcomm's dataset isn't released. M4 keeps M0's answer 5: permissive weights are enough for the free edition, and `MODELS.md` records the terms.

  Accepted by the user on 2026-12-11.
- **Not measured:** the pair across passes, at 5 fps in a dot pass, or with a hand over the mouth; Hootkey's own cost at 5 fps, and FrameServer's; 320×240 for the 3DMM's crop; the camera's real field of view; glasses, another person's face as the user, other light; a second face larger than the user's.

## D-065 · 2026-12-11 · F13 to F24 can be the hotkey (F13 to F20 on the Mac), and a config value Hootkey can't use puts the dot on the owl

- **Context:** a bug report said F24 didn't trigger Hootkey. The hook was never the problem.
  - **The names stopped at F12.** `PhysicalKey` and its W3C names (`hootkey-core/src/keys.rs`) went up to F12. So `hotkey = "F24"` failed in `parse_hotkey` with `unknown key "F24"`, and the hotkey fell back to the default: Caps Lock on Windows, ⌘⇧Space on the Mac. The config file's own help says keys go by their W3C names, and F24 is one.
  - **Nothing showed it.** A value Hootkey can't use was one `WARN config: …; using the default` line in `hootkey.log`, and nothing else. To the user, F24 just did nothing.
  - **Windows' hook would have taken F24.** `handle` in `hootkey-input/src/win.rs` asks `MapVirtualKeyExW` for the scan code of a key injected by virtual key alone, as macro tools send F13 to F24. Only `scancode.rs`' table was missing them.
  - **The Mac has no F21 to F24.** HIToolbox's `Events.h` has key codes up to `kVK_F20`.
- **Options:**
  - **The keys:** name F13 to F24 on every platform and refuse what a platform lacks when the config is read; or name F13 to F20 only, which leaves Windows' F21 to F24 out for the Mac's sake.
  - **A bad value:** keep it to the log line; or put the owl's dot on it (`Look::Attention`, "something needs the user"), as for hints that couldn't start; or refuse to start.
- **Decision:** F13 to F24 are keys, by their W3C names, on every platform. A hotkey or label key the platform lacks is refused when the config is read, as an unknown key is: on the Mac, `F21` to `F24` give `has no key on the Mac`, and the default is used. A value Hootkey couldn't use puts the dot on the owl until a reload of a file without one. Not refusing to start: a typo should never stop the app.
  - **Windows:** `scancode.rs` gives F13 to F23 0x64 to 0x6E, and F24 0x76, what `MapVirtualKeyExW` gives VK_F13 to VK_F24 (a test checks). The tray's tooltip is the first note's first line, prefixed `config.toml: `, and says how many more the log has (`config::summary`). Hints that couldn't start come first.
  - **The Mac:** `mackeys.rs` gives F13 to F20 their `kVK_` codes. The menu bar's `State` has `bad_config`, and its tooltip says "a value in config.toml is wrong; the log says which". Accessibility being off, and hints that couldn't start, come first.
  - The default file's help says F1 to F24 on Windows, and F1 to F20 on the Mac.
  - **After CodeRabbit's review of #68:**
    - **No function key on a label.** F1 to F24 print nothing on any layout, so every label on one would read "?" and the labels couldn't be told apart. The alphabet refuses them, with `prints nothing, so it can't be on a label`. F1 to F12 were taken before, with the same "?".
    - **`log` is checked with the rest.** The config parses the filter as the log does (`Targets`), and a bad one gets a note and `info`, like any value. Before, only the start that fell back noted it, so reloading the same bad filter took the dot away.
    - **The notes reach the log whatever `log` says.** They are logged under `hootkey::config::notes`, which each app's filter lets through at warn (`config::with_notes`), so `log = "off"` doesn't hide what the dot points at.
    - **The tooltip keeps the count.** `config::summary` fits the tray's 111 UTF-16 units after `Hootkey: `, shortening a long first note with "…" so "(and N more in the log)" stays. Units, not characters, since Windows stores the tooltip as UTF-16 and an emoji takes two.
    - **The fallback alphabet leaves out the hotkey's key.** It was the default alphabet, checked against the hotkey, and nothing when that failed: a hotkey on a label key, such as Ctrl+A, with a bad or default alphabet, left no label keys, and every hotkey failed. Now it is the default less that key. This was so before D-065, but refusing function keys made one more way to it.
    - **Left as it is:** if the log file can't be opened at the start, nothing is logged, and the dot points at a log that isn't there. That was so before, for everything Hootkey logs. Windows' tooltip still names the first value.

  Accepted by the user on 2026-12-11.
- **Measurements:**
  - `MapVirtualKeyExW(VK, MAPVK_VK_TO_VSC_EX)` on the Windows PC, 2026-12-11: F13 to F23 are 0x64 to 0x6E, and F24 is 0x76.
  - Before the change, `parse("hotkey = \"F24\"")` gave `hotkey: unknown key "F24"; using the default`: the reported bug, reproduced as a test.
  - **The hook with F24, on the Windows PC, 2026-12-11, with your OK:** `hook 12 F24` (`hootkey-input/examples/hook.rs`, which now takes a key name), with F24 injected by `keybd_event`. By virtual key alone, as macro tools send it: grabbed, 69 µs from the event to the example. With scan code 0x76, as a keyboard sends it: grabbed, 50 µs. F24 again released the grab both times.
  - `cargo test --workspace --all-features` passes, 503 tests after the review's changes, and so do `cargo fmt --check` and clippy with `-D warnings`.
- **Not measured:**
  - The Mac by hand: no keyboard here has F13 to F20. Its unit tests run on CI's macOS runner.
  - The app itself with `hotkey = "F24"`, and the owl's dot: that would change the config of the Hootkey running here.
- **Later:** D-074 (2026-12-12) extends the rule to a value of the wrong type and a name Hootkey doesn't know. Before, either reset every value in the file.

## D-064 · 2026-12-11 · The mouse, or another app or Space in front, ends a hint session, and a label clicks only if its window is still under it

- **Context:** each hint keeps its element's click point from the invoke, and typing its label clicks there (`act` in `hootkey-engine/src/lib.rs`). If the screen changes while the hints are up, the label clicks whatever is at that point now. CodeRabbit found it on PR #64, where a Mission Control thumbnail can go before its label is typed (D-062). But any hint goes stale when the scene changes, and the walked windows' labels already did in Mission Control before D-062.
  - **What ends a session today:** the hotkey again, Esc, Backspace with nothing typed, a pick, nothing to hint, an error, and the grab ending without the engine: the Mac's watchdog, or Accessibility going (`released` in `mac/app.rs`). Pausing, a reload and a display change stop the hints, and so does Windows' lock.
  - **The keyboard is grabbed, the mouse isn't.** While hints are up, every key-down is swallowed, modifiers too (`grab.rs`), so ⌘Tab, Alt+Tab and Win+Tab don't reach the system, if the hook sees them first. The overlays let the mouse through: the Mac's panels ignore it (`setIgnoresMouseEvents(true)` in `hootkey-overlay/src/mac.rs`), and Windows' are `WS_EX_TRANSPARENT`. Clicks, the wheel, trackpad swipes and hot corners all reach the system.
  - **Nothing ends a session when something changes.** Neither `mac/app.rs` nor `win/mod.rs` does on a click, an app switch, a Space change or Mission Control closing.
    - Windows already hears when another app comes to the front (`sys::watch_foreground`), but only to check for a full-screen app, set vision's power and raise the overlays.
    - The Mac's `ClickWatch`, a listen-only tap for the mouse buttons, sees every click but reports only Hootkey's own, for the invoke line.
  - **Mission Control goes** on a click on a thumbnail or the desktop, a trackpad swipe, a hot corner, the Mission Control key, or Ctrl+↑. Esc goes to Hootkey first.
- **Options:** what each catches, costs and breaks.
  - **A. A mouse button ends the session.** The click still goes on to the app.
    - Mac: `ClickWatch` already sees every button event, and tells Hootkey's own apart. It would also report a button-down of the user's while the keyboard is grabbed, and wake the main queue as the keys do. No new tap. Hootkey's own click comes after the engine has released the grab, so it never ends its own session.
    - Windows: a `WH_MOUSE_LL` hook on the keyboard hook's thread. Windows sends every mouse event through such a hook, moves too, and waits for it, so it is there only while the keyboard is grabbed: installed when the hotkey grabs it, removed when the engine releases it.
    - Catches: a click on a thumbnail or the desktop in Mission Control, on another window, the Dock or the taskbar, or on a link in the same window, and the start of a drag.
    - Breaks: a click or a drag with hints up takes them down. No hint workflow uses the mouse. A trackpad brushed into a tap-to-click ends the session too.
  - **B. The wheel ends it too.** Scrolling moves what is under the labels without changing any window, so within one window only this sees it.
    - Mac: scroll events in `ClickWatch` too. It then sees every scroll all day, and returns at once while nothing is grabbed. Windows: `WM_MOUSEWHEEL` and `WM_MOUSEHWHEEL` in A's hook.
    - Breaks: after a trackpad flick, macOS keeps scrolling for about a second (momentum). Hints shown then come down at the next momentum event. They would sit on moving content otherwise.
  - **C. Another app or Space in front ends it.**
    - Mac: NSWorkspace's `didActivateApplication` and `activeSpaceDidChange` notifications, on the main thread, as `displays.rs` watches the screens.
    - Windows: the foreground hook that is already there, when the top-level window in front isn't the one that was at the invoke.
    - Catches: an app that comes to the front by itself, such as a dialog or a clicked notification, a Space or desktop switched by a swipe, and ⌘Tab if it gets past the tap.
    - Misses: Mission Control opening and closing, which as far as is known changes neither; and changes within one app.
    - Breaks: nothing known. The Mac's panels and Windows' overlays never activate, so showing the hints shouldn't set it off; to be checked in the app.
  - **D. The click is checked first.** When the hints show, the app notes the window on top at each hint's click point, and its frame. Before a pick's click it looks again. If another window is there, or the same one at another place or size, nothing is clicked, the session ends, and the invoke line says `stale`.
    - Mac: one window listing after the hints show and one before the click, the call the hotkey path already makes, plus a lookup per hint. The panels are flushed at show, so the listing after it doesn't hold the hints back. Windows: `WindowFromPoint` per hint after the show, and once before the click.
    - Catches: any change that puts another window under a label, whatever made it: Mission Control closing by a swipe, a hot corner or its key, a window that moved or closed, another Space.
    - Misses: changes within one window, such as scrolling or a page loading. The stale labels stay up until one is typed.
    - Breaks: a hint under a window that was there at the invoke and has gone since, such as a tooltip, is refused though its element is still there.
  - **E. D's check every 100 ms while hints are up,** so stale hints come down by themselves, such as after Mission Control closes by a swipe.
    - Mac: a listing on the main thread each time, which handles the keys too: 1.6 ms at p50, 6.8 ms at p99 (Measurements), about 8 times in a pick's 0.8 s at p50. Windows: the lookups each time.
  - **F. The mouse is taken too.** The buttons and the wheel are swallowed while hints are up, and end the session. Nothing the mouse does can change the screen, but the user's click is lost and has to be made again. Swipes and hot corners still get through.
- **Decision:** A, B, C and D, on both platforms. A, B and C take the hints down as soon as you do something else, and D keeps a stale label from clicking whatever is there now, whatever changed the screen. Not E: D already stops the click, and E would only take the labels down sooner, for a listing on the main thread every 100 ms. Not F: it loses your click.
  - **The engine** (`hootkey-engine`):
    - A new `HookEvent::Mouse` while hints are up takes them down and releases the keyboard: `Outcome::Mouse`, and `mouse` on the invoke line. Its time is read before the hook checks the grab, so one stamped before the session's hotkey was seen while the hints before were up. It leaves the new hints up.
    - Once the hints are shown, the engine asks the provider what is on top at each click point: `AccessibilityProvider::under`, new, whose default can't tell. Before a pick's move and click, it asks again at that point. If something else is there, nothing is moved or clicked: `Outcome::Stale`, and `stale` on the invoke line, with the app now at the point. Where the provider can't tell, at the invoke or at the pick, it clicks as before. A provider that can't read a window list or a frame says it can't tell, rather than answer with an empty one.
    - The invoke line's new `mark_ms` is that read, after the show.
    - **What the check can't see:** a window that moved during the invoke, between the snapshot the hints came from and that read. Its labels were drawn in the wrong place already, as before D-064. Reading before the show would hold the hints back by about 1 ms and still miss a move before it, since the snapshot and vision come earlier. Only each element's own window and frame, from its walk, would close the gap. CodeRabbit raised it on #67; it was left as it is.
    - **A mouse report later than a label key (the Mac):** the click watch and the keyboard tap are taps of their own, on threads of their own, so a scroll's report could in principle come after the label key typed next. The label would then act on scrolled content in the same window and frame, as before D-064. The watch would have to fall behind by more than the time between a scroll and the next key. Only one tap for both, the active keyboard tap taking the mouse too, would keep them in order, and every click and scroll would then wait on it. CodeRabbit raised it on #67; it was left as it is.
  - **The Mac:**
    - `ClickWatch` takes the wheel too. While the keyboard is grabbed, a button-down that isn't Hootkey's, or a scroll that moves something, goes into the keyboard's channel and wakes the main queue, as a key does (`MacKeyboard::mouse_report`). The scroll events that two fingers put on the trackpad send move nothing, and don't count.
    - `mac/front.rs` watches NSWorkspace's app and Space notifications. Hints up then go, with `app` or `space` on the invoke line. Only hints from an invoke that started before macOS said so: a hotkey handled in between already saw the new screen.
    - `under`: one window listing (`desk::try_listing`), and per point the topmost window there (`topmost_at`), by its number and frame. The Dock counts only where its items are, as for the click's log line.
  - **Windows:**
    - While the keyboard is grabbed, the hook's thread also holds a `WH_MOUSE_LL` hook, which reports button-downs and both wheels. Hootkey's own clicks carry a marker of their own (enigo's `dwExtraInfo`), and the hook skips them: one injected after the next hotkey would otherwise end that hotkey's hints. The keyboard hook asks for it when the hotkey grabs, `set_grabbed(false)` asks for it to go, and it asks to go if it finds the grab gone. Each ask is done as the grab is when it comes, since a release's can come after the next hotkey's.
    - `foreground_changed` ends the hints when the top-level window in front isn't the one that was at the hotkey, read before the invoke: `app` on the invoke line.
    - `under`: per point, `WindowFromPoint`'s top-level window, as composing does for each element, and its frame from DWM only. `GetWindowRect`, the fallback elsewhere, includes the invisible resize borders, so a read of each kind would differ for a window that didn't change.

  Accepted by the user on 2026-12-11.
- **Measurements:**
  - Before, from the Mac's `invokes.jsonl`: 2,440 invokes from 2026-12-03 to 12-10, many of them driven runs.
    - The window listing on the hotkey path (`list_ms`): 1.62 ms p50, 2.88 ms p90, 6.76 ms p99, 17.05 ms at most.
    - How long hints are up: until a pick, 0.81 s p50 and 1.84 s p90 (n = 1,447); until a cancel, 0.52 s p50 (n = 992).
  - **A driven run on the Mac, 2026-12-11, with your OK** (`drive ends`, `crates/hootkey/examples/drive.rs`). This branch's release build ran from the internal disk, with injected events and a Finder window of the driver's own on the main display. Hints were 435–495 a session, 52 in Mission Control. Ten cases, twice; the second time all ten went as expected:
    - A pick with nothing changed clicked, and a move only moved, onto the target.
    - A click, and a scroll, with hints up: `mouse`.
    - A scroll that moves nothing, then 1.5 s idle: the hints stayed up until the hotkey (`cancel`). No session in either run ended by itself, so showing the hints posts no app change.
    - Another app brought to the front through Accessibility: `app`.
    - ⌘Tab: the grab took it, and the hints stayed up until the hotkey.
    - Our window moved 300 pt, then its label typed: `stale`, and the cursor didn't move.
    - Mission Control opened with hints up: no `app` or `space`; the label then typed: `stale`. In Mission Control the window list has another window at the point.
    - Hints in Mission Control, then Mission Control closed: no `app` or `space`; the label then typed: `stale`. That is the case CodeRabbit found.
    - The first run's two misses were the driver's: it typed one key of a two-key label.
    - `mark_ms`: 1.03 ms p50, 0.57 to 2.97 ms (n = 22).
    - **Again after CodeRabbit's fixes, on the build merged with main** (#65's changes): all ten as expected, and no warning or error in Hootkey's log. `mark_ms`: 1.02 ms p50, 4.66 ms at most (n = 11).
    - **Again after the second review's race fixes** (933649d): all ten as expected, and no warning or error in Hootkey's log. `mark_ms`: 1.10 ms p50 (n = 11). One read took 23.6 ms, with the hints already up 4.5 ms after the hotkey. It looks like the rare slow listing the hotkey path has had too (`list_ms` up to 17.05 ms, above), and it held up the main thread, not the hints.
  - **A driven run on Windows, 2026-12-11, with your OK.** This branch's release build at `933649d`, the default one, built on the Windows PC with its MSVC toolchain, ran in place of the `uiAccess` build. A PowerShell driver, since added as `scripts/ends-run.ps1`, injected the keys with `keybd_event` and the mouse with `SendInput`, against three WinForms windows of its own on the primary display. Hints were 590–598 a session, with vision on. All 14 cases went as expected, and Hootkey's log had no warning or error:
    - A click with no hints up, twice: no invoke line, and the click reached the window.
    - A pick with nothing changed clicked its button, and a move only moved, to within 1 px of the button's centre. A pick after all the other cases clicked too.
    - A label's last key and the hotkey back to back, 15 ms apart: `click`, and the new hints stayed up until Esc (`cancel`). The pick's own click didn't end them.
    - A click with hints up: `mouse`, and the click reached the window. The wheel, and the horizontal wheel: `mouse`.
    - Six mouse moves, then 0.8 s idle: the hints stayed up until Esc (`cancel`).
    - Another window of the same app brought to the front: `app`. No session ended by itself, so showing the hints changes no window in front.
    - The window moved 100 px, then its label typed: `stale`, and the cursor didn't move.
    - Another window put above the label's point without activating it: `stale`, with the first one still in front.
    - The label's window closed, not the one in front: `stale`.
    - `mark_ms`: 3.10 ms p50, 2.55 to 8.38 ms (n = 13). That is about three times the Mac's, for a fifth more hints: about 5 µs a hint for `WindowFromPoint` and its DWM frame.
    - `cargo test --workspace --all-features` passes there too, 492 tests, the new Windows one among them, and so do `cargo fmt --check` and clippy with `-D warnings`.
- **Not measured:**
  - Windows: the `uiAccess` build, displays other than the primary, apps running as administrator, a virtual desktop switch, and real hands: the run's keys and mouse were injected.
  - A Space or desktop switch with hints up: each display here has one Space.
  - Whether Ctrl+←, Ctrl+→ and Ctrl+↑ get past the Mac's tap while the keyboard is grabbed, as ⌘Tab doesn't. The Mission Control key comes as a system-defined event, which the tap doesn't ask for.
  - Whether trackpad swipes reach a session tap as events that A or B could see, on the Mac or on Windows.
  - Real hands on the Mac: the run's keys, clicks and scrolls were injected at the HID tap, where the system's own go through.

## D-063 · 2026-12-10 · Gaze reads the C920 through Media Foundation, with exclusive use, at 640×480 YUY2 and 10 fps; calls need the tray pause

- **Context:** M4's gaze keeps the camera warm while its toggle is on ([M4.md](plans/M4.md)). Step 1, Spike M ([M-webcam.md](spikes/M-webcam.md)), was to pick the API and the size. It was also to find out whether a video call can still use the C920 while Hootkey reads it (M4.md, Risks: "an always-warm Hootkey would block calls").
- **Options:**
  - nokhwa 0.10.11, over its Media Foundation backend
  - Media Foundation's source reader, through our `windows` crate
  - WinRT's `MediaCapture` with a frame reader, with exclusive control
  - `MediaCapture` in shared, read-only mode, which another app can take the camera from
  - 320×240 or 640×480
- **Measurements:** Spike M, 2026-12-09 and 12-10, the i7-12700H with the C920:
  - **Cost** at 10 fps, % of one core, p50 of 3 runs, at 320×240 and 640×480:
    - Media Foundation: 0.39 and 0.69.
    - nokhwa: 0.49 and 0.93. It reads through the same reader, then copies each frame.
    - `MediaCapture` exclusive: 0.55 and 0.74.
    - Shared mode: 1.84 and 1.80. It can't set the format, so it got the camera's YUY2 640×480 at 15.6 fps and converted every frame.
    - Windows' camera service, FrameServer, adds 0.38–0.43, and 0.60–0.62 for shared mode.
  - **Opening and closing:**
    - From the start of an open to the first frame: 577–706 ms cold at p50 for the exclusive readers, mostly the camera starting; 469–497 ms in shared mode.
    - Closing: 343–375 ms for Media Foundation, 540–584 ms for `MediaCapture`.
    - Another app got the camera at its first try after every close (n = 24).
  - **Two apps on the C920,** with the spike's own readers and with Chrome and the Windows Camera app, n = 1–2 per order:
    - **Exclusive use can't be shared.** Whoever opens second opens without an error, but gets no frame (0xC00D3704). In every run the first wasn't disturbed or told. Chrome's `getUserMedia` fails with `NotReadableError`. The Camera app silently switches to the laptop's built-in camera, and keeps it.
    - **Shared mode yields.** A call opening after it takes the camera; Chrome opened in 985 ms, against 663–738 ms for a free camera. Hootkey gets `Failed` with 0xC00D3EA2, and no frames afterwards, even once the call ends.
    - **But a shared open while another app streams stops that app's video.** The open fails with 0x80070020, and the other app's frames stop: Chrome's (n = 1), the Camera app's (n = 1, the camera then released), and the spike's readers (n = 6; Media Foundation's and nokhwa's hung in a read). Neither app showed an error.
    - **A Media Foundation open is a safe busy check.** While another app streams, its first read fails with 0xC00D3704 at once, and that app keeps streaming: Chrome, 210 frames in 14 s; the Camera app, FrameServer's load unchanged.
- **Decision:**
  - **Media Foundation's source reader,** through the `windows` crate: synchronous, with converters off, on the gaze thread. Not nokhwa: the same reader at 0.1–0.25 points more, and its close doesn't shut the source down. Not `MediaCapture`: it costs more and closes slower, with the same exclusive behaviour.
  - **640×480 YUY2 at 10 fps,** asked of the camera, so no frames are dropped. That's 0.3 points more than 320×240, for twice the pixels across a face. Spike N may take it down to 320×240 if its model doesn't need them.
  - **Exclusive use.** Hootkey didn't disturb a call that was already running: Chrome and the Camera app, n = 1 each, which both read exclusively. A call app that reads in shared mode would lose its video when Hootkey opens; none was tried. While a call streams, Hootkey's open succeeds, but its first read fails with 0xC00D3704. Hootkey then treats the camera as busy, closes it, gives no estimate, so the hotkey uses the cursor's monitor, and tries again later. How often is step 5's, with losing the camera. A call that starts while Hootkey reads can't have the C920: you pause Hootkey from the tray first, as the plan's fallback has it.
  - **Not shared mode.** It costs about 1.1 points more in our process, of the 3% that M4 allows. And its failure is silent: when Hootkey opens second, a running call's video stops with no error. A busy check first leaves a gap between the check and the open that it can't close.

  Accepted by the user on 2026-12-10.
- **Not measured:** unplugging the camera; other call apps, such as Teams, Zoom and Slack; a way to see a call coming while Hootkey holds the camera (the microphone's audio sessions are one idea, not tried); whether the C920's light goes off within 1 s; the face model's cost and needs (Spike N).

## D-062 · 2026-12-09 · The Mac leaves ⌘⇧5's screenshot UI out of the window list, and gives each of Mission Control's thumbnails one hint

- **Context:** on 2026-12-09 you tried to screenshot hints in Chrome on the Dell with ⌘⇧5's 5 s timer, and the hints went wrong. The shot was taken with `screencapture -T` instead.
  - **The invoke lines:** 8 invokes from 20:04:42 to 20:05:56 had 1 or 154 hints, against 467–470 on the same page minutes before and after. Each was incomplete, with 1 or 2 windows unwalked. 6 of the 8 had no t1.
  - **No t1 means no hints on the Dell.** The overlay sends its frame only for a display that has hints, and the Dell is the cursor's display that t1 is for. The 154 were the Claude window's, on the built-in display.
  - **Seen with a throwaway probe,** which listed the windows as `desk::list` does every 100 ms: executable names, layers and frames, never titles. You repeated it at 21:43 with the probe running:
    - **With ⌘⇧5's toolbar up:** `screencapture` showed 3 windows at layer 1498, above our panels at 1000: one over both displays and one over each display. `screencaptureui` showed its toolbar, 800×90 pt at layer 1499, and a window over the whole Dell at layer 24. A hotkey 1.7 s after ⌘⇧5 found nothing to hint.
    - **During the timer, after Capture:** the window over both displays went. The two over each display and the toolbar stayed until the shot, 5 s later. A hotkey then got 1 hint, the toolbar's, with 2 windows unwalked.
    - **After Esc, or after the shot:** `screencaptureui`'s window over the Dell stayed for 5 s and 11 s.
  - **The cause:** Hootkey listed the screenshot UI's windows as app windows. Those over whole displays are see-through, and covered every hint under them:
    - `screencapture` isn't an app, and every accessibility call to it fails at once with `CannotComplete`. Its walks "gave up" in under 4 ms, 8 times in the minute of the repro, so its windows never had a walk.
    - `compose` counts a window without a walk as covering its whole frame. That is right for a system alert (M3 plan, step 7).
    - `screencaptureui`'s walks gave up 2–3 times a minute, never for a timeout; its toolbar was walked. Walked or not, its window over the Dell covers the whole display.

    The earlier 154-hint invokes, with one window unwalked and nothing hinted on the Dell, most likely came while `screencaptureui`'s window stayed after a shot.
  - **Mission Control, found alongside.** From 21:38 to 21:39, and in the repro at 21:43, invokes with Mission Control up had 158–165 hints, incomplete, with 8 windows unwalked.
    - **What the probe showed:** in Mission Control the window list gives each app window its thumbnail's frame. Chrome's 3008×1574 pt windows became 949×497 in five places, and Claude's 1680×932 became 1108×616. Mission Control's own windows are WindowManager's, which are already left out: one over each display at layer 19, and a 96 pt strip at the top of each at layer 14.
    - **So each window kept its last walk's elements where they were,** since its size had changed, and clipped them to its thumbnail. The saved hints at 21:39 put Claude's 57 inside its thumbnail's frame. The 8 unwalked windows were among the 10 that normally sit under Chrome's and Claude's windows, where nothing walks them.
    - **Walks in Mission Control fail:** in the minute to 20:39:10Z, Chrome's window walks gave up 12 times, with 12,425 notices, and Finder's, Notes', TextEdit's, FluidVoice's and System Settings' all gave up.
- **Options for the screenshot UI:**
  - **Leave both owners out of the window list (chosen),** as Stage Manager's windows and notification banners are: never walked, and never covering anything. Hints show as if the screenshot UI weren't there, so a timed shot has them, and the toolbar draws over the hints under it. The toolbar's own buttons, 1–9 of them, get no hints.
  - **Leave out `screencapture` only.** The toolbar keeps its hints, but `screencaptureui`'s window would still empty the Dell for 5–11 s after each shot. Keeping the toolbar without that window would need a rule by layer or size on top of the owner's name.
  - **Let windows without a walk cover nothing.** That would also show hints under a system alert, which steals the click.
- **Options for Mission Control:**
  - **One hint per thumbnail (your choice, 2026-12-09).** A click anywhere on a thumbnail picks its window, so one label each is all Mission Control needs.
  - No hints but the Dock's while Mission Control is up.
  - Leave the old elements clipped to each thumbnail. Each hint should still pick its window, but the labels match nothing on screen.
- **Decision:**
  - **The screenshot UI:** the first option, in `crates/hootkey-a11y/src/mac/desk.rs`. `SKIPPED` gets `screencapture` and `screencaptureui`. The rule that decides what a listed window is moves into `what_of`, so tests can check it without the window server.
  - **Mission Control:** one hint per thumbnail, in `crates/hootkey-a11y/src/mac/`.
    - **Mission Control is up** on a display while a window of WindowManager's at layer 19 is listed there (`desk::OVERVIEW_LAYER`). `desk::listing` reports those frames and still leaves the windows out.
    - **A window is a thumbnail** when it is below that layer, its centre is on such a display, and it has no walk or shows smaller than its walk both ways. The size check keeps a full-size window's elements, whatever else shows at layer 19. Nothing records what Stage Manager shows there.
    - **Its stand-in snapshot** (`thumbnails` in `mac/mod.rs`) is one button over the thumbnail's frame, complete, with the frame as known area. `compose` then gives it one hint and the click at the centre of what shows of it, and counts it neither as unwalked nor as making its display incomplete.
    - **Only at the hotkey.** The worker still walks those windows, and the walks fail as before. Gaps from the background loop don't change; vision doesn't run on the Mac yet.
    - **The invoke log line** says `thumbnails=` when there were any.

  Windows doesn't change.

  Accepted by the user on 2026-12-10, after a try with this build.
- **Measurements:** on 2026-12-09, this branch on main (50da09f).
  - **The repro's windows,** above. The probe ran from a shell, and Hootkey was the build from `claude/mac-hint-dump`, with main's window list and compose.
  - **Tests:** 6 new.
    - In `desk.rs`: the screenshot UI's windows, by the layers seen, are left out, while a system alert, an app's window, a menu and the menu bar are kept. Only the first Dock window is the Dock. Only WindowManager's layer-19 window says Mission Control is up.
    - In `mac/mod.rs`, on the repro's Dell: Chrome's window, walked full size, and Notes', never walked, are thumbnails, but not without a backdrop or with it on the other display. A window as large as its walk keeps its elements. Through `compose`, Chrome's old link inside its thumbnail gives way to one button at each thumbnail's centre, and the snapshot is complete with nothing unwalked.
  - `hootkey-a11y`'s 141 tests and `hootkey`'s 67 pass on the Mac. `cargo fmt` and `cargo clippy` for the Mac pass.
  - **In the app, 2026-12-10:** you tried this branch's release build (5f55a90), run from the internal disk, with Chrome in front on the Dell.
    - **⌘⇧5:** 6 invokes, with the toolbar up, during the 5 s timer and just after the shot. Each had 287–303 hints, complete and with nothing unwalked, and a t1, so the Dell had hints each time. Before, these gave 0, 1 and 154. No walk of `screencapture` or `screencaptureui` shows in the day's log.
    - **Mission Control:** 3 invokes had 54 hints, 12 of them thumbnails, complete and with nothing unwalked. The rest are most likely the Dock's 24 and Chrome's 18 in the menu bar.
    - **Picking a thumbnail:** you picked two by their labels, and it worked. Each click went once to WindowManager, at the centre of one of Chrome's thumbnails.
- **Not measured:**
  - A timed shot with hints in it: Esc took them down before the shot.
  - Whether a click goes through `screencapture`'s windows during the timer. With the toolbar up they take the mouse for choosing what to shoot, so a hint clicked then acts on the screenshot UI.
  - ⌘⇧3 and ⌘⇧4, and other apps that run `screencapture`.
  - What Stage Manager shows at layer 19, and Mission Control with Spaces shared across displays.
  - Whether the menu bar shows in Mission Control. Its hints stay as they were, and showed in the try.

## D-061 · 2026-12-09 · The public repository: rules on main, GitHub's security features, and pull requests from collaborators only until the CLA

- **Context:** the repository has been public since about 2026-12-04 (PR #34), and GitHub warned that main wasn't protected.
  - **What was missing:**
    - There were no branch or tag rules.
    - Secret scanning, Dependabot, CodeQL and private vulnerability reporting were all off, and there was no `SECURITY.md`.
    - Workflows from outside contributors waited for approval only on their first pull request.
    - 49 remote branches that were already merged were still there.
  - **The CLA isn't in force** ([issue #3](https://github.com/mathiasi/hootkey/issues/3)): there is no agreement text, no CLA Assistant, and no lawyer's look yet. Issue #3 was meant to be done before going public, and `CLA.md` still said the repository was private. Anyone could open a pull request.
  - **Two habits the rules must allow:**
    - Small doc changes go straight to main.
    - The release PR is opened with Actions' own token, so CI doesn't run on it (D-060).
  - **Checked first, and fine:**
    - None of the repository's 289 commits holds a secret. The search covered every commit's diff, for private keys, for GitHub, Anthropic, AWS, Slack and Google tokens, and for password and secret assignments.
    - The workflows pin each action to a commit SHA and use `pull_request`, not `pull_request_target`. The PR title reaches the shell only through `env`.
    - `MACOS_SIGNING_PEM` isn't passed to pull requests from forks.
- **Options:**
  - **Rules on main:**
    - **Pull requests with CI's checks, linear history, and no force-push or deletion, with repository admins able to bypass them (chosen).** Everyone else goes through a pull request with green CI. You can still push docs and merge the release PR.
    - Only no force-push or deletion: that clears the warning but enforces nothing about pull requests.
    - The same rules with no bypass: doc changes would need pull requests, and the release PR would need a personal access token so CI runs on it, which D-060 turned down.
  - **Outside pull requests before the CLA:**
    - **Collaborators only until issue #3 is done (chosen).** Issues stay open to everyone.
    - Finish the CLA first. That waits on the lawyer's look.
    - Leave them open and merge none, which nothing enforces.
- **Decision:** the chosen options, plus GitHub's security features, which are free for public repositories.
  - **Outside the repo,** done on 2026-12-09 with `gh`, at your request:
    - **Ruleset "main"**, on the default branch:
      - Pull requests, squash only. They need no approvals, since you can't approve your own.
      - The checks `fmt`, `clippy-test` on each of its 3 OSes, `bench`, `deny`, `spdx` and `conventional`, each from GitHub Actions. A branch doesn't have to be up to date with main.
      - Linear history, and no force-push or deletion.
      - Repository admins can bypass all of it.
    - **Ruleset "release tags"**, on `refs/tags/v*`: a tag can't be moved or deleted. Creating one stays open, for release-please. Admins can bypass it.
    - **Pull requests** are for collaborators only. A branch is deleted when its pull request is merged.
    - **Security features:** secret scanning with push protection, Dependabot alerts and security updates, and private vulnerability reporting.
    - **CodeQL's default setup** was turned on, then off again once it failed (see Measurements). Advanced setup replaces it, in the repo.
    - **Actions:**
      - Every action must be pinned to a full commit SHA, which the workflows already are.
      - Workflows from any outside contributor wait for approval, not just those from first-timers.
      - The read-only default token, and Actions being allowed to open pull requests, stay as D-060 set them.
    - **Branches:** the 49 remote branches already merged into main were deleted. The two unmerged D-060 branches and the release PR's branch stay.
  - **In the repo:**
    - A new `SECURITY.md` points to private reporting.
    - `CLA.md`, `CONTRIBUTING.md` and `README.md` say that only collaborators can open pull requests until the CLA is in force.
    - Issue #3 gets a step to switch that back.
    - **`.github/workflows/codeql.yml`:** CodeQL on pushes to main, on pull requests and weekly. It covers Actions, JavaScript and TypeScript, Python and Rust, none of them built. Swift is left out: its only file is a spike (`spikes/label-contrast/frames.swift`).
    - **`.github/dependabot.yml`:** Cargo gets security updates only, since its version updates are off. GitHub Actions gets version updates too, all in one pull request a week. GitHub raises no Dependabot alert for an action pinned to a commit SHA, only for one referenced by version, so without these no pin would ever move. Dependabot keeps each pin a SHA and waits 3 days after a release before proposing it. CodeRabbit pointed out the gap on PR #58. The titles are under Measurements, with #57.

  Accepted by the user on 2026-12-09.
- **Measurements:** most of these are settings, each read back from GitHub's API after it was set.
  - **Bot pull requests:** Dependabot opened #57 after pull requests were limited to collaborators, so the policy doesn't stop Dependabot.
    - Its title, `Bump cookie from 0.18.2 to 0.18.3 in /spikes/overlay-tauri`, failed the PR title check. `.github/dependabot.yml` now gives Dependabot's titles a type: `fix(deps)` for the workspace, which ships, `chore(deps)` for the spikes, and `ci(deps)` for the actions. Cargo's version updates stay off.
  - **CodeQL's default setup**, in its first run:
    - Actions, JavaScript and TypeScript, and Python passed.
    - Swift failed: its autobuild found nothing to build.
    - The setup API rejects `rust` in a list of languages, even though it detects Rust. So Swift couldn't be left out there without losing Rust.
  - **Default setup's Swift configuration** stayed on CodeQL's tool status page with its 3 errors, as the only configuration left under default setup. The other 4 languages' categories moved to the workflow, whose newer analyses took them over. On 2026-12-10 its one analysis, with no results, was deleted with `gh`, at your request, and the page now lists only the workflow.
  - **CodeQL's advanced setup**, on PR #58: all 4 languages passed, under the SHA pinning rule. Rust took 11 minutes, the others under a minute.
  - **CodeQL's first run on main**, on #58's merge commit `8c5cdfc`: each of the 4 languages uploaded its results, with CodeQL 2.27.6. If `codeql.yml` is ever removed, nothing turns default setup back on.
    - Actions, Python and Rust found nothing.
    - JavaScript found 2 alerts, both on one line of a spike, `spikes/mac-capture/pages/scenes.html:73`: it sets a `<video>`'s source from the page's query string (`js/xss` and `js/client-side-unvalidated-url-redirection`). Both were dismissed as false positives, at your request: browsers run no script from a media source, and setting one doesn't navigate. The page is opened only by the spike's own measuring tool.
  - **Dependabot's first Actions pull request,** #60, was titled `ci(deps): bump the actions group with 2 updates`, which passed the PR title check. Each pin stayed a commit SHA.
    - Its 2 updates changed no version. The pins for `Swatinem/rust-cache` v2.9.3 and `EmbarkStudios/cargo-deny-action` v2.1.1 were the SHAs of annotated tag objects, not of commits. Dependabot moved each to the commit its tag points to, so the code and the `# v…` comments stayed the same.
  - **Dependabot's first alert,** #1, raised when alerts were turned on: `glib` 0.18.5 in `spikes/overlay-tauri/Cargo.lock`, below 0.20.0, which fixes an unsound `VariantStrIter` ([GHSA-wrw7-89jp-8q8g](https://github.com/advisories/GHSA-wrw7-89jp-8q8g), moderate). It was dismissed as not used on 2026-12-10, at your request:
    - glib comes in only through Tauri 2.12.5's GTK stack (gtk 0.18), on Linux. For Windows, `cargo tree` finds no glib.
    - The spike is a Windows binary that nothing builds on Linux or in CI (D-003), and Spike A is decided.
    - None of the spike, Tauri, wry, tao, muda, webkit2gtk or the gtk-rs 0.18 crates calls `VariantStrIter`.
    - The workspace, which ships, has no glib.
    - Dependabot couldn't fix it: the spike pins Tauri to `=2.12.5`, measured in Spike A. Tauri 2.13.0 moves to gtk 0.19 and glib 0.22, so `app/` in M1 should start there.
- **Not measured:**
  - **Whether the policy stops release-please.** It opens its PR with Actions' own token. #55 already exists, so the first test is the release PR after 0.1.0. If release-please can't open it, switch the policy back to everyone until issue #3 is done.
  - **Whether Dependabot titles a Cargo security update** as configured, and whether `/spikes/*` matches a spike's security update. #57 was opened before `dependabot.yml` existed, and was retitled by hand.
  - **Whether an Actions update to a new version** updates the pin's `# v…` comment too, as GitHub's docs say.

## D-060 · 2026-12-09 · Releases: release-please, and GitHub Releases with Windows and macOS zips

- **Context:** Hootkey has never had a release. The README says to build from source, every crate is at 0.0.0, and there are no tags. The aim is that merging to main keeps a release PR open, with the next version and its changelog, and that merging that PR publishes a GitHub Release with builds for Windows and macOS.
  - release-please reads Conventional Commits (`feat:`, `fix:`). None of main's 213 commits is one, and PRs are merged with merge commits, so as things are it would never open a release PR.
  - Every crate takes its version from `[workspace.package]` (`version.workspace = true`), and CI builds with `--locked`. So a version bump has to change `Cargo.toml` and the workspace's 11 entries in `Cargo.lock` together.
  - Without notarisation, macOS warns on first open whatever the signature. Notarisation needs Apple's Developer Program, which costs money. D-029 left it until distribution.
  - macOS ties a permission such as Accessibility, the one the app needs, to the app's designated requirement. An ad hoc signature's requirement changes with every build, so each update would need Accessibility granted again (D-029).
- **Options:**
  - **Commits:**
    - **Squash-merge each PR, with a Conventional Commit title (chosen).** One changelog line per PR. The branch's own commits no longer reach main.
    - A Conventional Commit prefix on each commit, with merge commits as now. History is kept, but a PR with several `feat` or `fix` commits gives several changelog lines.
  - **The version bump:**
    - **release-please's `simple` type, with two TOML edits (chosen):** `$.workspace.package.version` in `Cargo.toml`, and in `Cargo.lock` every package without a `source`, which is exactly the workspace's 11.
    - Its `rust` type with the `cargo-workspace` plugin. It bumps each crate's own `package.version`, which no crate here has.
  - **Signing on macOS:**
    - **A self-signed release certificate, kept in a repo secret and applied with `rcodesign`, as the dev builds do (chosen).** Permissions survive updates. Without the secret, as on a fork's PR, the build falls back to ad hoc with a warning.
    - Ad hoc only: no secret, but every update asks for permissions again.
    - Apple's Developer ID with notarisation: no warning on first open, but it needs the paid programme. Later.
  - **Signing on Windows:**
    - **Unsigned (chosen).** SmartScreen warns on first run. D-048's self-signed certificate is trusted only on your own machine, so it would change nothing for anyone else.
    - A code-signing service. Later.
  - **release-please's token:**
    - **GitHub Actions' own token (chosen),** once the repo lets Actions open pull requests. Pull requests it opens don't trigger workflows, so CI doesn't run on the release PR. That PR only changes versions and the changelog, and CI runs on main after the merge.
    - A personal access token in a secret, so CI also runs on the release PR. It expires and needs renewing.
- **Decision:** the chosen options.
  - **`release-please-config.json` and `.release-please-manifest.json`:**
    - Tags are `v0.1.0` and so on.
    - Before 1.0, a breaking change bumps the minor version.
    - History before main's 81f8a35 is skipped.
    - The first release is 0.1.0 (`initial-version`).
  - **`.github/workflows/release.yml`:**
    - On each push to main, release-please opens or updates the release PR. Merging that PR tags and publishes the release.
    - The same run then builds `hootkey` with `--release --locked` on windows-2025 and macos-26, and checks that the tag matches the workspace's version.
    - `hootkey-<version>-windows-x64.zip` holds `hootkey.exe`. `hootkey-<version>-macos-arm64.zip` holds `Hootkey.app` (`dev.hootkey.hootkey`), signed with the `MACOS_SIGNING_PEM` secret's certificate. Each zip also has `LICENSE` and `THIRD_PARTY_NOTICES.md`, so Nunito's licence goes with the font (D-057).
    - `SHA256SUMS.txt` and a build-provenance attestation are attached to the release with the zips.
    - On a PR that changes the release files, the builds and zips run as a dry run, with nothing published. A manual run builds and uploads an existing release's assets again.
  - **`.github/workflows/pr-title.yml`:** fails a PR whose title isn't a Conventional Commit.
  - **`scripts/mac-bundle.sh`:** makes the app, with its Info.plist and icon, for both `mac-build.sh` and the release. The version in Info.plist is now the workspace's, where it was always 0.0.0.
  - **Outside the repo,** done on 2026-12-09 with `gh`, at your request:
    - Actions may open pull requests. On GitHub, that same setting lets them approve pull requests too. The workflow token stays read-only by default.
    - Only squash merges are allowed, with the PR's title and description as the commit. Merge commits and rebase merging are off.
    - **The release certificate:**
      - Made on the Windows host with rcodesign 0.29.0, as the dev certificate is.
      - Valid until 2036-12-06. SHA-256 `D1:AA:8C:8E:E6:AC:B4:12:39:28:FB:83:E8:A9:25:3B:C9:BC:2F:CA:DD:0B:06:B0:CD:BD:64:E6:13:A5:82:17`.
      - Stored as the `MACOS_SIGNING_PEM` secret. Its key file is yours to keep: a new certificate means every user grants Accessibility again.

  Accepted by the user on 2026-12-09, before the workflows' first run on GitHub.
- **Measurements:** on 2026-12-09, on main (81f8a35).
  - **The version bump:** release-please 17.6.1's `simple` strategy, built offline with this config, was given this PR's `feat:` commit on 0.0.0.
    - It proposed `chore(main): release 0.1.0`, with a new `CHANGELOG.md` holding that one feature.
    - **That check was wrong about the version.** It gave the strategy a 0.0.0 release. On GitHub, release-please looks for that release's tag, `v0.0.0`, and there is none. With no earlier release, it starts at 1.0.0 whatever the commits, so its first release PR, #55, was for 1.0.0. `initial-version: 0.1.0` fixes it (#56). The same offline check with no earlier release gives 1.0.0 without the option and 0.1.0 with it.
    - It changed `Cargo.toml`'s workspace version and the 11 workspace entries in `Cargo.lock`, and no other line. `cargo metadata --locked` accepts the result.
    - It skips `version.txt`, which doesn't exist.
  - **The workflows:** actionlint 1.7.12, with shellcheck, passes all three.
  - **`mac-bundle.sh`,** run with a stand-in binary on the Windows host: the Info.plist and icon are as `mac-build.sh` made them before, with the workspace's version, or the version given.
  - **The PR-title check:** it passes `feat: …`, `fix(a11y)!: …` and release-please's `chore(main): release 0.1.0`, and fails `D-059 accepted`, `Revert "feat: …"` and `feat:` with no space after it.
  - **The dry run on #54,** on GitHub's runners, at 0.0.0:
    - **Windows:** 2 min 15 s. The zip is 1.28 MB, with `hootkey.exe` (2,869,248 bytes), `LICENSE` and `THIRD_PARTY_NOTICES.md`. Unzipped on the Windows host, `hootkey.exe report` on a missing file starts, says the file wasn't found and exits with 1.
    - **macOS:** 7 min 5 s, 5 min 38 s of it building rcodesign. The zip is 1.49 MB, with `Hootkey.app` (its executable 3,602,688 bytes, its icon and Info.plist), `LICENSE` and `THIRD_PARTY_NOTICES.md`.
    - **The Mac app's signature:** rcodesign signed it with the release certificate, and `codesign --verify --deep --strict` passes. Its designated requirement is `identifier "dev.hootkey.hootkey" and certificate root = H"c1601149…"`, which is the certificate's own SHA-1, so it stays the same while the certificate does.
  - **The first release, v0.1.0,** on 2026-12-09:
    - **The release PR,** #55, opened by GitHub Actions: GitHub held its CI, dry run and title check until you approved them, and they then all passed. Each release PR will wait for that approval.
    - **Merged,** #55 tagged `v0.1.0` and published the release, with its changelog entry as the notes. The run then built, zipped and attached the files.
    - **The files:** `hootkey-0.1.0-windows-x64.zip` (1,283,369 bytes), `hootkey-0.1.0-macos-arm64.zip` (1,489,002 bytes) and `SHA256SUMS.txt`. Downloaded, both zips match their sums.
    - **Inside the zips:** the same files as in the dry run, and the app's Info.plist says 0.1.0. The Mac app has the same designated requirement as in the dry run.
    - **The attestation:** one covers both zips. `gh attestation verify` passes for each, with `release.yml` on main as the workflow that built them.
- **Not measured:**
  - `mac-build.sh --bundle` after the change, which needs your Mac.
  - Gatekeeper and SmartScreen on another machine.
  - Permissions surviving an update. D-029 measured it for dev builds only.
  - A Mac with both the dev build and a release: both are `dev.hootkey.hootkey`, under different certificates, so switching between them asks for permissions again.
  - v0.1.0 opened on a Mac or another PC.

## D-059 · 2026-12-08 · Each accessibility provider gets its own WinEvent listener

- **Context:** on 2026-12-04 at 16:02, a display change restarted the hints on Windows, and the start failed: "accessibility provider failed: the WinEvent listener is already running". Nothing tried again, so there were no hints until the next display change, 12-05 at 19:18: about 5 waking hours.
  - **What the logs show:** they go back to 11-26 and have 7 display-change restarts. The 6 that worked were on 11-27, 12-01 and 12-02 at 01:10, before the app ran vision (from 12-02 at 12:00). The one on 12-05 came while the hints were down, so nothing was running. The one restart with vision running is the one that failed. There were no config reloads or pauses in the logs.
  - **The cause:** the WinEvent listener could run only once per process. Its sink was a static, freed when the provider was dropped. Since M2 step 7 (12-02), vision's loop holds the provider too, and the app drops vision on a thread of its own after `stop()`, because vision's capture threads take up to a second to end. So `start()` made the new provider while the old one was still alive. The old provider's worker gave up a walk 0.4 s after the failed start, so it was still running then.
  - **Where it comes from:** both M1's one-listener rule and M2's late drop of vision, not M1 alone. The tray's "Reload config" stops and starts the same way, so it could fail the same way with vision on.
- **Options:**
  - **Each provider has its own listener (chosen).** The sink lives on the listener's own thread: out-of-context events arrive on the thread that set the hook, so the callback finds it there. What the worker tells the listener about the windows, and the count of events held back, move into the provider. A start no longer depends on when the old provider ends. For up to about a second after a restart, two providers run: two hooks and two workers walking.
  - **End the provider in `App::stop`,** with a new `WinA11y::stop`, before vision lets go of it. The main thread would wait again for the old worker's current UI Automation call, up to the 2 s transaction timeout, as it did before vision. Vision would hold a stopped provider until it ends.
  - **Wait in `start()` for the vision being dropped.** One line, but the main thread would wait up to a second for capture threads, which step 7 avoided.
  - **Keep the provider across a display change,** as the Mac app does; `WinA11y::set_monitors` exists but is unused. "Reload config" would still race.
  - **Try a failed start again on a timer.** It would have turned 5 hours into seconds and covers any failed start, but it doesn't remove this cause, and the logs have no other failed start. Left for later.
- **Decision:** the first, in `crates/hootkey-a11y/src/win/events.rs`: a thread-local sink, and a `Filter` that each provider shares with its listener. The app is unchanged except for a comment.

  Accepted by the user on 2026-12-08, without a try of this build.
- **Measurements:** on 2026-12-08, on main (ac46f33).
  - **The new test** starts a provider while the one before is still held, as vision holds it. Built with cargo-xwin and run on the Windows host: on main it fails with "the WinEvent listener is already running", the error in the 12-04 log. With this change it passes.
  - **Checks:** `cargo fmt`, the workspace tests, and `cargo clippy` for Linux and Windows pass.
- **Not measured:**
  - A real display change, or a config reload with vision on, with this build. Either needs you.
  - Whether events still reach the worker in the running app. The test can't see this, because the hooks skip Hootkey's own events. A minute's log line shows it: `events=` in "worker in the last minute".
  - What the second or so of two providers costs after a restart.

## D-058 · 2026-12-08 · A link over two rows gets its hint and click on its title

- **Context:** you found Google's results hard to click, and the label not where you'd expect it.
  - A Google result is one link over two rows: the site's icon, name and address, and below them the title. In your Google window, Chrome's UI Automation gave each result's link a box 71 logical px tall around both rows. The title is a text of its own, 33 px tall, starting 38 px below the link's top, at its left edge.
  - A hint sits at its element's top-left corner, so a result's hint sat on the site's icon, a row above the title, beside the hint of the "About this result" button. The click, at the box's centre, landed between the rows, still on the link.
  - Seen with a throwaway probe that walked Chrome's windows with Hootkey's own query and printed kinds and boxes, never names or titles.
  - Your log since 2026-12-06 has 7 invokes in Chrome: 5 clicks, all on accessibility's hints, and 2 cancels.
- **Options:**
  - The link's hint and click go to its title: its first text, when that starts the link's second row at its left edge.
  - Its first text, wherever it is. In the corpus that moves 9 links, all Reddit posts' cards, whose first text is the post's time, 140–250 px in on the header row. That is no title, and nothing is gained.
  - Its largest text. Not tried: a card's description can be larger than its title.
  - Headings, read from UI Automation's heading level. Not tried: one more cached property on every element of every walk.
  - Labels outside the element, left of the title. Not tried: it would change where every hint goes.
- **Decision:** the first, in `clickable::title` (`crates/hootkey-a11y/src/clickable.rs`). It runs on Windows and the Mac, which share `clickable`.
  - A link's title is its first text inside it that is at least 8 px on both sides. A separator such as "›" is 5 px wide. What is inside the link is what follows it in the walk while it lies inside its box: a walk is in document order.
  - It counts when it starts at the link's left edge, within 2 px, and its top lies at least half its height below the link's. A link on one row, with its text in it, keeps its box.
  - The link then has the title's box, cut to its window: the label goes at the title's start, and the click at its centre.
  - Only links. It applies after the same-place rule and D-040, so it moves hints and never adds or drops one. Known areas and gaps come from the walk's own boxes, so vision's hints don't change.

  Accepted by the user on 2026-12-08, after a try with this build.
- **Measurements:** on 2026-12-08, this branch on main (8f5e015).
  - **Chrome's open windows,** walked with this rule by a probe on the Windows host. In your Google window, 5 of 5 results moved: the label 38 px down, onto the title's start, and the click from 35 to 54 px below the link's top, into the title. In the other three windows, 0 of 53 links moved. Each window got as many hints as on main.
  - **The corpus's four snapshots,** with the rule replayed on their collected boxes, clipped to their monitors: 0 of 180 links moved (Chrome 156, Slack 19, Bambu Studio 5). None of them is a Google page.
  - **Time:** `clickable` on the four Chrome walks (189–259 elements), in release on the Windows host, 2,000 runs each. At p50, main against this: 9.1 and 9.3 µs, 7.2 and 9.8, 5.4 and 8.4, 3.6 and 5.2. It runs on the accessibility worker after each walk, not at the hotkey, and a Chrome walk takes 51–77 ms (D-015).
  - **Your try with this build,** from 22:04: 8 invokes, all clicks on accessibility's hints, 4 of them in Chrome, and no cancels.
  - **Tests:** 4 new, among them the Google result as the probe saw it, and a Reddit card from the corpus that keeps its box. `cargo clippy` passes for Linux and Windows.
- **Not measured:** the Mac: Chrome there reports a heading's words as static text, so the rule should find the title, but no Mac walk was looked at. Other sites with links over two rows. Whether the number of hints adds to the trouble: your 7 invokes in Chrome showed 113–567 hints across your monitors, so some labels had three keys.

## D-057 · 2026-12-08 · Soft labels: Nunito ExtraBold, 8 px corners and an ink edge

- **Context:** the brand's owl (D-055) is round and soft; a label has 3 px corners, the system's bold and a 1 px amber edge. The brand's canvas proposed labels to match: Nunito ExtraBold letters at 12.5 px, 8 px corners, 6 px of padding either side and a 1.5 px ink `#1A1A1A` edge, on the same owl yellow, with typed letters still in amber. Also 0.03 em of letter spacing and a soft shadow. Nunito is under the SIL Open Font License 1.1, with no reserved font name, so it may be built into the app, subset or not, with its licence beside it.
- **Options for the font:**
  - **Built in,** read from memory. Windows makes a font set of its own from the bytes (`IDWriteFactory5`'s in-memory loader, Windows 10 1703 and later); the Mac makes a `CTFont` from them (`CTFontManagerCreateFontDescriptorFromData`). Nothing is installed, and the font is the app's alone.
  - **Installed** with the app, as a user font. Not tried: it needs an installer step on each platform, puts a font in your apps' font menus, and a missing or older copy changes the labels.
  - **The system's bold,** with the soft shape: 8 px corners and the ink edge, no font of our own. This is `font = "system"` below.
- **Left out:** the letter spacing, 0.4 px at 12.5 px. The Mac places glyphs one by one and could space them, but Windows would need `IDWriteTextLayout1` on every label's layout. The shadow, which D-056 found does nothing for a label.
- **Decision:** soft labels with Nunito built in. In `crates/hootkey-overlay`, and in `[style]` in config.toml:
  - `font = "Nunito"`, or `"system"` for the system's bold. `font_size = 12.5`, `padding_x = 6.0`, `radius = 8.0`, `border = "#1A1A1A"`, and `border_width = 1.5`, new, where 0 draws no edge.
  - `crates/hootkey-overlay/fonts/Nunito-ExtraBold.ttf` is Google Fonts' static instance of Nunito 3.602, 125,416 bytes, built into the overlay with `include_bytes!`. `fonts/OFL.txt` is beside it, and `THIRD_PARTY_NOTICES.md` gives both. Neither build ships `LICENSE` or the notices yet; when a release does, the font's licence goes with them.
  - Windows names the family and weight the file gives, in its own collection, so no installed font of the same name can stand in.
  - **With D-056,** accepted with this: the ink edge does the keyline's work, so `keyline_width` defaults to 0. Set to 1.0 it puts the keyline back, for an edge that isn't ink.
  - **Your config.toml** was written with today's `[style]`, and keeps it: 13 px, 4 px padding, 3 px corners and the amber edge, now with Nunito and a 1.5 px edge. Deleting its `[style]` lines gives the soft label.

  Accepted by the user on 2026-12-08, with D-056.
- **Measurements:** on 2026-12-08, on the Mac.
  - **Contrast,** with `spikes/label-contrast/run.sh`, as D-056 measured it. The soft label stands apart as the keyline does, since its outermost edge is ink too:

    | Background (labels per look) | Today | Soft | D-056's keyline |
    | --- | --- | --- | --- |
    | White pages (3,348) | 6.4 / 24.9% | 0 / 4.3% | 0 / 4.1% |
    | Dark pages (3,348) | 6.9 / 11.6% | 0 / 1.1% | 0 / 1.2% |
    | Dark IDEs (8,848) | 2.4 / 5.5% | 0 / 0.3% | 0 / 0.2% |
    | Photos (34,152–34,226) | 35.8 / 50.0% | 0 / 24.5% | 0 / 24.8% |
    | Video (22,692) | 58.8 / 75.8% | 0 / 42.0% | 0 / 42.3% |

    Lost / weak, as in D-056. The soft label is counted 29 × 19.05 logical px for two keys, with 8 px corners and the edge centred on the box's edge.
  - **Loading the font on the Mac,** in a test build, then the glyphs for 28 keys at 2×, in ink and in amber, as each display's panel makes them at startup. Nearly all of the time is in Core Text:

    | | System bold | Nunito, from memory |
    | --- | --- | --- |
    | The first font in the process (3 runs) | 5.2–12.9 ms | 3.5–4.0 ms |
    | The font, once Core Text is up (3 runs) | 1.7–1.9 ms | 0.04–0.05 ms |
    | 28 keys' glyphs, warm (5 runs) | 0.51–0.66 ms | 1.53–1.59 ms |

    Both happen at startup and when a display is added, not at the hotkey: every key's glyphs are made before the first invoke. At the hotkey the soft label does the same work as today's, with other sizes and the edge's width.
  - **The labels' size on the Mac,** from Core Text's advances over the default keys' 100 pairs, as the overlay lays them out at 2×:

    | Two keys | Width: least, median, most | Height |
    | --- | --- | --- |
    | Today: system bold 13 pt, 4 pt padding | 23, 26, 34 pt | 17.5 pt |
    | Soft: Nunito 12.5 pt, 6 pt padding | 22, 30, 37 pt | 19.5 pt |

    At the median a soft label is 4 pt wider and 2 pt taller, so it covers about 29% more of what is under it.
  - **Size,** release builds of `hootkey` from main before D-055 (32c506e) and from this branch on it: the Mac's grows from 3,387,584 to 3,506,480 bytes (+118,896), Windows' from 2,554,368 to 2,688,512 (+134,144). The font is 125,416 bytes of it; on the Mac the code came out about 7 KB smaller in this build.
  - **Pictures:** run.sh draws `soft-sheet.png` with the app's Nunito: today's label, D-056's keyline and the soft label over the spots where today's does worst. The soft label stands apart where the keyline does.
  - **Time to first hint on the Mac,** in D-056's hands-off run on 2026-12-08, with 300 hints on both displays and 198 shows per look and display. The soft label's hand-off is today's: 1.44 / 1.54 ms (p50 / p95) on the Dell against 1.43 / 1.51, and 2.69 / 2.83 on the built-in display against 2.66 / 2.91. On screen (t2), 29.0 / 48.8 ms on the Dell against today's 31.4 / 50.8, and 27.5 / 45.5 on the built-in display against 29.4 / 50.6. Two runs of one look differ more than that, so it is no faster or slower. No show was missed or stale.
  - **Tests:** 2 new. The Mac loads the built-in font and draws the default keys with it, Æ for the semicolon key as a Danish layout prints it, and Ø and Å; its letters differ from the system's. The config reads `font` as `Nunito` or `system`. `cargo clippy` passes for the Mac and Windows.
- **Not measured:** Windows at all, beyond building, lint and CI's tests on Windows: there is no Windows host here, so its in-memory font, the family and weight it reads, its warm-up of 1,110 label texts and its time per frame are unseen. How often the larger labels cover each other in dense windows. Daily use.

## D-056 · 2026-12-08 · Labels get an ink keyline outside their amber edge

- **Context:** a label is owl yellow `#FFD91A` with a 1 px amber `#8C6B00` edge and ink letters: Segoe UI Bold 13 px on Windows, the system's bold on the Mac. The brand's canvas (D-055) found the yellow lost on yellow, amber and mid-grey content. Yellow on a yellow field such as `#F5CF3A` is 1.10:1, and there only the thin amber edge sets the label off. On mid-grey `#808080` the yellow is 2.86:1 and the amber 1.26:1. The canvas proposed a 1 px ink `#1A1A1A` keyline outside the amber, and a soft shadow (`0 1px 3px`, 40% black) as an option.
- **How a label is judged:** `spikes/label-contrast/run.sh`, on the Mac. Labels are placed on a grid over each background, at its scale. Each pixel within 3 logical px outside a label's outline is compared with the label's fill and with its outermost edge, and the higher contrast of the two counts (WCAG 2). The label's figure is the 10th percentile of these. Under 3:1, WCAG's floor for the edge of a control, the label is **lost** along a tenth of its outline or more; under 4.5:1 it is **weak**. A shadow darkens the pixels first, as the compositor would.
  - **White and dark pages:** hootkey-bench's `elements` and `canvas` fixtures, light and dark, at 100% and 150%.
  - **Dark IDEs:** VS Code's and JetBrains' dark themes, drawn by `ide.py` over this repo's source, at 100% and 150%.
  - **Photos:** 10 of macOS's own wallpapers, at 1× and 2×.
  - **Video:** 6 frames of macOS's Golden Gate aerial, at 1× and 2×.
  - **Flat fields:** 8 colours, among them the brand's yellow and amber.

  Nothing was captured from your screen.
- **Options:**
  - The keyline alone.
  - The keyline and the shadow.
  - The shadow alone, with today's edge.
  - A light halo outside the keyline as well, for mid-dark content. Not tried: it isn't the brand's look, and no label is lost without it.
  - Ink for the border itself, in place of the amber. That is D-057's soft labels, measured there.
- **Decision:** the keyline, without the shadow. It is in `crates/hootkey-overlay`, and in `[style]` in config.toml:
  - `keyline = "#1A1A1A"` and `keyline_width`, in logical px: 1.0 draws it, 0 turns it off. Since D-057 the default is 0 (below).
  - `shadow = "#00000000"` is off. An alpha turns it on: `"#00000066"` is the canvas's.
  - **Windows** fills the keyline under the label, as a rounded rectangle grown by the border's outer half and the keyline's width, so no gap shows at the corners. That is one more filled rounded rectangle per label, in the frame Direct2D already draws. The shadow is three rounded rectangles, each wider and fainter, moved 1 px down, instead of a blur effect.
  - **The Mac** gives each hint one more layer: a ring a keyline's width larger all round, drawn by its border. It is made with the hint's other layers, before any hotkey, and each show sets its frame with the box's. The shadow is the hint layer's own, with its path set at each show.
  - A config.toml written before this has no keyline lines, so it takes the default.
  - **With D-057,** accepted with this: its soft labels have an ink edge of their own, which does the keyline's work, so `keyline_width` defaults to 0. The keyline stays for an edge that isn't ink, such as today's amber.

  Accepted by the user on 2026-12-08, with D-057.
- **Measurements:** on 2026-12-08, `spikes/label-contrast/run.sh` (about 30 s). The share of labels lost / weak:

  | Background (labels per look) | Today | Keyline | Keyline and shadow | Shadow alone |
  | --- | --- | --- | --- | --- |
  | White pages (3,348) | 6.4 / 24.9% | 0 / 4.1% | 0 / 4.2% | 30.3 / 100% |
  | Dark pages (3,348) | 6.9 / 11.6% | 0 / 1.2% | 0 / 5.1% | 6.5 / 11.1% |
  | Dark IDEs (8,848) | 2.4 / 5.5% | 0 / 0.2% | 0 / 0.2% | 2.7 / 5.1% |
  | Photos (34,152–34,226) | 35.8 / 50.0% | 0 / 24.8% | 0 / 30.8% | 37.4 / 48.1% |
  | Video (22,692) | 58.8 / 75.8% | 0 / 42.3% | 0 / 51.3% | 54.8 / 73.2% |

  | Flat field: a label's figure | Today | Keyline | Keyline and shadow |
  | --- | --- | --- | --- |
  | Owl yellow `#FFD91A` | 3.60 | 12.59 | 8.93 |
  | Yellow `#F5CF3A` | 3.29 | 11.49 | 8.18 |
  | Mid-grey `#808080` | 2.86 | 4.41 | 3.67 |
  | Amber `#8C6B00` | 3.60 | 3.60 | 3.64 |
  | White | 4.98 | 17.40 | 12.21 |
  | Dark IDE `#1E1F22` | 11.92 | 11.92 | 11.95 |

  - **With the keyline, no label is lost** on any background. The ink and the yellow are never both close to what lies round them: over a flat field the keyline's figure is at least 3.55:1, at a luminance of 0.164 (about `#717171`). Today's label is lost over any field between 0.203 and 0.583 (about `#7D7D7D` to `#C8C8C8`).
  - **The weak labels left** are on mid-tone content, mostly the video's sea and the coastline photos, where both ink and yellow are 3.5–4.5:1 away. Their median label there is still 4.6–4.9:1. Today's labels there are weak or lost too.
  - **The shadow does nothing for a label here.** It darkens what lies round the label, which takes as much from the ink's contrast as it gives to the yellow's. With the keyline it makes more labels weak: photos 30.8% against 24.8%, video 51.3% against 42.3%, dark pages 5.1% against 1.2%. Without the keyline it loses 30% of labels on white pages, where the amber edge alone was 4.98:1.
  - **The labels counted** use Windows' sizes: the box 25 × 19.3 logical px for two keys, a 3 px radius, the border centred on the box's edge. On the Mac the border lies inside the box, so its outline is half a pixel smaller.
  - **Pictures:** run.sh also draws `keyline-sheet.png`, each look over the spot where today's labels do worst on 8 of the backgrounds, with the Mac's system font for Segoe UI. It shows the same: the keyline separates every label, and the shadow mostly reads as a darker keyline.
  - **Size,** release builds of `hootkey` from main before D-055 (32c506e) and from this branch on it: the Mac's grows by 1,888 bytes, Windows' by 10,240.
  - **Time to first hint on the Mac,** on 2026-12-08, a hands-off run approved by you. Spike J's `crate-run` on main (9a8b952), with both this and D-057, showed 300 hints on both displays. Each run had 100 triggers, the first left out. The runs went today, keyline, soft (D-057), soft, keyline, today, so each look has 198 shows on each display. WindowServer used 3–6% of a core before each run. No show was missed or stale, and the app in front never changed.

    | Hand-off (t1), ms, p50 / p95 | Dell U2720Q | Built-in |
    | --- | --- | --- |
    | Today | 1.43 / 1.51 | 2.66 / 2.91 |
    | Keyline | 1.60 / 1.67 | 2.92 / 3.15 |
    | Soft (D-057) | 1.44 / 1.54 | 2.69 / 2.83 |

    | On screen (t2), ms: p50 / p95 / max, and shows over two frames | Dell U2720Q | Built-in |
    | --- | --- | --- |
    | Today | 31.4 / 50.8 / 53.2, 86 | 29.4 / 50.6 / 52.6, 65 |
    | Keyline | 33.1 / 51.7 / 53.2, 95 | 33.3 / 51.7 / 53.3, 97 |
    | Soft (D-057) | 29.0 / 48.8 / 69.5, 58 | 27.5 / 45.5 / 51.6, 40 |

    - **The keyline costs about 0.2 ms of hand-off** with 300 hints: 300 more layers to place. The built-in's t1 includes the Dell's show before it.
    - **t2 can't tell the looks apart.** It counts whole frames, and two runs of one look differ more than the looks do. Today's two runs had 20 and 66 of 99 shows over two frames on the Dell, and 57 and 8 on the built-in display. The keyline's had 60 and 35, and 35 and 62.
    - **Every look was about a frame slower at p95 than M3's run on 2026-11-27,** today's included: 50.8 ms against 35.5 on the Dell. The desktop differs from day to day, so only the looks within this run compare. All are under the brief's 100 ms at p95 (D-031).
  - **Tests:** 1 new, on the config's keyline and shadow. `cargo clippy` passes for the Mac and Windows.
- **Not measured:** the keyline with the shadow, which is off, in time. Windows at all, beyond building, lint and CI's tests on Windows: there is no Windows host here, so its drawing, its time per frame and the three-ring shadow are unseen. The labels at 125% and 175%; on a 120 Hz display; daily use.

## D-055 · 2026-12-08 · The owl in the tray and the menu bar

- **Context:** the tray and the menu bar showed a placeholder drawn in code: a rounded square with an H, yellow on Windows and a template on the Mac. Every problem looked the same: grey on Windows, an outline on the Mac. The brand, chosen on the design canvas (round 2, the little owl, `assets/brand/README.md`), has an owl with four states, drawn to read at 16 px.
- **What the owl shows:**
  - **On:** an outline, eyes open.
  - **Hints showing:** the owl filled in, its eyes and beak cut out.
  - **Off:** eyes closed, at half strength. Paused, or on the Mac while secure input is on, so the owl doesn't look while you type a password.
  - **Attention:** a dot in the corner. On the Mac, Accessibility is off or the hints couldn't start; on Windows, any problem the tooltip names.
- **Options:**
  - Draw the owl in code, as the H was. Not tried: the curves need a rasteriser, and 16 px needs a drawing by hand anyway.
  - Images drawn by a script from the brand's shapes, embedded in the app and decoded with `png`, which the bench already uses.
  - On Windows, an icon resource loaded with `LoadIconMetric`. Not tried: tray-icon takes RGBA or a resource, and picking the size ourselves keeps both platforms on the same images.
- **Decision:** the second.
  - `scripts/brand-icons.py` draws every file from one set of shapes: the masters and app icons in `assets/brand/`, and the app's images in `crates/hootkey/icons/`. Chrome draws the curves; the rest is the standard library. `crates/hootkey/src/icons.rs` decodes them.
  - **Mac:** a template of 44 × 44 px (22 points at 2×), with the owl's box 18 points across. Hints showing is shown: the main thread sets the image after the hints are on screen, and again when the invoke ends.
  - **Windows:** 16 px is drawn pixel by pixel, since Windows shows tray icons with no smoothing at 100%; 20, 24, 28, 32, 40 and 48 px are the curves. The tray takes the size the taskbar asks for at its own scale (`GetDpiForWindow` on `Shell_TrayWnd`), in near-black on a light taskbar and white on a dark one (`SystemUsesLightTheme`). It draws itself again after a display change or a switch between light and dark mode.
  - **Windows doesn't show hints showing yet.** Setting the tray's icon is `Shell_NotifyIcon`, a call into Explorer on the main thread, which runs the hints. Twice per invoke needs measuring first.
  - The app's icon: `hootkey.exe` carries `crates/hootkey/icons/hootkey.ico`, and `scripts/mac-build.sh --bundle` puts `Hootkey.icns` in Hootkey.app, which System Settings shows beside the permissions it asks for.

  Proposed 2026-12-08, for you to accept.
- **Measurements:** none of time. The embedded images are 2,748 bytes on the Mac (4 files) and 12,036 bytes on Windows (21 files), plus an .ico of 11,935 bytes in the exe. Tests check each state's pixels: open, cut-out and closed eyes, the dot, and that 16 px has no blurred pixel.
- **Not measured:** the cost per invoke of the Mac's image, which tray-icon encodes as a PNG of 44 × 44 for AppKit to decode, twice per invoke; the owl in a real menu bar and tray at each scale; Windows' switch between light and dark mode.

## D-054 · 2026-12-05 · A tile's downscale sums in 16 bits, 3.6 times faster at 150%

- **Context:** at the hotkey, display 1, at 150%, hashed only part of the tiles it wanted. In D-052's canvas check, 21 of 100 invokes wanted 34 tiles each and hashed 11–13 of them; the rest were late. In D-046's run it hashed 1–12 of 40 (n = 8). A tile cost 0.45 ms there at p50, against 0.04 ms at 100%, nearly all of it in the downscale from physical to logical pixels.
- **What it was:** `pixels::downscale_from` averages each output pixel's area with 16.16 fixed-point weights, rows first, then columns. On one 256 × 256 tile at 1.5, main took about 25 µs for the weights, 267 µs for the rows and 207 µs for the columns.
  - The weights called the maths library's floor, ceil and round for every pixel.
  - The rows were summed in 32 bits. SSE2, the x86-64 baseline Hootkey builds for, has no 32-bit multiply of 4 lanes, so the compiler built one from slower steps.
  - The columns ran one value at a time, with a list of weights per output pixel.
- **Options:**
  - Sum in 16 bits, 8 at a time, in a way that rounds exactly as the 32-bit sums did.
  - A path for 1.5 alone, where each output pixel comes from 2 × 2 with fixed weights. Not tried: 1.25 and 1.75 would stay slow, and the general path gets most of it.
  - SIMD by hand, or a newer target than SSE2. Not tried: the crate forbids `unsafe`, and Hootkey builds for the baseline.
- **Decision:** the first, in `crates/hootkey-tilecache/src/pixels.rs`. The output is the same, byte for byte.
  - The weights are worked out once into flat lists, padded to the same count of taps, with floor, ceil and round done on integers.
  - Rows: each weight is split as 256 × a + b. The sum of r × a fits in 16 bits, and r × b is split again in bytes, so the sum rounds once, where the 32-bit one did.
  - Columns: the high and low halves of each product, and the carries of the low halves' sum, give the same rounded byte. Two output pixels share one step of 8. A pixel that takes all of one column's weight, which doesn't fit in 16 bits, is written after.
  - A reused output buffer is no longer zeroed first.

  Accepted by the user on 2026-12-05.
- **Measurements:** on 2026-12-05, main (a727235) against main with this (9b4f2af). D-053, merged since, changes only accessibility.

  | | Main | With D-054 |
  | --- | --- | --- |
  | One tile's downscale at 150%, fixtures, p50 / p95 (n = 288) | 458 / 603 µs | 125 / 163 µs |
  | One tile's downscale at 150%, corpus, p50 / p95 (n = 360) | 468 / 580 µs | 128 / 167 µs |
  | Tiles whose bytes differ, fixtures / corpus (3 rounds) | | 0 of 576 / 0 of 1,872 |
  | Bench, fixtures: a 150% page's 24 tiles (n = 4 pages) | 14.2–15.0 ms | 6.7–7.3 ms |
  | Bench, corpus: a 150% monitor's 40 tiles (n = 3) | 24.1–25.2 ms | 11.5–12.7 ms |
  | Bench, downscale per tile p95: fixtures / corpus | 522 / 460 µs | 212 / 149 µs |
  | Fixtures: targets found, extras, hints in gaps | 676 of 684, 3, 489 | the same |
  | Corpus: targets found, extras, hints in gaps | 1,122 of 1,553, 334, 337 | the same |
  | Canvas check, display 1: buttons clicked (n = 100) | 100 (D-052's run) | 100 |
  | Canvas check: hashing at the hotkey, a tile, p50 | 0.42 ms (n = 21) | 0.15 ms (n = 17) |
  | Canvas check: invokes that wanted 20 tiles or more, tiles hashed | 253 of 714 (n = 21) | 324 of 468 (n = 15) |
  | Canvas check: tiles hashed, all invokes | 255 of 716 | 427 of 571 |
  | Canvas check: invokes with tiles late (n = 100) | 21 | 14 |

  - **One tile** is a throwaway A/B in one process, main's code against this, on the same tiles. At 1.25, 1.75 and 2.0 on one tile it went from about 405, 575 and 520 µs to 114, 255–290 and 137 µs, with the same bytes. At 100% the downscale is a copy, unchanged.
  - **Bench gate** (5 turns): passed. Downscale 0.62 times main's at p50 (74.8 → 46.5 µs; most tiles are at 100%), hash 1.02, search 1.01, seams 1.03, merge 1.05, all tiles of a monitor 1.00. Its p50 falls on the 100% images.
  - **Golden files:** unchanged.
  - **Tests:** 5 new. Two compare with main's code kept in the tests, on 528 cases of scale, area and origin, and on a reused buffer. Three compare with plain 32-bit sums: every pair of bytes for 2 rows, and random weights for 3–7 rows and 2–7 columns. Six bugs put in on purpose were all caught.
  - **Canvas check,** `check-run.ps1 -Check canvas`, hands-off, about 2 minutes, approved by you. Only display 1 was connected. 100 of 100 clicked, all on vision hints, as in D-052's run. Hashing is per tile over the invokes that hashed 8 tiles or more. Invokes that wanted 20 tiles or more hashed 15–24 of them, 22 at p50, against 11–13. t1 was 10.8 ms at p95 in both runs.
  - **14 invokes still had tiles late.** In them the read is now the larger part, 4.8 ms at p50 against 3.2 ms for hashing. Vision ended at 8.3 ms at p50, as it keeps 1 ms in hand (D-046).
  - **The two runs wanted different tiles:** 571 against 716, and 15 invokes wanted 20 or more against 21. The screen isn't the same from run to run, so the shares compare better than the counts.
- **Not measured:** the Mac build (ARM), displays 5 and 6, which weren't connected, and daily use.

## D-053 · 2026-12-05 · An icon whose click a much larger element handles gets a hint

- **Context:** issue #42. In Chrome on Windows, Reddit's collapse button on a comment's thread line (⊖) got no hint. `hootkey-bench collect` on a thread showed the same thing at all four ⊖ in view:
  - The ⊖ is an Image, 24×31 px, with no action.
  - Reddit handles the click on the comment element. Chrome reports that as a Group with Invoke, 1098 px wide and as tall as the comment with its replies. That Group got a hint at its centre, far from the ⊖.
  - Vision found every ⊖, but the merge dropped each one, because its click point was on known areas. The image is known under rule D, as a small leaf of a named kind. The comment's Group is known too, because it is small and clickable.
- **Options:**
  - Accessibility gives such an image a hint of its own.
  - Vision's box is let through when its click point is on such an image. That needs two signals for each hint, but gives nothing with `vision = "off"`, or when the detector misses an icon.
  - Leave it as it is: the ⊖ stays out of reach.
- **Decision:** the first, in `clickable::icons` (`crates/hootkey-a11y/src/clickable.rs`). It runs on Windows and the Mac, which share `clickable`.
  - An image counts when it is enabled, has no action, and is at least 8 units on each side. Smaller ones are spacers and tracking pixels.
  - The smallest element that holds it and is a control or clickable must be clickable by an action alone, not by its kind, and at least 100 times the image's area. An image inside a button or link is that control's.
  - A control holds its images even when it is disabled. With nothing selected, File Explorer's command bar has Cut's icon in a disabled button, in a tool bar that has an action. Without this, its 6 disabled buttons' icons got hints that click nothing.
  - The hint has `Role::Other`, without an action of its own, so inside a list item, tree item or tab it gives way to the item (D-040).
  - The threshold: on the Reddit snapshot, the four ⊖ are 210–830 times smaller than the element that holds them. The other 29 images whose holder is a group with an action are at most 35 times smaller: icons in sidebar rows, and avatars.

  Accepted by the user on 2026-12-05.
- **Measurements:** on 2026-12-05, main (a727235) with this.
  - **The corpus's four snapshots,** with the rule replayed on their collected boxes. Those are clipped to their windows, so the counts are close, not exact.

    | Snapshot | Images with no action, 8 px or more | Hinted | What they are |
    | --- | --- | --- | --- |
    | Fusion 360, Bambu Studio, Chrome | 57 | 19 | Fusion 360's Data Panel: 15 design thumbnails, and 2 icons in its header. Bambu Studio: the ↗ beside a link. Chrome: a gallery badge on a thumbnail. |
    | VS Code, Slack, Outlook | 67 | 2 | Slack: two avatars |
    | File Explorer, Chrome, Bambu Studio | 61 | 2 | Chrome: on Reddit, the subreddit's icon in the search field, and a gallery badge. None of Explorer's 6 icons in disabled buttons. |
    | A Reddit thread in Chrome | 56 | 4 | The four ⊖ |

  - **Time:** in release, in the devcontainer, `icons` takes 14.6 µs at p50 and 26.3 at p95 on the Reddit walk, which has 537 elements and 54 images. On the same walk repeated 10 times, it takes 1.43 ms at p50: it grows with images times holders. It runs on the accessibility worker after each walk, not at the hotkey, and a Chrome walk takes 51–77 ms (D-015).
  - **The user's try with the fix build:** on a Reddit thread, every ⊖ in view had a hint, and typing one collapsed its thread. The log has 5 clicks in Chrome, all on accessibility's hints.
  - **`check-run.ps1` on display 1 alone,** hands-off, approved:
    - The canvas page: 100 of 100.
    - M1's actions: 13 of 13 within 1 px, with t1 at 18.0 ms at p95 (n = 13). These came from a second run. The first one stopped when the script couldn't find the content window of Chrome's canvas page when it showed the page a second time.
- **Not measured:** the Mac; whether the 4 hints of mixed value (2 gallery badges, the search field's icon, the ↗) click anything useful; other pages and apps.

## D-052 · 2026-12-05 · A sliver at a seam gives way to the tile that saw it whole

- **Context:** after D-051, its sweep still lost whole rows of the 150% canvas page at some placements. On the light page, 61 of 693 placements missed a button, 534 misses in rows 0, 7 and 9. On the dark page, 55 placements, 506 misses in rows 7 and 9. Row 0 at y 160 physical lost all 10 buttons whenever x mod 3 wasn't 0. Display 1 never hit this in the canvas check, but a window placed 20 px differently could fail the bar of 95.
- **What it was:** the seams. The whole image searched without tiles missed nothing at any of the 693 placements, light or dark.
  - **A sliver joined a row.** Where a row of buttons lies across the edge of a tile row, one tile sees the buttons whole and the other only their top or bottom 9–18 px. That tile took the slivers of 2–10 buttons for one wide element, up to a tile's width. Cut by its tile's edge, the sliver paired with each whole button in the other tile, and the join chained them all into one box. In row 0, that was one 914 px box for 10 buttons. Rows 0 and 7, and row 9 at y 320, were all this. So are check boxes the bench lost at seams on the 150% fixture itself.
  - **A touch across a seam.** Row 9 at x 160: the last segment's right end, cut by a tile's left edge, began where a whole label in the tile before it ended. They only touched, but a cut pair allowed that. Joined, the label took the larger piece's confidence, 0.40, under the merge's 0.5.
- **Options:**
  - A cut piece that lies whole in another tile, which cuts it on fewer sides, gives way to what that tile found over it.
  - A cut piece pairs with at most one detection in the other tile. Not tried: the sliver would still join one button and widen it.
  - Other tile sizes or overlap. Not tried: a seam still lies somewhere, and D-035 picked 256 / 32 on the corpus.
- **Decision:** the first, and a cut pair must overlap, in `crates/hootkey-tilecache/src/seams.rs`.
  - A piece cut by its tile's edge that lies whole in another tile, which cuts it on fewer sides, is dropped when that tile found something of the same kind over it that isn't such a piece itself. Two pieces that each lie in the other's tile are joined as before.
  - Across a cut edge, two pieces must overlap, not only touch. Tiles overlap by 32 px, so the other tile saw past the cut.
  - The grid that finds pairs is a flat list of 64 px cells instead of a hash map. That takes back most of the time the new check costs.

  Accepted by the user on 2026-12-05.
- **Measurements:** on 2026-12-05, main (ce77e64) against main with this.

  | | Main | With D-052 |
  | --- | --- | --- |
  | Sweep at 150%, light: placements with a miss (n = 693) | 61 | 0 |
  | Sweep at 150%, light: buttons missed | 534 | 0 |
  | Sweep at 150%, dark: placements with a miss (n = 693) | 55 | 0 |
  | Sweep at 150%, dark: buttons missed | 506 | 0 |
  | Sweep at 100%, light: placements with a miss (n = 693) | 315 | 0 |
  | Sweep at 100%, light: buttons missed | 618 | 0 |
  | Sweep at 100%, dark: placements with a miss (n = 693) | 329 | 21 |
  | Sweep at 100%, dark: buttons missed | 639 | 21 |
  | Fixtures: targets found, extras | 676 of 684, 3 | the same |
  | Fixtures: hints in gaps | 479 | 489 |
  | Fixtures: whole-image elements lost at seams | 20 of 841 | 9 |
  | Corpus, 9 monitors: targets found | 1,117 of 1,553 | 1,122 |
  | Corpus: extras, hints in gaps | 333, 336 | 334, 337 |
  | Corpus: whole-image elements lost at seams | 83 of 1,708 | 61 |
  | Seams per monitor on the corpus, p50 (3 runs, n = 45 each) | 276–292 µs | 303–329 µs |
  | Canvas check, display 1 (n = 100) | 100 (D-051's run) | 100 |

  - **The sweep at 100% is new here,** on a 2560 × 1440 monitor, with the same offsets. Main lost rows 4 and 7 there, to the same slivers.
  - **The 21 left on the dark page at 100% are one button,** row 9's second segment, at x 440 physical and every y. Main misses the same 21, and the whole image finds it. There a tile's edge closes the strip of touching segments into a box, and its cut end overlaps the next tile's label by 1 px, so they still join. Not fixed here.
  - **Fixtures:** the 10 more hints in gaps are all on the canvas pages, and all on targets: by rule, 6 more on check boxes, 2 on filled boxes and 2 on icons. A check box is now an element of its own beside its box and label, and one flat button's word gets one too.
  - **Golden files:** the canvas pages change as above. On three elements pages, a 28 × 43 element at a seam is now the whole image's 12 × 15.
  - **Corpus:** 6 targets gained and 1 lost. The lost one is a button the whole image doesn't find either. On main, a cut piece's box that also swallowed a link happened to be centred on it; the link is one of the 6 gained. The new extra and the other changed hints are in Bambu Studio, on 2 of the 9 images. At the one spot looked at, the joined tiles now match the whole image.
  - **Bench gate:** passed in 3 of 4 runs of 5 turns each, with search per tile at 1.00–1.02 times main's. The run that failed had all tiles of a monitor at 1.21 times main's, a stage this change doesn't touch. The other three had 0.78, 1.01 and 1.07.
  - **Canvas check,** `check-run.ps1 -Check canvas`, hands-off, about 2 minutes, approved by you. Only display 1 was connected. 100 of 100 clicked, all on vision hints, 55 within 1 px of the button's centre, as in D-051's run. 263 hints an invoke, against 272. The tiles wanted (716 in all, against 68) and the invokes with tiles late (21, against 1) are vision's timing at the hotkey; the seams don't choose tiles.
  - **Tests:** 4 new in the seams; 2 of them fail on main.
- **Not measured:** displays 5 and 6, which weren't connected; the sweep on any page but the canvas page, or at scales other than 100% and 150%.

## D-051 · 2026-12-05 · A stroke's height doesn't set the gap between words

- **Context:** in every canvas check since step 9, display 1 (150%) clicked 95 of 100 buttons. The 5 misses were in the "Icon and text" row, every other column, and each click landed on the button below. Step 9 guessed the tile seams.
- **What it was:** not the seams.
  - **A sweep:** the 150% canvas fixture placed on a 2560 × 1600 monitor at 693 offsets, 0–640 × 0–400 physical px in steps of 20, each through tiles, seams and the merge, as `hootkey-bench run` does. A button counts as found if a kept hint's click point is on it. On the light page, 473 of the 693 placements missed a button: 2,192 misses, 1,624 of them in that row. Those followed the page's x in physical pixels, mod 3: none at 0, exactly columns 1, 3, 5, 7 and 9 at 1, as on display 1, and columns 2 and 9 at 2. The whole image searched without tiles missed the same.
  - **Why:** the light fill (`#f3f3f3` on white) shows no outline at 150%. At those offsets, one edge of each box lands on a column of its own, 1–3 px wide and 24–27 px tall. The detector took it for a letter. As its line's tallest piece, it set the gap allowed between words to 20 px, three quarters of its height. That reached the next button's icon, 16–18 px away. So 2–3 buttons became one label 150–250 px wide, centred on the wrong button.
- **Options:**
  - A stroke at most 3 px wide and taller than a control's text (24 px) is a rule, not text. Tried: the row's misses went from 1,624 to 1,478 only, since the edge was often exactly 24 px tall.
  - A stroke's height doesn't set the gap to the pieces beside it.
  - A lower edge threshold, so the light fill's outline is found. Not tried: it would add edges everywhere.
- **Decision:** the second, in `crates/hootkey-vision/src/classic/text.rs`.
  - A piece at least three times as tall as wide is a stroke: a letter such as "l", a rule, or a faint box's one edge.
  - Beside a piece that isn't one, a stroke's height doesn't set the gap allowed between letters of a word or words of a line. The other piece's height does.
  - Two words that are each one stroke get the least gap, 3 px. They are more often the facing edges of two boxes than two words.

  Accepted by the user on 2026-12-05.
- **Measurements:** on 2026-12-05, main (e24898d) against main with this.

  | | Main | With D-051 |
  | --- | --- | --- |
  | Sweep, light: placements with a miss (n = 693) | 473 | 61 |
  | Sweep, light: buttons missed | 2,192 | 534 |
  | Of them in "Icon and text" | 1,624 | 0 |
  | Sweep, dark: placements with a miss (n = 693) | 82 | 55 |
  | Sweep, dark: buttons missed | 568 | 506 |
  | Fixtures: targets found, extras | 676 of 684, 3 | the same |
  | Corpus, 9 monitors: targets found | 1,108 of 1,553 | 1,117 |
  | Corpus: extras, hints in gaps | 332, 335 | 333, 336 |
  | Canvas check, display 1 (n = 100) | 95 (2026-12-04, D-049's second run) | 100 |

  - **Dark has no outline either,** and no edge column: the row lost nothing there before. Its fewer misses are another row's: "Outlined", 62 to 0.
  - **Lines first, then words:** the rule on lines alone gave the same sweep and 1,114 targets on the corpus. On words too, 3 more, with no more extras.
  - **The one new extra** is a hint in Bambu Studio. It wasn't looked at.
  - **Golden files:** one label on each light elements page no longer starts at a 1 × 21 stroke 10 px left of its word. Their scores are the same.
  - **Bench gate:** search per tile 0.99 times main's, 5 turns each.
  - **Canvas check,** `check-run.ps1 -Check canvas`, hands-off, about 2 minutes, approved by you. Only display 1 was connected. 100 of 100 clicked, all on vision hints; 55 within 1 px of the button's centre, against 53 of 95. The screen wasn't run 2's: 272 hints an invoke against 664. So the tiles wanted (68 against 326) and the invokes with tiles late (1 against 8) aren't this change's.
  - **The sweep's other misses are the seams.** Rows 0, 7 and 9 at some heights: all of a row where it lies on a seam. For example, row 0 at y 160 physical lost all 10 whenever x mod 3 wasn't 0. Not fixed here, and not seen on display 1.
- **Not measured:** displays 5 and 6, which weren't connected; the sweep at other scales than 150%; faint buttons in real apps beyond the corpus.

## D-050 · 2026-12-04 · On the Mac, vision reads the held newest frame at points; its streams stop when parked, locked, asleep or under a full-screen app

- **Context:** M3's Part B, vision on the Mac, needs ScreenCaptureKit streams, one per display (M3.md, step 9). It had to choose how a read gets pixels, at points or pixels, whether our own windows are in the frames, and when the streams run. Step 8's idle baseline left vision 0.057 points of a core under the 0.2% bar, counting what its streams cost other processes. Spike L ([L-capture.md](spikes/L-capture.md)) measured the options on the M1 Air, on the Dell (3008×1692 points at 2×) and the built-in display (1680×1050 at 2×).
- **Options:**
  - The reader: the stream's newest complete frame, held; a copy of our own from dirty rects, as D-034; or a screenshot per read.
  - The resolution: the display's points, scaled by the window server, or its pixels, downscaled by us.
  - Our windows: in vision's frames, or left out by its filter.
  - Parking after 60 s without input (D-037): stop the streams, slow them to a frame a second, or keep them open.
  - A full-screen app: close after 2 s (D-038), or keep the streams open.
  - Lock and display sleep: stop, or let the stream pause by itself.
- **Measurements:** Spike L, 2026-12-04, hands-off runs and 5 minutes at the Mac, all approved by the user:
  - **Reads of 16 tiles while scrolling,** ms at p95. At pixels, held 8.0–10.6 on the Dell and 5.1–7.8 on the built-in display; a copy 11.8 and 5.5. At points, held 4.8 and 7.3 on the Dell in two runs, 2.3–3.0 on the built-in; a copy 2.6 and 1.5. **The tiles' bounding box, held, read row by row:** 3.5 at pixels and 4.1 at points on the Dell, 2.7 and 1.9 on the built-in. A screenshot took 48–88 ms at p50.
  - **No reader cost the stream frames:** 55.6–57.3 complete frames a second while scrolling, held or not, at queue depths 3 to 8.
  - **A copy of our own cost 15–30% of a core while scrolling at points,** 24–52% at pixels. The held frame costs nothing a frame.
  - **The detector found the same at points as at pixels with our downscale:** 338 of 342 targets on our canvas and elements pages, on both displays. A page's tiles took 3.2 ms at points against 12–13 ms at pixels. A tile took 130 µs at points and 475 µs at pixels on the Mac; the difference is the downscale.
  - **Memory:** a stream's frames came from 2 surfaces at every queue depth. At points both displays' take 53 MiB, at pixels 209 MiB.
  - **At points, dirty rects miss a pixel at their edges,** about a row a frame. At pixels they cover every change.
  - **Our hints with our app left out of the filter:** each show and hide still made one frame per display, dirty around all the hints, 97% of the display. No pixel in it changed. With our app in, 3–9% did.
  - **An open stream on a still screen cost about 0.85 points of a core:** 0.11 in our process and 0.74 in `replayd`. Slowed to a frame a second, 0.17. Stopped, nothing measurable. macOS's recording indicator is in the menu bar while a stream runs, slowed or not, and goes about 2 s after it stops.
  - **Opening:** a kept stream has its first frame 62–75 ms after asking at p50, under 87; a new one 91–98, under 105. Speeding a slowed stream up takes as long, 58–105 ms.
  - **A full-screen video cost about 14.5 points of a core more with a stream open:** WindowServer 32.8% against 21.6%, `replayd` 2.4 against 0.1, our process 1.1. Chrome's share didn't change. 6 slices each, ABBA.
  - **A lock didn't pause the stream:** the lock screen came at 30–54 whole frames a second. **Display sleep ended it** with `SCStreamErrorDomain` −3815, and it didn't start again after wake.
- **Decision:**
  - **Vision's streams capture at the display's points** (`captureResolution` nominal, the display's size in points), queue depth 3, up to 60 frames a second, BGRA.
  - **A read uses the newest complete frame,** which the stream's handler holds until the next one comes. A read locks it for reading and copies the wanted tiles' bounding box, row by row; tiles are cut from that. No copy of our own and no screenshots.
  - **Dirty rects are in the output's pixels.** Each is grown by a point before it marks tiles dirty.
  - **Hootkey's own windows are left out of vision's filter.** This doesn't meet step 9's rule, which asked that our shows and hides make no dirty rects: they still dirty nearly the whole display. It was chosen anyway, since vision's pixels then never hold our hints. Their frames still dirty tiles, and D-049 already keeps them from making tiles hot or waiting. `--measure` keeps its own streams, with our windows in.
  - **Capture parks after 60 s without input by stopping its streams,** keeping them, as D-037. Slowing costs 0.17 points, keeps the indicator on and comes back no sooner. At the hotkey, D-043's first hotkey after a park has no vision; frames come about 70–100 ms later.
  - **Capture closes 2 s into a full-screen app,** as D-038.
  - **It stops on a lock and on display sleep.** After a lock it starts the same streams again once unlocked. Display sleep ends them, so after it, once awake and unlocked, it opens new ones from `SCShareableContent` fetched again.

  Accepted by the user on 2026-12-04.
- **Not measured:** reading straight from the held frame's surface without copying; whether a read held across the next frame makes the stream allocate a third surface; opening at points, or with Hootkey's overlay up; WindowServer's memory; battery, Low Power Mode and heat; whether macOS asks again after a month; whether the full-screen video dropped frames.

## D-049 · 2026-12-04 · Our hints' frames dirty tiles, but don't make them hot or wait

- **Context:** D-042 and D-046 left one option open: not counting our own hints' frames as changes. Each hotkey's hints dirty every tile on their monitor. In the checks, that made tiles hot or kept them behind a repeating tile's wait, so the next hotkey wanted them again (D-046's two effects). In daily use on 2026-12-03, a hotkey 10–60 s after the last still wanted 38–41 of a display's 84 tiles on average, against 56–58 at 1.5–3 s (n = 116 hotkeys). So our hints weren't the only cause.
  - **Our overlay presents its whole monitor** (`Present` without dirty rects, and `SW_HIDE` to hide). A frame with our hints in it says the whole monitor changed, so what else changed in it can't be told apart. Not counting those frames would miss real changes, and vision would put hints on what had moved.
- **Options:**
  - Ignore frames while our hints may be on screen. The fewest reads, but changes in those frames go unseen.
  - Have the overlay present only its hints' rects, and keep its window up while hidden. It changes the overlay and leaves a window up over full-screen apps. Not tried.
  - Count them as changes, but not toward a tile's being hot or its repeats' wait. Every change is still seen.
- **Decision:** the third. Frames from the show until the frame `hide_margin` after the hide (`Hold`, `crates/hootkey-engine/src/vision.rs`) go to `TileCache::frame_under_hints` (`crates/hootkey-tilecache/src/cache.rs`):
  - their tiles are dirty, as with any frame, and settle 150 ms after them;
  - they aren't counted among the monitor's frames or a tile's changes for the hot test, and a hot tile cools from its newest change outside them;
  - a read that then finds a tile's pixels unchanged isn't a repeat;
  - a tile changed only in them is read a second after its last background read, not after a repeating tile's wait of up to 16 s.
  - **The log:** `invokes.jsonl` and the report say why the tiles wanted at the hotkey weren't clean, each by the first reason that held: capture had stopped (`wanted_blind`), changed only under our hints (`wanted_ours`), hot (`wanted_hot`), changed in the last 150 ms (`wanted_unsettled`), waiting to be read again (`wanted_waiting`), or due (`wanted_due`). Counts only.

  Accepted by the user on 2026-12-04.
- **Measurements:** `measure-run.ps1 -PerCase 10` and `check-run.ps1 -Check canvas`, in two hands-off runs on 2026-12-04 that you approved, against D-046's runs with its fix (251fc58, 2026-12-03). The first run's build (d0e9e67) didn't cool hot tiles from their own changes yet; the second's (e9d96da) did.

  | | D-046 | First build | Second build |
  | --- | --- | --- | --- |
  | Canvas: buttons clicked on displays 1, 5 and 6 | 95, 100, 100 | 95, 100, 100 | 95, 100, 100 |
  | Canvas: tiles wanted (n = 300) | 6,894 | 2,790 | 1,072 |
  | Canvas: invokes with tiles late | 136 | 31 | 21 |
  | Canvas: hashed nothing, a read not back | 3, 4 | 0, 0 | 2, 1 |
  | Measure run: tiles wanted (n = 90) | 1,960 | 2,838 | 1,467 |
  | Measure run: invokes with tiles late | 30 | 39 | 24 |
  | Measure run: hashed nothing, a read not back | 1, 4 | 0, 0 | 6, 0 |
  | Measure run: t2 at p50 and p95, ms | 27.4, 51.6 | 22.5, 33.7 | 22.9, 39.7 |

  - **D-046's two effects are gone** in the canvas check. Display 6 had wanted 84 tiles at about every fourth hotkey: with the second build it wanted 4 in all, at 2 of its 100. Display 5 had wanted 39–58 at every other hotkey: it wanted any at 18 of 100.
  - **The first build kept hot tiles hot.** Tiles made hot as the measure run's Explorer window opened stayed hot while our hints came about a second apart, since our frames moved the change they cool from. Display 5 wanted 73–77 tiles at each of 9 hotkeys. The second build cools them from their own changes.
  - **Why tiles were wanted, with the second build:** in the measure run, none of the 1,467 had changed only under our hints. 885 were waiting to be read again, 282 had just changed, 228 were hot and 72 were due. In the canvas check, 421 of the 1,072 had changed only under our hints, 318 of them at the 8 hotkeys on display 1 (150%) that wanted all its 40 tiles.
  - **The background reads more** while hotkeys come, since it reads what our hints dirtied after each one. In the canvas check it read 5,500–11,100 tiles a minute, against 4,000–6,700, in 2.0–2.7 s of the worker's time a minute, against 1.4–1.8 s. Without a hotkey there is no such frame.
  - **6 hotkeys hashed nothing in the measure run,** all on display 1 in Edge, within 8 s. In 3 the worker started after the deadline, busy in a read, as in D-046's runs. In 3 it started within 1.6 ms and planned no read: not even one tile fitted in the time left. So the cost it had learned for a read on display 1 was likely over 7 ms then. That minute, the background spent 2.2 s on tiles, against 0.8–1.0 s in the others.
- **Not measured:** daily use with this build; idle, where nothing changes without a hotkey; whether the learned cost was what stopped those 3 reads; the measure run against D-046's on the same screen, as the window in front wasn't the same.

## D-048 · 2026-12-03 · A second, signed build with `uiAccess`, beside the default one

- **Context:** in daily use, Windows' own popups and the taskbar's previews get no usable hints, and elevated apps get no hotkey.
  - M1 found why for popups. `EnumWindows` leaves their windows out, and they sit in z-order bands above the overlay's (M1.md, Risks).
  - `uiAccess` is the known fix. M1 and M2 left it out because it needs code signing (PLAN.md; BRIEF.md says to plan for it).
- **Options:**
  - **A:** no `uiAccess`, as now.
  - **B:** `uiAccess` in the one build. Then an unsigned build doesn't start at all: `ShellExecute` refuses it (0x8007202B), and `CreateProcess` gives error 740. Every build, dev builds included, would need signing and an administrator's copy into Program Files.
  - **C:** a second build from the same code, with `uiAccess` in its manifest, signed, and copied by you into Program Files. The default build stays as it is.
- **Measurements:** Spike K ([K-uiaccess.md](spikes/K-uiaccess.md)), 7 runs on 2026-12-03, 4 of them by hand. The overlay was a marker grid with Hootkey's window styles. A marker read back from the screen means the overlay is above that point.
  - **With `uiAccess`, the overlay is in band 2, above every popup tried:**

    | Popup | Without `uiAccess` | With it |
    | --- | --- | --- |
    | Notification | 0 of 432 markers seen | 432 of 432 |
    | Start | 0 of 168 inside its items | 2,640 of 2,640 |
    | Search | 0 of 588, twice | 588 of 588, twice |
    | Quick settings | 0 of 23 inside its items | 49,896 of 49,896, over 400 s |
    | Notification centre | 0 of 87 inside its items | 87 of 87 inside its items |

  - **Elevated windows:**
    - Task Manager was in front, elevated. The hook saw 2 of 2 typed Caps Lock presses. Without `uiAccess`, it counted no key at all over Task Manager (n = 1).
    - The walk found 45 and 54 items, in 1.2–1.9 s.
    - 742 of 743 markers inside the items were seen.
  - **Finding popups:**
    - With `uiAccess`, `EnumWindows` returns every top-level window (715–724, n = 9). Without it, it left out 73 to 77 of 709 to 722 (n = 9).
    - Hootkey's walk finds each popup's items from either build: Start 35, Search 32, quick settings 17, a notification 5, the notification centre 90.
  - **The taskbar preview:**
    - It is below the `uiAccess` overlay. Its thumbnails hid 21 to 26 of 880 markers from the plain build (5 samples), and never one from the probe (15 samples). You saw the same by eye.
    - While a thumbnail is hovered, every marker on the monitor goes, with or without `uiAccess` (8 samples). Peek is the likely cause.
    - Accessibility has no thumbnails. The preview's tree had 2 to 12 elements, and at most 1 item (n = 7).
  - **The lock screen:** the overlay looks drawn over it (2 accidental locks; every marker read back). The hook counted 4 keys typed there.
  - **It runs at High integrity,** not elevated, and only when started with `ShellExecute` from Program Files. Medium processes can't post to it or stop it. `hootkey quit`, as it is, fails with 0x80070005. Once `ChangeWindowMessageFilterEx` lets the message through, it works (306 ms, n = 1).
  - **No tray click reached either build,** so the tray is unknown.
- **Decision:** C.
  - **What the build adds:**
    1. Hide the hints and ignore the hotkey while the session is locked.
    2. Let the quit message through with `ChangeWindowMessageFilterEx`, and the tray's too. First check that a tray click arrives at all.
  - **Signing works like the spike's, and like D-029 on the Mac:**
    - A self-signed code-signing certificate, made on the host. Its key is non-exportable in your certificate store and is used there with `Set-AuthenticodeSignature`.
    - You trust the certificate in `LocalMachine\Root` once, as an administrator. After that, Windows trusts whatever its key signs.
    - You copy each signed build into Program Files as an administrator.
  - **The taskbar preview needs work of its own.** `uiAccess` draws above it, but accessibility gives no thumbnails, so only vision could hint them.

  Accepted by the user on 2026-12-03.
- **Not measured:** vision on the preview; the tray click; the default build's walk over an elevated window; the lock screen on purpose; starting from the Run key, the Startup folder or Task Scheduler; Hootkey's DirectComposition overlay in band 2; other monitors, apps and Windows versions; idle cost. The spike's report lists them.
- **Built on 2026-12-10,** after you found no hints on Lenovo System Update. Its `Tvsukernel.exe` asks for `requireAdministrator`.
  - **With the held build:** `invokes.jsonl` had no invoke with it in front, ever. Every walk of its two windows found 0 clickable, in 1–82 ms. This answers "the default build's walk over an elevated window" above.
  - **How it is built:**
    - With `HOOTKEY_UIACCESS=1`, `build.rs` embeds the default manifest with `uiAccess="true"`. CI and tests never set it.
    - `scripts/win-uiaccess.ps1` builds it in `target\uiaccess` and signs it. The certificate is "CN=Hootkey local signing", made in your `CurrentUser\My` with a non-exportable RSA 3072 key. It lasts 5 years, and signing uses no timestamp. It says it isn't a CA (`CA=0`, critical), so it can't sign other certificates. The script reuses only such a certificate, and the install script trusts no other.
    - As administrator, `scripts/win-uiaccess-install.ps1` trusts the certificate in `LocalMachine\Root` and copies the build to `C:\Program Files\Hootkey\`.
      - It reads the certificate once, and trusts that copy, not the file.
      - It checks the build's signature on a copy inside the install folder, where only administrators can change it, before moving it into place.
      - A failed run leaves the old build as it was, and takes out a root it added. The new build takes the old one's place by renames alone. `Move-Item -Force` deletes the old file first, and keeps it deleted if the move then fails, as it did here with the new file held open.
      - If a failed run left the old build only as `hootkey.exe.old`, the next run puts it back before anything else, so it is back even if that run stops early: with no build to install, or at the certificate's question.
      - The script asks a Hootkey running from the install folder to quit itself: it posts `quit`'s message (`WM_APP + 2`) to Hootkey's window, if that window is in its session and belongs to the installed exe. It runs no Hootkey. Run as administrator, any exe signed by the local key would get more than the `uiAccess` this decision grants it, and any program running as you can sign with that key. A Hootkey in another user's session, or one that doesn't quit in 10 s, is stopped.
      - One install runs at a time (a mutex, `Global\Hootkey.UiAccessInstall`). Two would share the copy and the backup, so one run could put in place a copy the other checked.
      - CodeRabbit found these: the certificate and the build were read again after they were checked; `Move-Item -Force` could lose the old build, a retry could delete the backup, or stop before putting it back; the quit could reach the wrong session or fail to start, and sent from the new copy, ran it as administrator; two runs at once could mix their copies; a reused certificate wasn't checked for `CA=0`, and the install script would have trusted a CA.
  - **The macOS release certificate can't sign it.** rcodesign's certificate has two Apple extensions marked critical, which Windows doesn't know, so its chain fails with `HasNotSupportedCriticalExtension`. Built in memory with itself as the only trusted root, Spike K's certificate and the new one had no errors.
  - **What the build adds, as decided:**
    - Above medium integrity, `ChangeWindowMessageFilterEx` lets two messages through: `hootkey quit`'s, and tray-icon's click message (6002). tray-icon already lets `TaskbarCreated` through.
    - Nothing runs while the session is locked, in either build. A lock stops hints as a pause does, and an unlock starts them again, as after a display change.
      - Hootkey registers for the lock's notifications before hints first start, then reads whether the session is locked now (`WTSSessionInfoEx`). So it never starts on a locked session.
      - Windows can refuse the registration early at sign-in, before Remote Desktop Services is up. Then Hootkey tries again each second, and reads the lock state each second until it works. The read can also find the state unknown. Hootkey goes on reading it each second until a read or a reported change gives it, so an unlock missed before the registration can't leave hints off. Until then, a session never seen locked is taken as unlocked.
      - A lock reported while the app is busy, such as with the tray menu open, is applied before the key presses that came in meanwhile, or at the next second's tick. Hints have stopped by then, so those presses are dropped, and none shows hints on the lock screen. CodeRabbit found that they could.
      - Stopping hints also drops the key presses the stopped hook sent that weren't handled yet, so none reaches the hints started after an unlock, a pause or a display change. CodeRabbit raised it.
  - **Checked, with the installed build (n = 1 each):**
    - It ran at High integrity, with `uiAccess`.
    - **With System Update in front:** 3 invokes, at 4.9–7.9 ms to t1. Both clicks were on accessibility hints, and both landed in System Update's windows. Its walks found 8 and 4 clickable, in 60 and 28 ms.
    - **A second Hootkey quits:** the default build, started beside it, quit. The single-instance mutex opens from medium as "already exists".
    - **Its files stay writable:** the `run.json` it wrote from scratch has no integrity label, so medium programs can still write it.
    - **With the lock fixes, reinstalled:**
      - At start it logged `watching the session's lock locked=Some(false) failed_tries=0`, then started hints.
      - **A lock and unlock:** the lock was noticed 0.1 s after screen capture lost access, and hints stopped. Hints were ready again 0.82 s after the unlock.
      - **`hootkey quit` from a normal PowerShell,** with the installed exe, quit it. That doesn't check the message filter, though. Windows refuses to start a `uiAccess` exe from a normal process with `CreateProcess` (740), and PowerShell then starts it through `ShellExecute`. So the quit command itself ran with `uiAccess`.
      - **A quit sent from medium:** the default build's `hootkey quit`, run from a shell at medium integrity (S-1-16-8192), exited 0. Hootkey logged "asked by `hootkey quit`" 0.12 s later and quit. So the message filter lets it through.
      - **The tray:** a right-click on its icon opened the menu. Explorer sends those clicks from medium, so that filter works too.
  - **Not checked:** other elevated apps and Windows' popups with this build; idle cost.

## D-047 · 2026-12-03 · A pane with no action is a gap, and a page's elements are cut to the page

- **Context:** trying Bambu Studio on 2026-12-03 (D-027's done check), you found no hints on the top bar of the Prepare tab, and none on the update dialog's buttons.
  - **Hootkey's own walk** (Spike F's corpus, 2026-11-27, at 100% and 150%) reports Bambu Studio's title bar as one pane (2560 × 31 px at 100%), each of its 6 tabs as a pane (136 × 36), and Slice and Print as panes (24 × 24 and 109 × 24). None has an action.
  - **Rule C counts a small element with nothing inside as known** (D-027). These have no action, so accessibility gives them no hint, and they are known, so vision doesn't look there. D-027's table counted the tab bar in Bambu Studio's gap. Under C, and A, it was known.
  - **The update dialog's three buttons are panes too.** A paragraph of the dialog's release-notes page lies over them as well. Accessibility reports it 116 px tall, where the page shows only its top 81 px, so it runs 35 px past the page's edge. Text of any size is known, so the buttons would stay known without the panes. Today's version of the dialog has the same layout (a walk with .NET's UI Automation client on 2026-12-03; no names were read).
- **Options:**
  - C, as it is.
  - **D:** C, less a small leaf of no kind accessibility names (a pane, group, custom element, separator and the like) that has no action. And an element that starts inside a page (a Document) is cut to the page.
  - Give such panes an accessibility hint instead. Not tried: a pane with no action can be anything, and vision puts its box on what is drawn.
- **The page to cut to is the largest Document the element starts in.** With the smallest, Slack's window opened 7 points more gap on its monitor, for 1 hint. Slack marks each message as a document, and the messages touch: a message that starts on the last row of the one above was cut to 1 px. A frame inside a page is cut to the page, not to the frame.
- **Measurements:** `hootkey-bench run` on Spike F's corpus (3 runs, 9 monitor images, the windows of D-027's table), one round each, with `--rule c-text` and `--rule d-named`. The new `--rule` option makes the gaps with another rule, to compare.

  | App | Windows | Gap under C | Gap under D | Vision hints under C | Under D |
  | --- | --- | --- | --- | --- | --- |
  | Bambu Studio | 3 | 83.1% | 91.6% | 182 | 272 |
  | Chrome | 2 | 40.7% | 44.1% | 10 | 10 |
  | File Explorer | 10 | 61.2% | 61.6% | 11 | 11 |
  | Fusion 360 | 3 | 70.9% | 70.9% | 35 | 35 |
  | Outlook | 1 | 13.6% | 14.2% | 5 | 5 |
  | Slack | 1 | 12.8% | 12.8% | 1 | 1 |
  | VS Code | 1 | 6.2% | 6.2% | 1 | 1 |

  - Gap is a share of each window's visible area, from the corpus's boxes. Under C it matches D-027's table.
  - **Only Bambu Studio gets new hints.** Chrome's new gap is mostly 36 separators, and vision finds nothing in it. The update dialog's gap goes from 39.3% to 49.8%.
  - **The corpus's targets are found as before** (1,108 of 1,553), since vision runs the same. The committed fixtures and their golden files don't change.
- **Bambu Studio's 90 new hints, looked at by eye** in the bench's pictures, which stay in the git-ignored corpus (2 images of the main window, at 100% and 150%, and the update dialog):
  - **73 are on a control that had no hint before:**
    - the 6 tabs and the home button;
    - the title bar's menu, save, undo, redo, calibration, restore and close buttons;
    - Slice and Print;
    - the settings panel's lists (printer, bed, nozzle, the 4 filaments, the process) and its 5 tabs;
    - Sync info, Purging volumes and 2 spin arrows;
    - the dialog's Download, Skip this Version and Cancel.
  - **9 are a second hint on one of those,** such as a tab's icon and its word.
  - **8 are on something that doesn't click:** 5 settings section headers, the window's title twice, and the dialog's title.
  - **Against step 3's look at C's 182 hints** (73 on a control, 100 on nothing, 9 unclear; PLAN.md, step 3), Bambu Studio now has 155 of 272 hints on a control, 108 on nothing and 9 unclear. That's 0.7 wrong hints per right one, from 1.4. This assumes step 3's look still holds for the same 182.
  - **Still no hint on the window's minimise button,** in either image.
- **Decision:** D. Hootkey's `known` (`crates/hootkey-a11y/src/known.rs`) uses it, and the bench's chosen rule is D, with C kept to compare. The corpus's old annotations get D's key when loaded, exactly, from C's key, the kind and whether the element is clickable. The bench cuts them to their page in its gap masks, as `known` does.

  Accepted by the user on 2026-12-03, after trying this build in Bambu Studio: 5 actions in it, all on vision hints (`docs/PLAN.md`, step 9).
- **Not measured:**
  - Bambu Studio past that minute of use, and which controls were clicked, since the log keeps no names;
  - Bambu Studio's Preview and Device tabs, and its other dialogs;
  - other apps that draw their own controls;
  - what the cut costs per walk. It's one pass over the pages per element; the leaf test is already a pass over the elements.
- **Not changed:** accessibility's own hints on a page element scrolled partly out of the page still go to the element's centre, which can be outside the page.

## D-046 · 2026-12-02 · At the hotkey, vision reads only the nearest tiles that fit, in chunks

- **Context:** D-042 reads every wanted tile in one read, and a read can't be stopped. In step 9's runs (PLAN.md, step 9; n = 429 invokes), 69 of the 80 invokes that wanted 40 tiles or more had late tiles, and in 61 of them the read hadn't come back by 10 ms, so nothing was hashed. D-042's first option, reading only the tiles nearest the cursor that fit, was approved by you on 2026-12-02. What a read costs, from the local invoke log (2,991 invokes, 458 of them refreshes on the three monitors: step 8's and step 9's runs and daily use; only reads that came back are in it):
  - **A read of less than ¾ of the screen follows a line,** about 1 ms plus 0.1–0.2 ms a tile: 0.82 + 0.174 per tile on display 1 (n = 108 reads), 1.54 + 0.104 on display 5 (n = 25), 0.86 + 0.203 on display 6 (n = 53), in ms. At p90, reads took 0.6–1.5 ms more than their monitor's line.
  - **From ¾ of the screen on, the reader copies the whole image** (D-034), and the time doesn't follow the tiles. On display 5 those reads took 6.6 ms at p50 and 11.5 at p90 (n = 63), and 82 more weren't back in time, so aren't in the log. On display 1: 5.7 and 7.1 (n = 100).
  - **A tile's downscaling, hashing and search** took 0.04 ms at p50 on displays 5 and 6, and 0.45 ms on display 1, at 150%. There the downscale is an area average, not a copy: the bench has it at 419 µs at p95 against 11 µs at 100% (bench/classic-baseline.md). So it isn't the hash.
- **Options,** replayed on the log's costs: each logged refresh 30 times, with read and tile times drawn from its monitor's, against the 10 ms deadline. A replay, not a measurement.

  | Reads, each of the nearest tiles that fit | Tiles done | Nearest 8 done | A read not back | Reads |
  | --- | --- | --- | --- | --- |
  | One read | 29.3 | 92.0% | 4.7% | 0.99 |
  | Reads, each filling the time left | 31.0 | 91.8% | 6.5% | 1.32 |
  | Reads, the first in half the time | 26.4 | 97.4% | 4.5% | 2.08 |

  Invokes that wanted 40 tiles or more (n = 186). Margin 1 ms. For fewer than 40 (n = 272), all three did 7.3–7.8 tiles and the nearest 8 in 97–98%. For the third, a margin of 0, 0.5, 1 and 2 ms left a read not back in 15.1%, 7.7%, 4.5% and 0.6%, for 27.6, 27.4, 26.4 and 22.3 tiles done.
- **Decision:**
  - **Reads in chunks, nearest the cursor first.** Before each read at the hotkey, the worker works out how many of the next tiles it can read, hash and search before the deadline less 1 ms (`read_margin`), and reads only those. The first read plans with half of that time, but takes at least one tile if one fits at all. The next ones take what fits in what is left. When none fit, it stops. The deadline holds for the hashing as before.
  - **Why the first read is smaller:** the hints nearest the cursor get the first labels. In the replay, the nearest 8 tiles were done in 97% of the big invokes instead of 92%, for 3–5 fewer tiles out of the 70–74 that display 5 wants.
  - **What reads and tiles cost is learned per monitor,** from every read and tile the worker does, in the background and at the hotkey. A read's cost is a line through the reads' times against their tile counts, by least squares, each new read counting a tenth against all before it. A tile's is a running mean, the same way. Until reads of different sizes have been timed, the line holds to a starting one: 1.5 ms plus 0.25 ms a tile, and 0.5 ms a tile for hashing and search, on the high side of the log, so the first reads are small.
  - **No read at the hotkey copies the whole image:** a chunk stops short of ¾ of the screen, as the reader's rule has it. Reads that did copy it, in the background, aren't learned from.
  - **Tiles not read stay dirty,** as tiles not hashed do, and give their last result.
  - **A read at the hotkey leaves the background's schedule alone.** It cleans the tile and gives its result like any other. But it doesn't count toward the tile's limit of one background read a second, or as a repeat, which doubles that limit. New pixels still end a tile's repeats. Without this, the checks wanted 3 times the tiles (below).
  - **The log:** each refresh's reads that came back (`reads`), and the tiles in a read that hadn't come back when the engine took the results (`tiles_reading`), in `invokes.jsonl` and the report.

  Accepted by the user on 2026-12-03.
- **Measurements,** `measure-run.ps1 -PerCase 10` on 2026-12-03 with this change's first build (392045a), which didn't have the decision's last bullet yet. 90 invokes, all complete (PLAN.md, step 9, has the table). Against step 9's run (n = 90) and step 8's second (n = 90), which wanted about as many tiles as this one:
  - **Invokes that wanted 40 tiles or more** (n = 38): none hashed nothing, against 8 of 12 and 17 of 42. 35 hashed 8 tiles or more, nearest the cursor first, against 4 and 19. They hashed 58% of the tiles they wanted, against 33% and 39%.
  - **A read not back by 10 ms:** in 3 invokes, against 8 and 16. Each was a second read. The first read came back in all 90.
  - **Display 1, at 150%,** hashed 1–12 of its 40 tiles (n = 8), at 0.45 ms a tile.
  - **Hotkey to screen (t2):** 22.3 ms at p50 and 33.1 at p95, against 21.5 and 36.0.
  - **More tiles were wanted:** 2,607 in all, against 1,075 in step 9's run and 2,914 in step 8's second. So 33 invokes had tiles late, against 9 and 32. The canvas check below wanted 3 times step 9's tiles on the same page, so this is likely this change's own doing, not the screen's.
- **Canvas page,** `check-run.ps1 -Check canvas` on 2026-12-03 with the same build (n = 100 a monitor): **95, 100 and 100 of 100 buttons clicked, as in step 9,** all 295 on vision hints. The 5 misses were on display 1 again. At the hotkey (n = 300):
  - 9 invokes hashed nothing, against 51 in step 9's canvas run. In 10 a read wasn't back by 10 ms, against 51.
  - 37% of the tiles wanted were hashed, against 19%: 7,175 against 1,218.
  - **But 3 times the tiles were wanted:** 19,555 against 6,549, 81 at p50 against 7. So 280 invokes had tiles late, against 132. Display 6 wanted 0 tiles at p50 in step 9's run and 82 in this one, and display 1 wanted 39 against 26.
  - Vision's background read about 3,700 tiles a minute, against 6,400–7,200 in step 9's canvas run. Tiles counted as repeating rose to 199 a minute, against at most 105.
  - Hotkey to compositor (t1): 12.5 ms at p95, against 12.6.
- **Why more tiles were wanted: a loop.** A diagnostic build, the first build plus one log line, logged at each hotkey why each wanted tile hadn't been read in the background. The canvas check on displays 1 and 6, 40 buttons each, on 2026-12-03:
  - No wanted tile was hot or still settling. 2,479 of the 2,547 on display 6, and 1,269 of the 1,275 on display 1, were waiting out the background's limit.
  - Most of them were repeating: 60 tiles at p50 on display 6, and 35 on display 1.
  - **The loop:** the hotkey reads a dirty tile. That read counted toward the tile's limit and, as it found the pixels the tile had, as a repeat. So the background didn't read the tile before the next hotkey, which found it dirty again. In step 9's canvas run, the hotkey hashed no tile on display 6, so the loop couldn't start there.
- **With reads at the hotkey leaving the schedule alone,** the same check, the same day: no tile was repeating at any hotkey. Buttons clicked: 38 and 40 of 40, as without it.

  | Tiles at the hotkey | Step 9's canvas run | Without | With |
  | --- | --- | --- | --- |
  | Display 6: wanted a hotkey, mean | 1.7 | 64 | 36 |
  | Display 6: invokes with tiles late | 2 | 37 | 17 |
  | Display 1: wanted a hotkey, mean | 25 | 32 | 40 |
  | Display 1: invokes with tiles late | 81 | 39 | 39 |

  n = 100 hotkeys a display in step 9's run, 40 in the run without, and 40 and 39 with.
- **Two effects of our hints' frames remain.** Every frame counts as a change, our hints' too, so each hotkey dirties every tile on its display. The background reads them all again after each hotkey. Both effects start by chance, and both last only while hotkeys come less than a second apart:
  - **Display 6 wanted 75 to 84 tiles at every other hotkey** from its third on, and 0 or 2 in between. Those tiles had 1 repeat each, so the background waits 2 s between their reads, and the hotkeys came 1.1 s apart. A read after a frame of the whole screen neither adds a repeat nor clears one. Our hints' hiding is such a frame, at every hotkey, so the 1 repeat stays.
  - **Display 1 was hot from its second hotkey on,** all 40 tiles at each. It had 7 frames in a second then. A hot tile cools after a second with no change, and our hints' frames came more often than that. Hot tiles are read only at the hotkey. In the run without, display 1 never had 7 frames in a second.
- **The full runs with the fix** (251fc58), the same day; PLAN.md, step 9, has both tables:
  - **Canvas page** (n = 100 a monitor): **95, 100 and 100 of 100 buttons clicked,** as before, all 300 actions on vision hints. 6,894 tiles wanted, against 19,555 with the first build and 6,549 in step 9's canvas run. 3,293 hashed (48%), against 37% and 19%. 136 invokes had tiles late, against 280 and 132. 3 hashed nothing, against 9 and 51, and in 4 a read wasn't back by 10 ms, against 10 and 51. Display 5 hashed 70% of its tiles, against 6% in step 9's run. The two effects showed again: display 5 wanted 39–58 tiles at every other hotkey, and display 6 wanted 84 at about every fourth or fifth.
  - **Measure run** (n = 90, all complete): 1,960 tiles wanted, against 2,607 with the first build and 1,075 in step 9's run. Of the 30 invokes that wanted 40 or more, 1 hashed nothing and 28 hashed 8 or more, nearest first: 775 of their 1,867 tiles. A read wasn't back by 10 ms in 4.
  - **t2 was slower:** 27.4 ms at p50 and 51.6 at p95, against 22.3 and 33.1. Vision ended by 10.3 ms in all 90 invokes. The screen had more on it, 938 hints at p50 against 648, and the slow invokes were in the Claude app, where the accessibility snapshot took up to 84 ms. In Explorer and Edge, t2 was 39.1 and 38.5 ms at p95 (n = 30 each), against 31.4 and 33.5.
- **Not measured:** daily use; how far the learned costs were from each read's; how often the two effects above start; how much of the slower t2 was the screen's.
- **Still open:** D-042's other option, not counting our own hints' frames as changes, would cut the tiles wanted, and would end both effects above. Taken up in D-049.

## D-045 · 2026-12-02 · The idle bar counts only minutes that are truly still

- **Context:** the done table's idle bar is "on a screen where nothing changes, over 10 minutes". `idle-run.ps1` counts every one-minute slice without input. Both of step 9's idle runs were over 0.2% of a core by that count: 0.361% (n = 10) and 0.288% (n = 9). In each, one or two minutes cost far more than the rest (PLAN.md, step 9):
  - In the first, Chrome windows that Hootkey doesn't walk raised 1,079 events in a minute, and the worker walked and listed more in that minute and the next. That is accessibility's cost, from M1.
  - In the second, an input opened capture for 60 s while about 20 frames a second came in. That is vision's cost, but the screen wasn't still.
- **Options:**
  - Count every minute without input, as the script does. The bar then fails, and a fix would be needed, such as parking capture sooner when frames come and no hotkey is pressed.
  - Count only the minutes that are truly still. Chosen by the user.
- **Decision:**
  - **A minute counts if** it had no input, capture was parked all through it (Hootkey's log: `vision's power changed`), and it isn't in or right after a burst of other apps' events: more than 100 in a minute in the worker's log line. The minute after a burst is left out too, since the worker's walks run on after one, capped at one per window every 3 s.
  - **Minutes left out are reported apart,** each with its cause from the log: an open capture, or a burst and which app it was from.
  - The 0.05 points that vision may add are judged on the same minutes, by thread counts.
  - The 100 events and the minute after a burst were this step's proposal, accepted by the user. With the minute after the burst counted, the first run would be 0.212% (n = 9), over the bar.
- **Measurements:** on the minutes that count, 0.185% of a core in the first run (n = 8) and 0.177% in the second (n = 8). Under the bar. In those minutes vision's log has no frames and no wakes, and capture is parked.
- **Not measured:** how often minutes like the left-out ones come in daily use; the cost of an open capture with frames coming, other than in this one minute (about a point of a core).

Chosen by the user on 2026-12-02, and the rule's numbers accepted the same day.

## D-044 · 2026-12-02 · The done check's actions are driven and read back by `scripts/check-run.ps1`

- **Context:** M2's done table has a canvas page whose buttons must get a hint that clicks them, and step 9 runs M1's 39-action check again with vision on. M1's driver for those 39 actions was never committed (PLAN.md, step 9).
- **Options:**
  - Judge each action by the cursor alone. That says where the click went, not whether it hit, and on the canvas page accessibility has no boxes to compare with.
  - Read each action back from the app: the page's own events, the selection, the folder, the menu, the tab. Chosen.
- **Decision:**
  - **One script, two checks:** `check-run.ps1 -Check canvas` clicks each of the canvas page's 100 buttons once on each monitor; `-Check actions` does M1's 39 actions: on each monitor, a click, a right click, a double click and a move in Chrome (`elements.html`), File Explorer and VS Code, each in a window and a profile of its own on throwaway files, and one click on the canvas page.
  - **The label:** hints are ranked by distance from the cursor, so with the cursor a few pixels from the target's centre, its hint gets the first label. The driver types A, holding the action's modifier, until the cursor moves or the invoke is logged.
  - **The pages are served on 127.0.0.1** with `check-page.js` added. It posts the page's boxes and what each click, double click and right click hit, by the page's own hit test. Nothing is drawn, and the browser's menu never opens.
  - **A canvas button counts** if the page saw the click land on it. **An action counts** if it did what it should and landed within 1 px of its target's centre, as the app's accessibility reports it, since that is what Hootkey clicks. For Chrome, the difference from where the page drew it is logged apart.
  - **A VS Code file row holds a group with an action of its own,** 8 px in from the left, so D-040 keeps its hint. A landing within 1 px of that group's centre counts, marked as inner.
  - **Privacy:** it records counts, sizes, times and kinds of targets, never titles, names or text, and saves no pixels. It moves and closes only the windows it opened, and removes its folder under `%TEMP%` at the end.

  Accepted by the user on 2026-12-02.
- **Measurements:** step 9's run (PLAN.md, step 9): 295 of 300 canvas buttons, and 39 of 39 actions. Chrome's boxes were up to 2 px off the page's at 150% (n = 4) and 1 px at 100% (n = 8). On the canvas page, clicks went to the centre of vision's box, not the button's: within 1 px of the button's centre in 140 of 200 at 100% and 53 of 95 at 150%, all on the button.

## D-043 · 2026-12-02 · The hotkey opens capture before it is handled; after capture stops, tiles give nothing until read again

- **Context:** step 7 left three things for step 8 (PLAN.md, step 7's outcome):
  - The app switched capture after the engine had handled the hotkey.
  - The power plan parked capture after a minute without input before it looked at the hotkey, and whether the swallowed hotkey counts as input for `GetLastInputInfo` wasn't checked.
  - After a park, making the devices again took 10–61 ms, and the first image came about 10 ms after that.

  A closed stream keeps its device and its last image. A tile's last result can then be of something no longer on screen, and the cache can't tell, because no frames came while capture was closed.
- **Options:**
  - Wait for the first image at the hotkey. That costs 20–70 ms, against a 10 ms budget.
  - Use every tile's last result, as for tiles not done by the deadline. After a full-screen app or a minute away, those may be hints on things that are gone.
  - Use the last results, except where capture was closed since.
- **Decision:**
  - **The app opens capture before the engine handles the hotkey.** The plan's `invoking` now also overrides the park after a minute without input, so the question about `GetLastInputInfo` no longer matters here.
  - **When a monitor's capture closes or parks, its tiles are dirty and blind** (`TileCache::lost`). A blind tile gives nothing until a read of an image put on screen after the stop. Reading the image a closed stream kept doesn't count, and the hotkey doesn't spend its budget hashing it.
  - So **the first hotkey after a park, or after a full-screen app closed capture, has no vision hints on that monitor.** Accessibility's hints are as before. The next hotkey has vision again, once the first image has come and been read.
  - **`vision = "off"`, or the tray's switch, turns vision off at the hotkey too** (`PowerPlan::hotkey`): no refresh and no vision hints. With `"on-demand"` and under battery saver, the hotkey still reads.

  Accepted by the user on 2026-12-02.
- **Not measured:** how often the first hotkey after a park comes before the first image. The measure run opens capture once at its start and keeps it open.

## D-042 · 2026-12-02 · At the hotkey, vision reads the cursor's monitor until 10 ms from the hotkey

- **Context:** the plan's budget (PLAN.md, "Invoke path"): hotkey to engine 0.2 ms; composing 8 ms while the vision worker reads tiles that weren't settled; reading, hashing and searching until 10 ms from the hotkey (`vision_budget_ms`); merge and labels 1 ms. Only the cursor's monitor is read again, nearest the cursor first. At the deadline, tiles not done give their last result. Hints never change once shown.
- **Decision:**
  - **The engine asks first, then composes.** At the hotkey it lists the cursor monitor's tiles that are in the gaps and not clean, nearest the cursor first. Listing them on the engine's thread means what was wanted is known even if the worker never gets to it. Then it wakes the worker and reads accessibility's snapshots.
  - **The worker drops what it is doing.** A background pass stops between monitors and between tiles once the hotkey asks. Tiles it left stay dirty and come due again.
  - **One read for every wanted tile,** then hashing and searching them in order, until the deadline or until the engine has taken what there is. Then it stops. The tiles it didn't get to stay dirty for the background, and nothing is searched while hints are up.
  - **At the deadline the engine takes each monitor's joined results.** Tiles not done give their last result; other monitors give theirs without waiting. If the worker is done sooner, the engine goes on sooner.
  - **An image that may still show our own hints isn't used:** one from before a frame came after the hide, within `hide_timeout` of it.
  - **With the background loop off** (`"on-demand"`, battery saver), gaps are asked after each hotkey's refresh, so the next hotkey reads only gaps.
  - **The merge** is per monitor, on the snapshot's gaps and known areas at the hotkey: `keep_vision` with the plan's starting rules (confidence 0.5, IoU 0.5, 200 per monitor). Only element boxes, not words. A vision hint has role `Other`, its box's confidence, and ranks after accessibility's at the same distance.
  - **The log and report** (`invokes.jsonl`, `hootkey report`): the vision hints and boxes; the tiles wanted, read, hashed, searched and late, with their times; and each action's source. The report adds the share of actions on vision hints per app acted on. No titles, text or pixels.

  Accepted by the user on 2026-12-02.
- **Measurements:** step 8's two measure runs (PLAN.md, step 8), 90 invokes each, the second after the fix below:
  - **Hotkey to vision's end:** 2.3 ms at p50 and 14.7 at p95 in the first run; 5.3 and 10.0 in the second. Merge and labels: 0.8 and 0.6 ms at p95. To the screen: 25.9 ms at p50 and 41.8 at p95 in the first, 24.2 and 35.3 in the second (step 7: 26.5 and 36.0).
  - **The read is the cost.** In the first run, reads of 40 tiles or more took 10.0 ms at p50 and 14.6 at p95 (n = 27, the reads that came back before the engine took the results); fewer took 1.0 and 3.9 (n = 42). All 25 invokes with late tiles wanted 40 or more. In the second, 16 of the 42 reads of 40 tiles or more hadn't come back by the deadline.
  - **The deadline was met late in the first run,** at 10.2–15.0 ms from the hotkey: a timed wait on Windows rounds up to the clock tick. The engine now spins the wait instead. In the second run, 31 of the 32 invokes with late tiles ended at 10.0–10.1 ms; the other came to vision after snapshots of 18.4 ms.
- **Left for step 9:** a read of most of a monitor doesn't fit in 10 ms, and it can't be stopped once started. One option is to read only the tiles nearest the cursor that fit. Another is to stop counting the frames of our own hints as changes, since most of what was read was probably under the last invoke's hints.

## D-041 · 2026-12-02 · Gaps are whole 8 px cells, composed with the snapshot; known areas are exact

- **Context:** the merge needs, per monitor, where accessibility is blind (the gaps) and what it knows (rule C, D-027). The vision worker needs the gaps to pick the tiles it watches. Both are what's visible, in z-order, with covered parts cut away. An exact pixel mask per monitor costs too much at the hotkey.
- **Decision:**
  - **Known areas are worked out per window when it is walked:** rule C's rectangles, from the same flat walk with no extra UI Automation call. One inside another is left out. The code is `hootkey_a11y::known`, which the bench's rules now use too, so rule C has one implementation.
  - **Composing marks cells** of `round(8 × scale)` physical pixels on each monitor. A window's visible pieces mark the cells they cover as shown. Each known rectangle, cut by the windows above it, marks every cell it touches as known. **The gaps are the cells shown and not known,** merged into rectangles. Known areas stay exact rectangles, clipped to each monitor they are on.
  - **A window never walked is all gap.** One whose newest walk failed keeps its last known areas.
  - **In the background,** `gaps()` composes from the worker's last window list, at most once a second, and only after a walk's elements or known areas changed or the list did. It skips the check of each element with `WindowFromPoint`, which only the hotkey's snapshot needs. Its count and time are in the app's minute log line.

  Accepted by the user on 2026-12-02.
- **Cost of cells:** an edge of a gap can be up to one cell (8 logical px) short, next to something known. A box whose click point is in such a cell is dropped.
- **Not done:** an owned dialog's elements come in its owner's walk too (step 3's outcome), so they can make part of the owner look known. Dropping them is left open.

## D-040 · 2026-12-02 · An element inside a list item, tree item or tab without an action of its own gets no hint

- **Context:** M1 gave some elements a second hint over their item's: File Explorer's name field inside its item, and something inside each row of VS Code's file list (docs/plans/M1.md, step 8). The plan for step 8: drop an inner accessibility element that has no action of its own.
- **Options:**
  - Drop any clickable element without an action of its own inside a larger clickable one.
  - Drop such elements only inside things picked from a list: list items, tree items and tabs.
  - Do it in `hootkey-core`'s merge, or per window in `hootkey-a11y`.
- **Decision:**
  - **Inside a list item, tree item or tab, an element without an action of its own gets no hint:** the item's hint is for it. "An action of its own" is the Invoke, Toggle, SelectionItem or ExpandCollapse pattern. An element with one keeps its hint, such as a tab's close button.
  - **Only those items.** A group or pane with a pattern, such as an expander, can hold real fields, and a toolbar's buttons are each their own target.
  - **Per window, in `hootkey_a11y::clickable`,** since "inside" between windows means nothing.
  - The walk now reads the patterns of every element. Before, it skipped them where the control type alone made an element clickable. They were in the cache request already, so this costs no extra call.

  Accepted by the user on 2026-12-02.
- **Measurements:** in step 8's measure run, accessibility's hints fell in all 9 cases, by 5–27%, against step 7's run. With the window in front they went from 832 to 663; with the run's File Explorer window, from 795–982 to 653–761 by monitor. The screen wasn't the same in both runs, so not all of this is the rule.
- **Not measured:** which hints went, app by app. VS Code wasn't in the run.

## D-039 · 2026-12-02 · A tile whose reads keep finding old pixels is read less often, down to once in 16 s

- **Context:** step 6 left the blinking caret to step 7. A caret blinking in a watched tile makes it dirty twice a second. It isn't hot (D-035), so it is read in the background once a second, about 1 ms each (Spike G). That is about 0.1% of a core while it blinks, more than the 0.05 points vision may add on a still screen. The cache already keeps a tile's last four results by hash, so the caret costs reads, not searches.
- **Options:**
  - Read it once a second, as step 6 left it.
  - Make it hot. Hot tiles are read only at the hotkey, but the floor of 7 changes a second is there so that one change on a quiet monitor isn't "most frames".
  - Read it less often while its reads keep finding pixels it held before.
- **Decision:**
  - **Each background read that finds pixels the tile held before doubles the time to its next background read,** from 1 s up to 16 s (`Params::repeat_max`). A read with new pixels ends it. A caret blinking in a tile then costs one read in 16 s, about 0.006% of a core, by Spike G's 1 ms a read.
  - **At the hotkey nothing changes:** every tile that isn't clean is read, repeating or not. In the background, a real change in a repeating tile is seen up to 16 s late.
  - **A frame of the whole screen doesn't count.** The first image after capture opens is all dirty (D-036). A read that then finds the pixels the tile last had isn't a repeat: nothing changed there. Without this, every opening after a park (D-037) would have made every still tile repeating.
  - **Our own hints count.** The tiles under them are read again after the hide and find their old pixels, so they back off too. In the measure run (D-037), 90–122 tiles were repeating at a time.

  Accepted by the user on 2026-12-02.
- **Not measured:** the cost of a real caret, in cycles. The backoff has unit tests (`a_tile_repeats_until_its_pixels_are_new`, `opening_capture_again_does_not_make_still_tiles_repeat`), and the idle run counted 35–69 repeating tiles, but no run had a caret blinking in view.

## D-038 · 2026-12-02 · Capture closes 2 s into a full-screen app, device kept; the shell's own windows are never full-screen apps

- **Context:** M1 suspends the overlay on a monitor whose window in front covers it (D-011), and the plan closes capture there too. M1's rule also counted Alt-Tab and Task View as full-screen apps (PLAN.md). Closing capture for those would leave every tile dirty after each Alt-Tab, since the first image after opening is all dirty (D-036).
- **Measurements:** M1's logs from 2026-11-16 to today have 397 full-screen spells, each a start and an end. 232 lasted under 2 s, 86 lasted 2–10 s, and 79 lasted 10 s or more. The log doesn't say which window it was. The check runs once a second and at each change of window in front, so the times are good to about a second.
- **Options:**
  - Capture: keep it open under full-screen apps, close it at once, or close it after a while.
  - The shell's windows: leave them out by window class, by executable, or both.
- **Decision:**
  - **The shell's own windows never count as full-screen apps,** for the overlay's suspension too:
    - the desktop (`Progman`, `WorkerW`)
    - the taskbars (`Shell_TrayWnd`, `Shell_SecondaryTrayWnd`)
    - our overlay (`HootkeyOverlay`)
    - Alt-Tab and Task View (`XamlExplorerHostIslandWindow`, `ForegroundStaging`, `MultitaskingViewFrame`, `TaskSwitcherWnd`)

    Any window of explorer.exe doesn't count either, so a File Explorer window made full-screen with F11 no longer suspends the overlay.
  - **Capture closes on that monitor once a full-screen app has been in front for 2 s** (`power::FULLSCREEN_AFTER`). It keeps the device. By M1's log, that leaves out more than half of the spells. The overlay's suspension stays immediate.
  - **From the hotkey until the hints go, capture is open there again.** The first image comes 9–16 ms after opening (D-036). In step 7 the app switches capture after the hotkey has been handled, so the invoke path doesn't wait for it, and reads nothing yet. Step 8 moves it before.

  Accepted by the user on 2026-12-02.
- **Not measured:** none of this was tried with a real Alt-Tab, Task View or full-screen app, since that needs input. Whether the class list is complete isn't known. Whether an open duplication costs a full-screen app its independent flip is still open (D-011, D-034).

## D-037 · 2026-12-02 · Capture parks after a minute without input; the rest of the power table is as planned

- **Context:** step 7 (PLAN.md, "Background loop and power"). The bar: on a still screen over 10 minutes, at most 0.2% of a core for all of Hootkey, and at most 0.05 points more with vision on than off. Step 1's baseline was 0.172%, which left vision 0.028 points. An open capture keeps a device per monitor (D-034), and NVIDIA's driver adds threads to each device that wake about 65 times a second.
- **Options:**
  - Keep capture open while vision is on, and pay for the devices.
  - Let the devices go once the screen is still and there was no input for a minute, as D-034 suggested.
  - Let them go after a minute without input, whatever the screen does.
- **Why not "still":** the taskbar's clock, shown on every monitor here, changes every minute, so no monitor is ever still for a minute. That follows from how the clock is drawn, not from a run. The first version of this step waited for both, and was changed before any run.
- **Measurements:**
  - **Idle run,** `idle-run.ps1 -Minutes 10`, 2026-12-02 12:00–12:11. The everyday build, with vision on, on the three monitors:
    - 9 of the 10 slices had no input. Over those 540 s it read **0.218% of a core, over the bar**.
    - By slice: 0.219, 0.176, 0.160, one with input, 0.285, 0.151, 0.154, 0.157, 0.436 and 0.222.
    - Capture parked 21 s after the start, before the first slice. It stayed parked except for 60 s after an input at 12:04:34.
  - **What the costly slices were,** from the app's log:
    - **First, 0.219:** the accessibility worker walked Claude's window 34 times, for 3.6 s. Claude was posting its last message as the run started. Not vision.
    - **Fifth, 0.285:** capture was open for 49 s of it after the input, with its devices made again. That is what an open capture costs: about 0.13 points over the quiet slices. It's one slice, and the screen wasn't still in it: 39 frames came in the first 30 s capture was open.
    - **Ninth and tenth, 0.436 and 0.222:** File Explorer raised about 200 events in a minute, and was walked 6 times for 0.75 s. Not vision: capture was parked, and vision read nothing.
  - **The quiet slices, parked: 0.151–0.176% (n = 5).** Step 1's baseline was 0.14–0.18% by slice. NVIDIA's driver threads took 0.085% over the run, against 0.097% then: the overlay's two, as before.
  - **Parked, vision costs about nothing.** In a 30 s sample after the run, vision's thread used 0 cycles, and each capture thread 22,000–32,000 cycles, under 0.001% of a core. Vision's log line had 0 frames, wakes and reads in each parked minute.
  - **Opening after a park:** the devices were made again in 10, 32 and 61 ms, by monitor (n = 1 each). Spike G had about 110 ms for a new NVIDIA device. Input is checked once a second, so capture opens up to a second after the input, plus that.
  - **Latency, `measure-run.ps1 -PerCase 10`,** 2026-12-02 12:14. 90 invokes, 832 hints at p50 (982 at most). All 90 got their t2, and no snapshot was incomplete. `--measure` keeps capture open, and the background loop ran, as it does every day. Against step 5's run the same morning (D-036), with 694 hints at p50:

    | | step 5, p50 / p95 / max | step 7, p50 / p95 / max |
    | --- | --- | --- |
    | Hotkey to screen (t2) | 20.4 / 29.8 / 48.9 ms | 26.5 / 36.0 / 46.1 ms |
    | Hotkey to compositor (t1) | 6.6 / 9.1 / 36.4 ms | 9.1 / 14.9 / 27.7 ms |
    | Snapshot | 3.9 / 5.8 / 31.6 ms | 6.1 / 11.4 / 25.4 ms |
    | of which, listing windows | 0.6 / 1.6 / 2.8 ms | 1.1 / 2.7 / 8.8 ms |
    | of which, composing | 3.2 / 4.9 / 28.7 ms | 4.8 / 8.4 / 12.9 ms |

    - **p95 to the screen is 36.0 ms,** under the 100 ms bar and the 50 ms aim, but 6.2 ms later than step 5's.
    - **The loop was busy all through.** Each minute it made 95–97 passes and 136–163 reads, of 3,900–6,000 tiles, and searched 350–470 of them. Its reads took 0.8–1.0 s a minute, on the overlay's device, and its tile work 0.4–0.9 s. Each invoke dirties the tiles under the hints, and they're read again 150 ms after the hide.
    - **Not all of it is the loop.** Listing windows, which vision doesn't touch, took twice as long too. There were 20% more hints, and other windows were open. One run each can't say how much is the loop. A run on this build with `vision = "on-demand"` would split it.
- **Decision:**
  - **Capture parks after 60 s without input,** on every monitor (`power::IDLE`). Parked means the capture devices are let go, and NVIDIA's threads with them. On a still screen with no input, vision then costs nothing measurable after the first minute. While capture is open it costs about 0.13 points (one slice), more than the 0.05 allowed. So vision stays within its 0.05 points because capture parks, not because an open capture is cheap. The run as a whole read over the bar because of other apps' events and that one open minute.
  - **The rest of the table is as planned** (`hootkey_engine::power`):
    - **Battery saver** stops the background loop. It comes as an event (`RegisterPowerSettingNotification` with `GUID_POWER_SAVING_STATUS`), not polled.
    - **`vision`** in the config is `"on"`, `"on-demand"` or `"off"`. Anything else gets a note, and `"on"` is used.
    - **The tray's "Pause vision"** means `"off"` until it is turned on again, and isn't saved. It is greyed out while the config says `"off"`.
    - **A lock or a UAC prompt** needs nothing of its own. Capture loses access and tries again by itself (D-036), and with no input it parks after a minute.
  - **The loop** is one worker thread, below normal priority:
    - It sleeps until the next tile is due.
    - It reads a monitor's due tiles in one read.
    - Its passes start at least 250 ms apart.
    - It holds back on every monitor from a show until a frame at least 20 ms after the hide, or 250 ms without one.
    - It asks accessibility for gaps at most once a second, through a new `AccessibilityProvider::gaps(monitor)`. On Windows that returns "no gaps known" until step 8, so every tile is watched.
  - **One capture thread per monitor** feeds both the loop and `--measure`'s marker.
  - **Latency: no change now.** Step 8 changes the invoke path anyway; the run with `"on-demand"` belongs there or in step 9.

  Accepted by the user on 2026-12-02.
- **Not measured:**
  - **An open capture on a really still screen.** The fifth slice followed an input, and frames came in it.
  - **A real lock, UAC prompt, battery saver switch, or click on "Pause vision".** Each needs input or a change of power settings. The config and the power table have unit tests, and the log showed `vision started mode=On`.
  - **A hotkey right after a park.** The hook swallows the hotkey, and whether it still counts as input for `GetLastInputInfo` wasn't checked. If it doesn't, capture stays parked through the invoke, since the plan parks on no input before it looks at the hotkey. Nothing reads at the hotkey until step 8.

## D-036 · 2026-12-02 · Tiles are read on the overlay's device; `--measure` reads capture's frames

- **Context:** D-034 left step 5 one question: do reads on the overlay's device and the overlay's drawing get in each other's way? If they did, the reader would get a device per GPU, and so one more waking driver thread on NVIDIA. Step 5 built the backend in `hootkey-capture` and moved `--measure` onto it.
- **Options:** reads on the overlay's device for each monitor; reads on a device per GPU of their own.
- **What sharing takes:** the overlay's Direct2D factory is multithreaded and its device has Direct3D 11's multithread protection on. A reader holds Direct2D's lock while it queues its copy and while it maps, and the overlay holds it around `Present` too. The capture thread takes only the keyed mutex, and a reader always takes Direct2D's lock first, so they can't deadlock.
- **Measurements:** `overlay_reads check`, 2026-12-02, the three monitors, hands-off, 315 s. Each monitor had 3 rounds in shuffled order, and each round 4 cases of 20 shows with 800 hints:
  - **base:** the overlay as it is today, no reads
  - **mt:** the overlay made readable, no reads
  - **shared:** whole-frame reads back to back on the overlay's device, one right after another, about 340 a second on NVIDIA and 240 on Intel
  - **own:** the same reads on a new device of their own on that GPU

  Shows came 150–350 ms apart, and each stayed up 100 ms after its t2.

  Difference from base, all monitors, n = 180 shows per case, ms with the 95% bootstrap interval:

  | | t1, p50 | t1, p95 | t2, p50 | t2, p95 |
  | --- | --- | --- | --- | --- |
  | mt | +0.23 (-0.02 to +0.50) | +0.45 (-0.95 to +1.55) | +0.84 (+0.09 to +1.83) | +1.52 (-1.38 to +2.85) |
  | shared | +1.26 (+1.01 to +1.52) | +1.15 (-0.08 to +1.85) | +0.32 (-0.34 to +1.18) | +0.03 (-2.81 to +1.60) |
  | own | -0.30 (-0.53 to -0.01) | +0.55 (-0.83 to +2.00) | -0.20 (-1.03 to +0.42) | -0.15 (-3.06 to +1.29) |

  Base itself: t1 3.6–4.7 ms and t2 10.4–13.0 ms at p50, by monitor. All 720 shows got their t2.
  - **Shared reads delay the hand-off to the compositor (t1) by about 1.3 ms at p50.** It came in all 9 monitor-rounds, +0.7 to +1.8 ms. The same reads on a device of their own, on the same GPU, didn't do it. So it's the wait for the lock, not the GPU.
  - **It doesn't reach the screen:** t2 didn't change measurably. A frame is 16.7 ms here, so 1.3 ms mostly lands in the same frame.
  - mt's t2 at p50 is 0.84 ms above base, with an interval just above zero. shared, which is readable too, is +0.32 ms. I read it as noise. Not checked further.
  - **Drawing doesn't slow reads:** the whole frame took 2.6–2.7 ms at p50 on NVIDIA either way, and 3.7 ms (shared) and 4.1 ms (own) on Intel. Reads within 50 ms of a show were 0.1–0.2 ms slower at p50; on Intel their p95 was 7.3 ms, against 5.4 ms for all reads. None of 41,851 reads failed.
  - **Opening with the device kept,** 10 times per monitor: the first image came 9.0–10.9 ms after opening at p50, 15.7 ms at most. All 30 were all dirty. Spike G had 8–9 ms and 15.6 ms.
  - **`--measure` on the backend,** `measure-run.ps1 -PerCase 10` the same day: 90 invokes, 694 hints at p50 (854 at most). All 90 got their t2, and no snapshot was incomplete. To the screen (t2) 20.4 / 29.8 / 48.9 ms (p50 / p95 / max), to the compositor (t1) 6.6 / 9.1 / 36.4 ms. Step 1's run, on D-020's duplication, had 18.9 / 31.6 / 71.5 ms and t1 6.1 / 9.6 ms (p50 / p95). That's one run each, on different days with different hint counts, so it says only that nothing got clearly worse. This run reads the marker on the overlay's device, so it also exercises shared reads: one 4 × 4 patch per show.
- **Decision:**
  - **Tiles are read on the overlay's device** (`READ_ON_OVERLAY` in the app). Even with reads back to back, the overlay's hand-off waited 1.3 ms more, and the screen didn't show it. Real reads come far less often: at the hotkey before the hints are drawn, and in the background as tiles settle. A device per GPU would add a waking driver thread on NVIDIA, about 0.03 points, which the idle bar can't spare. The switch stays, in case step 9's runs say otherwise. Without an overlay device for a monitor, a reader gets a device per GPU of its own.
  - **`--measure` reads its marker from capture's frames,** on the capture thread right after the frame that touched it. This replaces D-020's duplication of its own, and its 14 `unsafe` blocks went with it.
  - **Capture has `unsafe` now** (D-017), in `win/d3d.rs` alone: 33 blocks, nearly all one call each. The rest of the crate has none, the shadow's logic and the reader included. The check's example has one, to keep the display on.
  - **Frames report only what changed,** with move rects at both ends, as the plan's Capture section has it. This replaces D-007's "keeps reporting move rects".

  Accepted by the user on 2026-12-02.
- **Not measured:**
  - **The idle cost.** So far capture starts only with `--measure`, so the everyday build has no new devices; that is by the code, not measured. With `--measure`, capture adds a device per monitor. The idle bar is step 7's.
  - Reads of 1 or 16 tiles against drawing. Only the whole frame was tried, since it holds the lock longest.
  - Reads while the GPU is busy with something else, such as a game or a video.
  - Getting access back after a lock screen, a UAC prompt or a desktop switch. The retry schedule is unit tested, but a real loss of access wasn't part of any run.
  - Closing capture while a full-screen app is in front. The switch is there, and step 7 drives it.

## D-035 · 2026-12-01 · Tiles stay 256 px with 32 px overlap; a tile is hot from 7 changes in a second

- **Context:** M2's step 6, the tile cache (PLAN.md, "Tiles"). Step 3 left the tile size to this step: on the corpus, 320 px tiles with 32 px overlap did a little better than 256 / 32 ([classic-baseline.md](bench/classic-baseline.md), "Seams and tile size"). The plan also calls a tile hot "when it changed in most frames over the last second", and says nothing of how few frames that can be.
- **Options:**
  - Tiles of 256 / 32, as now, or 320 / 32.
  - Hot as the plan has it, or with a least number of changes.
- **Measurements:**
  - **`hootkey-bench run` on the fixtures**, 10 rounds each, 2026-12-01, release build in this Mac's devcontainer (Linux, arm64):

    | | 256 / 32 | 320 / 32 |
    | --- | --- | --- |
    | Targets found, of 684 | **676** | 670 |
    | Canvas page's buttons, of 400 | 400 | 398 (99 of 100 at 100%) |
    | Elements page's targets, of 284 | 276 | 272 |
    | Extras | **3** | 7 |
    | Elements lost at seams, of 841 | 20 | 16 |
    | Tiles per fixture image | 24 | 15 |
    | Search per tile, p50 / p95 | **111 / 138 µs** | 171 / 211 µs |
    | All tiles of a monitor, p50 / p95 | 4.9 / 11.7 ms | **3.5 / 10.6 ms** |

    The canvas button 320 / 32 misses is a framed icon that the edge at y 320 cuts; 256 / 32 finds it through the square inside. The rules were tuned on these pages at 256 / 32, so they flatter it.
  - **The corpus** isn't on this Mac, so it wasn't run again. Step 3's sweep, on the user's PC with the first version's rules, 5 rounds each: 320 / 32 found 1,084 of 1,553 targets against 1,060, had 216 hints in gaps against 238 and lost 90 elements at seams against 108, and took 8.9–14.1 ms for all tiles at 100% against 10.2–16.8, but 200 µs per tile against 126.
  - **What a change costs** follows the area of the tiles it touches. Most changes are small, such as a caret (3 × 29 px, Spike B) or a hover, and touch one tile or two of either size. A 320 px tile has 1.56 times the pixels: its search took 1.5 times as long above, and its downscale at 150% takes 1.56 times as long. A read has a fixed cost of about 1 ms (Spike G, at 256 px). A whole monitor is cheaper with 320 px tiles, since they overlap less: 1.25 times the screen's pixels against 1.49. That counts after capture opens, when every tile is read.
  - **The CI gate** fails a change that finds one target fewer on the fixtures, or searches a tile more than 20% slower at p50. 320 / 32 would fail on both.
  - **The cache's own work**, release build, 2560 × 1440 at 100%: a frame 0.2 µs with one dirty rect, 2.3 µs with 20; listing the tiles due 0.5 µs; joining every tile's results after one changed 48 µs, with about 250 synthetic detections. With 320 px tiles, 55–80% of each.
  - **Hot:** with "most frames" alone, a single change on a quiet monitor is one of one frames, so every lone change would make its tile hot, and it would wait a second instead of 150 ms. Spike B's caret changes twice a second; typing changed a text box 12 times a second.
- **Decision:**
  - **Tiles stay 256 logical px with 32 px overlap.** The cache reads tiles one at a time as they settle, and a few near the cursor at the hotkey, so the cost per tile counts most. On the fixtures 256 / 32 finds more and adds fewer extras. The corpus favoured 320 / 32 by 1.5 points under rules that have changed since. If a run on the corpus with today's rules shows 320 / 32 clearly ahead, switching takes changing `TileGrid::DEFAULT_TILE`, writing the golden files again, and a gate that fails once:

    ```
    hootkey-bench run --corpus corpus/local --rounds 5
    hootkey-bench run --corpus corpus/local --rounds 5 --tile 320 --overlap 32
    ```
  - **A tile is hot** when it changed in more than half of the monitor's frames over the last second, **and in at least 7 of them**: a tile that changes 6 times in a second can still settle after each change (6 × 150 ms < 1 s), and one that changes 7 times can't. A blinking caret isn't hot; typing is. It stays hot until it has been still for a second.

  Accepted by the user on 2026-12-01.
- **Not measured:** the corpus with today's rules; timing on the user's PC; how often real tiles are hot, and how many a blinking caret or a ticking clock keeps reading in the background (step 7).

## D-034 · 2026-12-01 · Capture keeps a shadow copy on a device per monitor; tiles are read through a shared texture

- **Context:** M2 reads tiles when they settle and at the hotkey (PLAN.md, Capture). A capture thread spends nearly all its time in `AcquireNextFrame`, with a 1 s timeout, and that wait can't be cancelled. So another thread has to read. Each Direct3D device on the NVIDIA GPU adds a driver thread that wakes about 64 times a second, and step 1's idle baseline left 0.028 points under the 0.2% bar. Spike G ([G-shadow-copy.md](spikes/G-shadow-copy.md)) measured the options.
- **Options:**
  - No shadow copy: the capture thread serves a read from the next frame it gets.
  - A shadow copy per monitor: each frame's dirty rects (move rects at both ends) are copied into a texture of ours, and the frame is released at once. It is read in one of these ways:
    - on the capture device, with multithread protection
    - on another device, through a texture shared with a keyed mutex
  - Capture devices: one per GPU (D-010), one per monitor, or the overlay's.
- **Measurements:** Spike G, 2026-12-01, the three monitors, hands-off runs:
  - **The capture device can't be shared.** `AcquireNextFrame` holds the device's lock for as long as it waits. Reads on the capture device took 1.9–24 s on the quieter monitors (n = 32) and 6–195 ms on a busy one (n = 11). With two monitors' capture threads on one device, the busy monitor got 34–72% fewer frames, and its shadow went up to 2.0 s without an update. With a device each, its frames came 19.4 ms apart at most.
  - **Without a shadow copy, a still screen can't be read:** none of 14 reads was served within 1.5 s. At 5 frames a second, a read waited 0.8 s, and at 35–63 frames a second, 10–22 ms at p50.
  - **Through a shared texture, a read is quick.** On a device of the reader's own, n = 20 per size on a still screen, ms p50 / p95:

    | Monitor | 1 tile | 16 tiles | Whole frame |
    | --- | --- | --- | --- |
    | NVIDIA | 1.0–1.2 / 2.5–4.0 | 2.5–4.4 / 7.7–8.3 | 6.5–12.3 / 15.2–18.4 |
    | Intel | 0.9 / 1.1 | 3.2 / 3.6 | 4.5 / 4.9 |

    - Scrolling made no difference.
    - Waits for the keyed mutex were under 0.4 ms at p95.
    - All tiles cost more than the whole frame, because the tiles overlap.
  - **The shadow copy's cost while scrolling** at 61 frames a second, 2.4–2.6 Mpx per frame: 0.17 ms of GPU time per frame on NVIDIA and 0.40 ms on Intel. The capture thread used 0.35 and 0.93 points more of a core: 1.12% and 1.93% in all. On a still screen, there's nothing to copy.
  - **Opening a duplication**, with the device kept: about 0.8 ms, then a first frame without an image, then the first image after 8–9 ms at p50, 15.6 ms at most. That held on the desktop and under a full-screen window of ours, n = 15 per monitor each. A new device takes 103–199 ms on NVIDIA and 16–18 ms on Intel.
- **Decision:**
  - **A shadow copy per monitor**, shared with a keyed mutex, on that monitor's capture device.
  - **One capture device per monitor**, used by that monitor's capture thread alone. This replaces D-010's "one D3D11 device per adapter".
  - **Tiles are read on the overlay's device for that monitor**, which opens the shadow by its handle. The reader takes the keyed mutex only to queue its copy to staging, and maps without it. So reading adds no device. If step 5 finds that reads and the overlay's drawing get in each other's way, the reader gets a device per GPU instead.
  - **When most of a monitor's tiles are wanted, the whole frame is read.**
  - **Capture may close while a full-screen app is in front**, keeping its device, and open again at the hotkey.

  Accepted by the user on 2026-12-01.
- **Not decided: the idle bar.** On NVIDIA this means four devices, the overlay's two and capture's two. That is two more waking threads than today, about 0.06 points by single samples, against 0.028 left. Ways to make room, none measured:
  - the overlay on one device per GPU (0.03 points saved in one sample)
  - capture closing its devices after a while with no input and no change, and opening them again on the next input (about 120 ms on NVIDIA)
  - accessibility listing windows less often while nothing happens

  This goes to step 7, the power policy.
- **Not measured:** reads on the overlay's device while it draws; whether our full-screen window was in independent flip, and whether a duplication costs one independent flip; a real game or remote desktop; the idle cost of a capture device per monitor (counted, not measured); video memory (46 MB of shadows by size).

## D-033 · 2026-11-27 · On macOS, the watchdog releases any grab the main thread stops answering in

- **Context:** the event tap has a thread of its own, so a hung main thread during a grab swallows every key (M3.md, Risks). The plan had the watchdog release the grab only while hints are up, and end the process after 3 s. But the tap grabs at the hotkey, before the main thread has shown anything, so a hang there would leave the keyboard grabbed with nothing on screen.
- **Options:** release the grab only while hints are up; release it whenever it's grabbed; end the process in either case.
- **Measurements:** none of a real hang, and the times are still a first guess. The watchdog's tests, 2026-11-27, on Linux and the Mac: a main thread that answers is left alone; a hung one with the keyboard grabbed and hints up is logged `stuck` after 3 checks, released after 4 and ended after 12; a grab that starts while the watchdog sleeps its idle pace wakes it.
- **Decision:** after 4 checks at 250 ms without an answer (1 s), the grab is released whenever it's held, and again at each check if the hotkey grabs again during the hang. After 12 (3 s) with hints up, the process ends through `_exit`: a normal exit runs cleanup that might wait on the hung main thread, and an abort may bring up macOS's crash dialog. Idle, a stall is only logged, after 3 checks at 5 s, as on Windows. Checks are counted, not timed, so standby doesn't look like a hang. The tap's waker wakes the watchdog when a grab starts. Chosen by the user on 2026-11-27.
- **Not measured:** a real hang; whether 1 s and 3 s feel right in use. Windows has the same risk, since its hook has a thread of its own too; left until M2 ends. (D-073 gave Windows the watchdog, which hides the hints rather than ending the process.)

## D-032 · 2026-11-26 · On macOS, keys come from an event tap; the hotkey is ⌘⇧Space

- **Context:** M3 needs a Mac version of M1's keyboard hook (D-014, D-022). Spike I ([I-keys.md](spikes/I-keys.md)) asked whether an event tap can do what the Windows hook does, and whether Caps Lock can stay the hotkey.
- **Options:** an active event tap at the session level running M1's `grab.rs`; Caps Lock as the hotkey through that tap, or remapped to F18 at the HID level, or another key.
- **Measurements:** Spike I, 2026-11-26, MacBook Air M1, macOS 27.2.1, built-in keyboard, Danish layout:
  - **Caps Lock:** quick taps don't switch caps lock and send no caps lock event; switching it on comes about 80 ms after the press. With all 18 of its events dropped, caps lock still switched on all 11 presses. With Caps Lock as the hotkey, the letters after it reached the app.
  - **The grab, with ⌘⇧Space:** 7 hotkeys, 13 label keys reported, 44 events swallowed; held keys' repeats swallowed (29 of 32; the rest came outside a grab); media keys passed; no key stuck. Confirmed by eye.
  - **Injected:** 1,000 keys while grabbed, 0 characters reached the window; 20 of 20 with the grab off.
  - **Latency** from an event's timestamp to the callback: 0.11–0.31 ms at p50, at most 8.7 ms.
  - **A slow callback:** macOS switched the tap off when one key held it 1.70 s, not at 1.14 s. Switching it back on was enough.
  - **Password fields:** with secure input on, the tap saw 2 events of about 20 typed.
  - **Clicks:** enigo 0.6.1 and plain CGEvents, 40 of 40 each on two displays, 0 points off.
- **Decision:** an active session-level event tap at the head, on its own thread, needing Accessibility only, running `grab.rs` unchanged on Mac key codes translated to scan codes. The hotkey's ⌘ and ⌥ releases go through: the Windows release disguise is off. The tap re-enables itself when macOS switches it off. When secure input blocks it, Hootkey says so. Clicks go through enigo, as on Windows (D-012). Labels are read on the main thread. **The default hotkey is ⌘⇧Space,** chosen by the user on 2026-11-27, after dropping Caps Lock on 2026-11-26. Accepted by the user on 2026-11-26.
- **Not measured:** the freeze reported when Accessibility is revoked with an active tap (not tested, as agreed); whether FluidVoice's tap still saw the keys ours swallowed; the ISO and ANSI key swap.
- **Later:** the Caps Lock remap was measured on 2026-12-11 ([I-keys.md](spikes/I-keys.md), "Caps Lock remapped"). With Caps Lock mapped to F18 in `UserKeyMapping`, which macOS applies before it delays Caps Lock and switches caps lock, 22 presses gave 22 hotkeys, caps lock never changed, and the tap had each at most 0.36 ms after its event's timestamp. Shift + Caps Lock switched caps lock by hand. The app sets the mapping itself, with no root or entitlement, and it was put back however the run ended. An event tap alone still can't, so the tap stands.
- **Later still:** D-072 (2026-12-11) supersedes the hotkey part: Caps Lock is the default on every platform, through that remap while the tap listens.

## D-031 · 2026-11-26 · On macOS, hints are drawn with Core Animation layers

- **Context:** the Mac needs its own overlay (D-011 on Windows). Spike J ([J-overlay.md](spikes/J-overlay.md)) asked Spike A's question: 300 hints on screen within 2 frames (33 ms at 60 Hz), on both displays, without taking focus.
- **Options:** one borderless, non-activating `NSPanel` per display, drawn with one `CALayer` per hint and glyph, or with one `CAMetalLayer`; each always visible, or ordered in and out.
- **Measurements:** Spike J, 2026-11-25 and 26, the Dell U2720Q (3008×1692 points at 2×) and the built-in display, both 60 Hz. t2 is the display time of the first captured frame with the marker; p95 with 300 hints on a quiet desktop (100 triggers each):

  | Variant | Dell | Built-in |
  | --- | --- | --- |
  | layers, always visible | 52 ms | 35 ms |
  | Metal, always visible | 37 ms | 40 ms |

  - Ordered in and out costs a frame or more (p95 59–76 ms, on a busy desktop). Hand-off takes about 1 ms or less.
  - A commit waits up to a frame for the next refresh and one more passes before it is shown, so 33 ms at p95 is about the floor at 60 Hz.
  - Empty and always visible, either costs nothing measurable in CPU or in WindowServer. Layers use 13 MB, Metal 240 MB. A cold first show after 10 minutes: layers 19 and 27 ms, Metal 58 and 33 ms (one sample each).
  - In 1,780 timed triggers, none was missed, none showed stale hints, and the front app never changed. Menus stayed open, clicks went through, and Spaces, Mission Control, Stage Manager, full screen and unplugging a display worked.
  - A hung overlay left its labels on screen.
- **Decision:** layers in always-visible panels at `NSScreenSaverWindowLevel`, ignoring the mouse, on every Space. Latency is measured against the brief, under 100 ms from hotkey to first hint at p95, since nothing met 33 ms on both displays. A watchdog outside the overlay's thread takes the labels down. Accepted by the user on 2026-11-26.
- **Not measured:** why the Dell adds a frame to many shows (not its scaled mode, measured 2026-11-27 in [J-overlay.md](spikes/J-overlay.md)); a 120 Hz display; when the light leaves the panel (Metal's own timestamp is about a frame after t2).

## D-030 · 2026-11-25 · On macOS, accessibility walks only what can be seen

- **Context:** D-013 walks visible windows in the background and never on the hotkey path, and M2 needs a walk that also returns what isn't clickable (D-027). macOS has no call that fetches a subtree. Spike H ([H-ax.md](spikes/H-ax.md)) measured whether D-013 holds there.
- **Options:** every element, one attribute or several per message; one thread per app; visible elements only (`AXVisibleRows` and `AXHeader` of tables, `AXVisibleChildren` of lists, nothing below what is scrolled off).
- **Measurements:** Spike H, 2026-11-25, 13–16 windows of 8–11 apps, five runs on one thread:
  - Every element, several attributes per message: p95 632–2,661 ms, against D-013's 500 ms. Notes took 632 ms and Activity Monitor 563 ms alone, so one thread per app doesn't help. One attribute per message is 2–4 times slower.
  - Visible elements only: p95 52–134 ms. It left out nothing on screen: 1,380 clickable elements and 1,541 others, apart from table columns, which only hold cells it does return, and one text.
  - The app being walked pays: its CPU time was about 70–97% of the walk's.
  - Notifications came with 80% of changes (67 of 84), against 86% for WinEvents in Spike C, and are noisy.
  - Chrome's pages and Obsidian's tree appear only after a private attribute switches them on, after 1–3 s; Spotify didn't respond. Writing back a `false` that an attribute read switched Claude's tree off.
  - The window order agreed with asking for the element at each point, for every point in four of five runs; in the other, the front window changed during the run.
- **Decision:** visible elements only, several attributes per message; M2's `known` (D-027) from the same walk. Notifications schedule walks as D-013's WinEvents do, and the front window is walked again after 2 s without one. Occlusion by window order. Windows matched by process, bounds and order, without `_AXUIElementGetWindow`. Trees that are off are switched on when an app comes up, only where no web area is in the tree, and never written back. Accepted by the user on 2026-11-25.
- **Not measured:** change signals in Chrome's pages; windows on other Spaces; Photoshop and Lightroom; effects of the private attributes on animations.

## D-029 · 2026-11-14 · Mac builds are signed with one self-signed certificate

- **Context:** macOS ties permissions such as Accessibility to an app's code signature. The linker's ad hoc signatures change with every build, so every rebuild would need the permissions granted again.
- **Options:** ad hoc signatures; a self-signed certificate kept in a container volume, applied with `rcodesign`; an Apple-issued development certificate.
- **Measurements:** `spikes/mac-permission-check`, macOS 27.0.1 and 27.2.1: a rebuild with different code under the same certificate stayed trusted; the same build signed ad hoc was refused.
- **Decision:** a self-signed certificate, created on first use in the `hootkey-signing` volume; identifiers `dev.hootkey.<name>`; `--bundle` wraps a program in a minimal `.app`, so macOS asks for permissions as the app and not as the terminal. Notarisation waits for distribution.
- **Not measured:** whether a macOS update keeps a grant.

## D-028 · 2026-11-14 · The Mac's devcontainer runs under Apple's container, with the host's SDK

- **Context:** nothing is installed on the Mac host, as on Windows (D-005), and the devcontainers CLI doesn't support Apple's `container`. Linking for macOS needs Apple's SDK, which can't go into the image or the repository.
- **Options:** a macOS VM; the Linux devcontainer with the Mac's Command Line Tools SDKs mounted read-only.
- **Measurements:** LLVM 19 can't read the macOS 27 SDK; LLVM 23.1.6 from apt.llvm.org can. An image build takes about 7 minutes and peaks at about 17 GB of disk.
- **Decision:** `scripts/mac-dev.sh` runs the devcontainer image with a Mac layer (`.devcontainer/mac.Dockerfile`: LLVM 23, the Mac target, `rcodesign`) under Apple's `container`, with the host's SDKs mounted read-only; Windows keeps LLVM 19. Binaries are built in the container and run on the Mac, and `scripts/mac-test.sh` runs the tests there. Chosen by the user on 2026-11-14, after being told that Apple's SDK licence may limit its use to Apple-branded computers.
- **Not measured:** a macOS VM, which needed about 50 GB of disk that wasn't there.

## D-027 · 2026-11-27 · What accessibility knows: small leaves, clickables and text; the done check is Bambu Studio

- **Context:** in M2, vision runs only in a window's gaps: its visible area that no `known` element covers (`docs/PLAN.md`, "Gaps"). Which elements count as known was left to Spike F ([F-gaps.md](spikes/F-gaps.md)), and so was the app with a poor tree for M2's done check (open question 1).
- **Options**, each decided from what a walk already caches, with no extra UI Automation call:
  - A, the plan's starting rule: an element under a quarter of its window that is clickable or has no smaller element inside it
  - B: every element under a quarter of its window, containers too
  - C: A, plus Text and Edit elements of any size, whatever is inside them, and Document elements of any size with nothing inside
- **Measurements:** Spike F, 2026-11-27: three runs, seven apps, n = 1 or 2 arrangements each. Gap as a share of each window's visible area, under A / B / C:

  | App | A | B | C | What the gap is |
  | --- | --- | --- | --- | --- |
  | Bambu Studio | 82–88% | 63–71% | 82–88% | the 3D plate, the tab bar, the toolbars around the plate, the settings panel's labels and icons |
  | Fusion 360 | 69% | 68% | 69% | the 3D view, with the ViewCube and the view toolbar in it |
  | VS Code | 93% | 90% | 6% | under A and B, the editor's text |
  | File Explorer | 63% | 39% | 63% | empty space beside the file list |
  | Chrome, a page | 34–48% | 23–41% | 34–48% | background between the page's elements |
  | Outlook | 14% | 5% | 14% | margins |
  | Slack | 13% | 6% | 13% | margins |

  - VS Code reports its editor as one Text element over 87% of the window, with its input field and find box inside, so A and B leave it as a gap, and vision would hint the code's words.
  - B covers Bambu Studio's settings panel as one container, and hides the icons in it that the app doesn't report.
  - Two elements were reported far larger than what is drawn. One made 0.27 MP of Bambu Studio's plate count as known: an owned dialog's elements come in the owner's walk too.
- **Decision:** C, chosen by the user on 2026-11-27. It is A where A works, and the only rule of the three that keeps vision off a large text area. What B adds is mostly background, which costs vision little, and in Bambu Studio it hides controls. **The done check is Bambu Studio,** chosen the same day: its tree leaves real buttons out, where Fusion 360's gap is mostly the 3D model.
- **Later:** rule D replaced C on 2026-12-03 (D-047). A small pane with no action is no longer known, and a page's elements are cut to the page.
- **Not measured:** what vision finds in the gaps, and how many wrong hints that gives (step 3); other states of the apps; a remote desktop or canvas app; how Chrome reports a page's `<canvas>`; whether one `FindAll` returns elements in tree order, which dropping an owned dialog's elements from the owner's walk needs.

## D-026 · 2026-11-26 · A window that only renames things waits up to 10 s

- **Context:** with D-025's 3 s cap, a Chrome page in view that renamed something about three times a second was still walked 20 times a minute, about 75 ms each, and no walk found a change. That was 0.6–0.7% of a core in the sixth idle run (`docs/PLAN.md`, M2 step 1), against M2's bar of 0.2%. All its events were renames (`EVENT_OBJECT_NAMECHANGE`), as were the ticking page's in the third run.
- **Options:**
  - 3 s for every window, as in D-025
  - 10 s for every window, which D-025 turned down: a change that looks like a tick was seen 7.6 s late
  - 10 s only for a window whose fruitless events were all renames, and 3 s for the rest
- **Measurements:** by the schedule, a page that only renames is walked 6 times a minute at 10 s, against 20 at 3 s. In the live tests of D-025 the page's ticks were shows, hides and reorders, so those results stand.
  - Tried 2026-11-26 on the page that prompted it: no change, still 20 walks a minute over five minutes. Its renames had become about 12 a second, and besides them it raised a show, reorder or move inside the page about every 3 s (11 in 30 s, counted with a WinEvent hook). Those led to nothing too, so it isn't a window that only renames. The page in the third run raised only renames, one a second.
- **Decision:** 10 s for windows whose fruitless events were all renames, chosen by the user on 2026-11-26. A rename alone rarely adds or moves anything that can be clicked, and any other kind of event (a show, a reorder, a move) still brings back the normal pace at once, so changes of that kind are as fast as before. A change made only of renames, on a page that ticks with renames, can be up to 10 s late. Kept by the user after the trial, the same day, though it didn't help that page.
- **Not measured:** a page that only renames, live; and how late such a change is in the real app.

## D-025 · 2026-11-25 · Windows whose events lead to nothing are walked less often

- **Context:** a Chrome window that raised one event a second was walked once a second, and no walk found a change. In three minutes without input that took 1.65% of a core, against M2's bar of 0.2%. Which page it was, and what raised the events, isn't known.
- **Options:**
  - walk as before
  - double the gap between walks after three in a row that followed events and found nothing, up to a cap of 3 s or 10 s, and walk at the normal pace again when an event of a kind that hadn't led to nothing comes, when more events come at once than usual, when the window is resized, or when a change is found
- **Measurements:** `scripts/calm-run.ps1`, 2026-11-25, with the machine locked for nearly all of it, on a hidden desktop: a page that ticks every second and changes its buttons every 20 s, 3 minutes per run, two runs per case in mirrored order. Times to the snapshot that has the change.

  | | Walks a minute | % of a core | One button changed: p50 (max) | About thirty changed: p50 (max) |
  | --- | --- | --- | --- | --- |
  | Off | 64, 64 | 0.91, 0.75 | 204 ms (1341), 193 (194) | 202 (216), 188 (198) |
  | Cap 3 s | 32, 32 | 0.36, 0.39 | 669 ms (2996), 657 (2625) | 186 (214), 189 (193) |
  | Cap 10 s | 26, 25 | 0.30, 0.28 | 7629 ms (7647), 7636 (7637) | 44 (201), 42 (47) |

  - Nothing was missed in any run: 4 or 5 changes of each kind per run, 9 of each per case. With n this small, only the large differences count.
  - The page resets the calm state every 20 s, so a page that only ticks is walked less often than this: 20 times a minute at a 3 s cap and 6 at 10 s, by the schedule. Not measured live.
  - The cost per walk differs by app: 57 walks a minute of the Chrome window cost 1.65% of a core. Scaled by walks, 3 s would leave about 0.6% on that page and 10 s about 0.17%. An estimate, not a measurement.
  - Measured afterwards, 2026-11-26, in the real app with the same Chrome page, 540 s without input: 20 walks a minute, 0.89% of a core in the accessibility worker and 1.03% in all. The estimate of 0.6% was low.
  - A first version of the live test, on the visible desktop, was never run: an Edge popup over the top of the page would probably have hidden its buttons.
- **Decision:** cap 3 s. A change that looks like a tick is seen 0.7 s late at p50 and 3 s at most, where 10 s would leave hints missing for 7.6 s. Changes that look different are as fast as before. Confirmed by the user on 2026-11-26, knowing that on a page that only ticks, 10 s would meet the idle bar (by the estimate above) and 3 s doesn't.
- **Not measured:** how late changes are seen in the real app, hotkey latency with it, and whether a lock matters (the runs were locked, so nothing compares).

## D-024 · 2026-11-26 · Webcam monitor selection doesn't use Qualcomm's EyeGaze

- **Context:** Qualcomm AI Hub offers [EyeGaze](https://aihub.qualcomm.com/models/eyegaze) (release v0.67.0), labelled BSD-3-Clause, with ONNX downloads in float and w8a16 and 2.58M parameters. It takes a 96×160 grayscale crop of one eye and returns that eye's pitch and yaw. M4 tracks head pose instead (`BRIEF.md`, webcam monitor selection).
- **Options:** use it in M4, beside head pose or instead of it; leave it out.
- **Measurements:** none; read on 2026-11-26, not run:
  - It estimates where the eyes point, not where the head points. Its source, [david-wb/gaze-estimation](https://github.com/david-wb/gaze-estimation), reports "~14% mean angular error" on MPIIGaze after training on UnityEyes alone.
  - It needs an eye crop, so it would be a third model after the face detector and the landmark model, not a replacement for either.
  - The BSD-3-Clause licence is Qualcomm's, on its ai-hub-models repo. The weights come from david-wb/gaze-estimation, which has no licence, and were trained on UnityEyes images, whose page gives none either. That fails the model rule in `BRIEF.md`, and `MODELS.md` would have no training-data licence to record.
  - The hardware isn't the problem: the ONNX float export isn't tied to Snapdragon chips.
- **Decision:** not used; M4 keeps head pose. For the face detector and landmarks, the same hub has candidates to check in M4: MediaPipe Face Detection (Apache-2.0, a port by zmurez/MediaPipePyTorch, with ONNX downloads; its page lists 6 keypoints), and Qualcomm's own Face-Det-Lite and Facial-Landmark-Detection (BSD-3-Clause weights, trained on a dataset Qualcomm hasn't released).

## D-023 · 2026-11-25 · The overlay is raised again when something covers it

- **Context:** an overlay became topmost when it was made and was never raised again. A topmost window raised later, such as a taskbar, stayed above it until Hootkey restarted, and hid its hints. On 2026-11-25 the taskbars of two of three monitors were above their overlays. What raises one:
  - The primary taskbar getting the focus, as when it is pressed: seen once in a z-order log of 50 minutes of normal use, and 2 of 2 times in a test. Two presses on the other monitors' taskbars didn't raise them.
  - A full-screen window closing: the shell takes the taskbar out of the topmost windows meanwhile, and puts it back above the overlay (3 of 3).
  - D-016's property made it show. Without it, in 2 of 2 starts, the taskbar wasn't topmost and stayed below the overlay, also with the focus. With it, it is topmost.
- **Options:**
  - raise on every show, before the frame is presented, or after it
  - raise only if a visible, uncloaked window above overlaps the overlay, before the frame or after it
  - also raise in the background, when another app comes to the front, so that the next show needn't. Doing it for every change of the z-order instead could go round in circles with another program that does the same
- **Measurements:** raising takes 0.9–1.1 ms at p50 and 1.9–3.0 ms at p95 on the overlay thread, and the check alone 0.001 and 0.003 ms (600 shows per case, three monitors, on a desktop that is never shown). Raising on every show would cost that each time.

  On the real desktop, 2026-11-25: 432 invokes, two runs per build in mirrored order, 24 per monitor and run, 680 hints. A small topmost window was kept below the overlay (free), above it but away from the marker (elsewhere), or over the marker (covered). t2 in ms, p50 / p95, and the difference from free within the same run and monitor, with its 95% interval (medians):

  | | Free | Elsewhere | Covered | Elsewhere against free | Covered against free |
  | --- | --- | --- | --- | --- | --- |
  | bc7a724, no raise | 26.8 / 48.3 | 24.6 / 68.9 | never shown, 48 of 48 | -0.5 (-2.6 to +3.4) | |
  | Raise before the frame | 23.3 / 56.2 | 35.8 / 67.0 | 35.5 / 59.6 | +15.6 (+11.2 to +19.1) | +13.8 (+8.5 to +17.0) |
  | Raise after the frame | 21.7 / 37.9 | 25.9 / 53.7 | 28.0 / 54.3 | +10.3 (+5.0 to +12.8) | +5.9 (+3.2 to +12.1) |

  - t1 against free, elsewhere and covered: +1.9 and +1.5 ms before, +0.2 and +0.2 after.
  - The machine was busier in the first two runs (t1 p95 20–58 ms, against 7–17 in the rest), so compare across the row, not between builds. A show that needs no raise can't be told from no raise here.
  - So a show that has to raise had p95 54 ms after the frame and 60–67 before it, above the 50 ms goal. That is the first show after something covers the overlay. The background raise below takes it off most of them.
  - With the raise, the overlay was above the covering window in all 192 shows that had to raise it, and no focus change in any of the 432 shows. Do Not Disturb was off and the notification state 5 in all of them.
  - With the raise before the frame: an open menu stayed open through three shows, with the overlay above it (its window wasn't in front); in 24 shows over a covering window the marker appeared once and stayed (sampled about 140 times a second); over a full-screen topmost window the overlay was suspended, its hints showed above it on a hotkey, and it was hidden again after the cancel.

  With both raises, on the real desktop and a quieter machine (t1 p95 6–8 ms in every run), 2026-11-25: 288 invokes, four runs per build in mirrored order, 12 per monitor and run, 598 hints. "Focus" gave the square the focus over the marker, as a pressed taskbar gets it, then gave the focus back, 1.2 s before the hotkey. "Covered" raised it without a change of focus, as a menu is. t2 in ms, p50 / p95:

  | | Free | Covered | Focus |
  | --- | --- | --- | --- |
  | bc7a724 | 18.0 / 26.0 | never shown, 48 of 48 | never shown, 48 of 48 |
  | Both raises | 19.3 / 27.1 | 20.5 / 52.0 | 19.1 / 22.6 |

  - Against free in the same run and monitor (difference of medians, 95% interval): covered +6.8 ms (+3.2 to +11.7), focus -1.4 (-2.9 to +0.1). t1 +0.3 (-0.1 to +0.7) and 0.0 (-0.3 to +0.3).
  - The overlay was back on top before the show in 48 of 48 focus cases, and never with bc7a724.
  - No focus change in any of the 288 shows, and no Do Not Disturb. An open menu in the focused window stayed open, and the window kept the focus, through three shows with the overlay above it. In 24 shows over a covering window the marker appeared once and stayed.
  - The background raise, on the desktop that is never shown: it put all three overlays above a bar raised on each monitor, and neither raised nor showed them while they were suspended.
  - The real taskbar on the primary monitor, with bc7a724: above the overlay after it got the focus, and still after the focus went back (2 of 2). With the raises: above it at first, and below it again 495 ms after it got the focus, 466 and 473 ms after a full-screen window closed, and once the focus had gone back (untimed). A first version also raised at once on the change of focus. The taskbar was above the overlay at 1 ms all the same (4 of 4 traces), so that raise came too early, and the final code doesn't have it.
  - Full-screen windows on the primary monitor, one topmost and one not, with the raises: the overlay was suspended, its hints showed above the window at a hotkey with the window still in front, and it was hidden again after the cancel.
- **Decision:** raise only if covered, with `SetWindowPos(HWND_TOPMOST)`, without moving, sizing or activating, on the overlay thread. Half a second after another app comes to the front, since the taskbar's place in the z-order changes only after that event (and the shell puts a taskbar back about 0.2 s after Start search closes). And in a show, after the frame, for what came on top since without such a change, such as a menu. A suspended overlay is neither raised nor shown in the background. Windows in a band above topmost ones, such as Start, stay above.
- **Not measured:** the code without the raise at once, on the real desktop; it is otherwise the code measured.

## D-022 · 2026-11-24 · The keyboard hook stays our own

- **Context:** the hook swallows every key while hints show, matches keys by scan code, lets the keys it injects itself pass by their marker, and does as little as possible in its callback: Windows silently removes a hook that is too slow.
- **Options:** our own `WH_KEYBOARD_LL` hook, or a crate. Read in their published sources: `rdev` 0.5.3, `handy-keys` 0.3.5, `win-hotkeys` 0.5.1 (all MIT), and two that came up in a search of crates.io, `inputs` 0.1.1 (MIT OR Apache-2.0) and `monio` 0.2.0 (Apache-2.0).
- **Measurements:** none; nothing was built, since each fails on what it offers:

  | | Can swallow every key | Scan codes | Injected-key markers | Added to the callback |
  | --- | --- | --- | --- | --- |
  | `rdev` | yes | no, virtual keys | no | a name lookup per key press, and a mouse hook it always installs |
  | `handy-keys` | no, only registered hotkeys | no, its own key names | its own only | modifier state checks, and a mouse hook it always installs |
  | `win-hotkeys` | key presses only, not releases | no, virtual keys | no; it passes every 0xE8 | a wait of up to 250 ms for another thread's answer |
  | `monio` | yes | no, virtual keys | yes | two or three locks, a trait call, and a mouse hook it always installs |
  | `inputs` | yes | as physical keys | yes | a lock, a 256-byte table copied out and back per key press, a panic guard |

- **Decision:** our own hook. `inputs` is the closest, and was three months old. But a key injected by virtual key alone arrives as scan code 0, without the virtual key we look its scan code up from. It also injects by scan code only, so it couldn't send the mask key 0xE8 that D-014's release disguise needs.

## D-021 · 2026-11-24 · The overlay stays on raw Direct2D and DirectComposition

- **Context:** the overlay holds about half of the lines inside `unsafe` blocks. Microsoft's `windows-canvas`, `windows-composition` and `windows-window` 0.100.0 (MIT OR Apache-2.0) wrap Direct2D, Windows.UI.Composition and windows in safe calls.
- **Options:**
  - leave the overlay on the `windows` crate, in smaller safe functions
  - replace it with the three crates
  - keep our window, device and swap chain, and draw with `windows-canvas`
- **Measurements** (Spike D, [D-canvas.md](spikes/D-canvas.md)), off screen, on the primary machine:
  - `GpuDevice` used the NVIDIA GPU. The laptop panel is on the Intel one, and there is no way to choose.
  - `SwapChain::present` waits for the display: 36–37 ms per frame at p50 on a swap chain nothing shows, against 1.6–1.7 ms for `Present(0)`. Nothing in `windows-composition` shows a swap chain.
  - Colouring the typed part as a layout of its own moves the rest of the label in 357 of 2,100 cases, by up to 1.9 px at 150%.
  - `windows-window` put the window at (0, 0) instead of where it was wanted, and activated and focused it.
- **Decision:** leave it. D-011's latency, and not taking focus, rest on what these crates don't offer. The raw calls go into small safe functions instead. Not measured: the latency of a `CompositionDrawingSurface`, the one safe way to draw into a transparent window.

## D-020 · 2026-11-24 · `--measure` keeps its own Desktop Duplication

- **Context:** `measure.rs` reads one 4 × 4 patch per changed frame, on the GPU that drives each monitor, and needs the frame's dirty rects and `LastPresentTime`. D-010 already chose the `windows` crate for capture; this is whether a safe crate can replace it in `--measure`.
- **Options:** our own calls; `dxgi-capture-rs` 1.2.2 (MIT).
- **Measurements:** on the primary machine, with no frame captured.
  - `dxgi-capture-rs` gives the dirty rects and `LastPresentTime`.
  - Every one of its capture calls copies the whole frame, first to a staging texture it creates for that frame, then to memory. There is no call that copies a part.
  - It picks an output by its index within an adapter, and takes the first adapter that has one. DXGI lists two 2560 × 1440 monitors on the NVIDIA GPU and the 2560 × 1600 panel on the Intel one. Indexes 0 and 1 gave the two NVIDIA monitors, and 2 and 3 gave nothing: the panel can't be reached.
- **Decision:** our own calls. Two of the three conditions fail, and a whole-frame copy per frame would also change what `--measure` measures.

## D-019 · 2026-11-24 · WinEvent hooks stay our own

- **Context:** `hootkey-a11y` hooks two ranges of WinEvents on a thread of its own, and the app hooks foreground changes on its main thread. Two crates wrap `SetWinEventHook`.
- **Options:**
  - our own calls
  - `win_event_hook` 0.4.2 (MIT): runs on the caller's thread and message loop, or on a thread of its own
  - `wineventhook` 0.11.0 (MIT)
- **Measurements:**
  - `win_event_hook` next to our own hook on one thread, out of context, both ranges, with 4,000 known events from a hidden window of another process, twice: both saw all 4,000, with the same event, window, object and child ids, in the same order. Neither saw our own process's events.
  - It handles each event under a lock, with a hash lookup. Over three runs, the thread spent 63,000, 39,000 and 48,000 cycles per event with it and 44,000, 61,000 and 36,000 without, so the cost is lost in the noise.
  - When `SetWinEventHook` fails (tried with an empty range), `install` still returns `Ok` and `installed()` is true. Dropping that hook panics. Dropping two on the wrong thread panicked twice, which aborted the process.
  - `with_event_range` can only widen the default range, which is every event. Setting the config's fields directly does narrow it.
  - It adds eight packages to `Cargo.lock`, among them `rayon`, which it uses only for the thread of its own.
  - `wineventhook` wasn't built: `tokio` is a required dependency, `hook` is an `async fn`, and each hook runs on a thread of its own. The two ranges would lose their order between them, and the app's hook has to run on the main thread.
- **Decision:** our own calls, behind small safe functions. `win_event_hook` would hide a failed hook, which the app now reports in its tray menu as the reason hints aren't running, and stopping would then panic. Against that it saves two calls and the two callbacks; the message loops stay either way.

## D-018 · 2026-11-24 · The app-data folders come from known-folders

- **Context:** `paths.rs` called `SHGetKnownFolderPath` itself, in a 6-line `unsafe` block that also frees the shell's string. It was the only `unsafe` in that file.
- **Options:**
  - leave it
  - `known-folders` 1.4.2 (Apache-2.0 OR MIT): the same call with the same default flags, freeing the string whether the call succeeded or not
  - `%APPDATA%` and `%LOCALAPPDATA%`, which need no crate, but any process that starts Hootkey can change them
- **Measurements:** none. It adds one package to `Cargo.lock`; its only dependency, `windows-sys` 0.61.2, was already there. `hootkey report` from the new build found the same log folder.
- **Decision:** `known-folders`. A folder name that isn't valid UTF-16 is now kept as it is, where it used to be an error.

## D-017 · 2026-11-24 · `unsafe` is denied outside the Windows backend files

- **Context:** e4e85b1 has 74 `unsafe` blocks, in 12 of 50 files. Nothing kept them there.
- **Options:**
  - leave it to review
  - deny `unsafe_code` in the workspace lints, and allow it per file with a reason
  - the same, with `forbid` in every crate that has none
- **Measurements:** none. Checked by adding an `unsafe` block to `hootkey-core` (forbidden), to `hootkey-a11y`'s `geom.rs` (denied) and to the app's `tray.rs`, whose parent module allows it (forbidden): each stops the build.
- **Decision:** deny it in `[workspace.lints.rust]`. A file that needs it starts with `#![allow(unsafe_code, reason = "...")]`. Bench, capture, core, engine, gaze, tilecache and vision have none and forbid it, as do child modules of a file that allows it.
- **After:** the raw calls that are left sit in small safe functions, nearly all one call to a block. Counted from `unsafe {` to its closing brace, in `crates/`:

  | | e4e85b1 | With D-018 and the split |
  | --- | --- | --- |
  | Lines inside blocks | 636 of 11,646 | 197 of 12,157 |
  | Largest block | 178 | 16 (one `CreateWindowExW`) |
  | Blocks | 74 | 136 |
  | Functions declared `unsafe` | 6 | 4 |
  | Files with any | 12 of 50 | 9 of 54 |

  More blocks is the price of one call to a block. The renderer, the marker observer, the accessibility worker and the app's message handling have none.
- **Latency:** the same before and after, within the noise. Measured 2026-11-24 with `--measure`: each build twice in mirrored order, with 15 invokes on each of the three monitors per run and 520 hints in every invoke. All 180 got their t2.

  | | e4e85b1 | 59f8172 | Difference, 95% interval |
  | --- | --- | --- | --- |
  | Hotkey to compositor (t1), p50 | 4.2 ms | 4.1 ms | -0.3 to +0.1 ms |
  | t1, p95 | 5.7 ms | 5.5 ms | -0.8 to +0.5 ms |
  | Hotkey to screen (t2), p50 | 18.4 ms | 19.2 ms | -2.3 to +2.5 ms |
  | t2, p95 | 25.1 ms | 25.7 ms | -1.4 to +1.4 ms |

  e4e85b1's own two runs were 3.5 ms apart at t2's p50. Both builds are above step 8's 22.1 ms at t2's p95; the setup differed, so compare only within this table.
- **Real app, 2026-11-25:** the drawing types were also kept on the thread that made them (`gpu.rs`; they had been `Send` and `Sync`), and that build then ran M1's sign-off driver. All 39 actions (move, click, right click and double click in File Explorer, Chrome and VS Code on all three monitors) had the right effect, within 1 px. 168 invokes with 343–375 hints: hotkey to screen 16.1/23.0/34.8 ms (p50/p95/max), against 15.6/22.1/56.1 at step 8.

## D-016 · 2026-11-23 · Overlays tell the shell they aren't full-screen apps

- **Context:** with the app running, Windows' Do Not Disturb turned itself on. Each overlay is topmost, always visible (D-011) and exactly covers its monitor.
- **Options:**
  - set the `NonRudeHWND` window property before the overlay is first shown (documented in the remarks for `ITaskbarList2::MarkFullscreenWindow`)
  - make each overlay 1 px smaller than its monitor
  - hide the overlays between invokes, which costs the latency D-011 measured
- **Measurements:** 2026-11-23, three monitors, Windows 11 build 26300, Chrome or an Electron app in front the whole time. For 40 s each, sampled 4 times a second, two rounds: the active Do Not Disturb profile (an undocumented WNF state) and `SHQueryUserNotificationState`. The two builds differ only in this property.

  | | Samples | Do Not Disturb | Notification state |
  | --- | --- | --- | --- |
  | Hootkey closed | 306 | off in all | 5 (accepts notifications) |
  | Without the property | 305 | on in all (profile 2) | 2 (busy) |
  | With the property | 305 | off in all | 5 |

- **Decision:** set `NonRudeHWND`, and remove it on `WM_NCDESTROY`. It keeps the overlays' size and the always-visible mode. Not measured: whether t1 or t2 change.

## D-015 · 2026-11-14 · Details of the UI Automation provider

- **Context:** M1 step 5 built D-013's provider. Some of its rules needed details that D-013 left open. Spike C's question about virtual desktops also got an answer: the windows nobody could see were most likely on monitors that had been unplugged.
- **Options:** for each detail, D-013's rule as written, or a refinement. The refinements below have no numbers of their own. The test run measured the result as a whole.
- **Decision:**
  - **No virtual-desktop check.** Windows on other virtual desktops are cloaked already. Visibility is judged inside the monitors, so windows left on an unplugged monitor are skipped.
  - **Windows the mouse clicks through** (layered and `WS_EX_TRANSPARENT`, like our overlays) are neither walked nor counted as covering others. Window rectangles are DWM's frame bounds, without the invisible resize borders. A window counts as visible when a part of at least 4 × 4 px shows.
  - **The debounce has a ceiling:** a walk starts 150 ms after a window's last event, but no later than 1 s after the first one, so a window whose events never stop is still walked. Capture changes and caret and cursor moves don't count. A window that only moves isn't walked: its elements move with it.
  - **Failures back off:** after a timeout, or while `IsHungAppWindow` says the app is hung, the window keeps its old snapshot, marked incomplete. It is retried after 5 s, then 10 s, doubling up to 60 s.
  - **Click points:** each element is clipped to the part of its window that the windows above it leave visible. The click point is the centre of the largest visible piece, and `WindowFromPoint` must find that point on the element's own window.
- **Measurements:** the `live` example on 2026-11-14, on the laptop panel alone, with 17 windows listed and 99–161 hints per invoke:
  - Per invoke, listing the windows took 0.6–1.3 ms and composing 0.3–0.8 ms. The engine was done 1.2–2.4 ms after the key, and the first frame reached the compositor 2.2–4.5 ms after it.
  - Warm walks, p50: Claude and Chrome 51–77 ms, Notepad 37–40 ms, the taskbar 29–153 ms. Fork's first walk took 1.2 s. No walk timed out.
  - The user saw hints on clickable elements and none on covered parts, and the cursor landed on each element whose label was typed.

## D-014 · 2026-11-10 · The default hotkey is Caps Lock

- **Context:** M1's plan made Ctrl + Alt + Space the default hotkey. In the first manual test of the keyboard hook, pressing it in Notepad made Notepad show its menu access keys (the small letters on Fil, Rediger, ...). Notepad reacts to Alt going down and up, and the hook only swallows Space.
- **Options:**
  - keep Ctrl + Alt + Space, and hide Alt's release from the app the way AutoHotkey does: hold the release back, inject a harmless key, then release
  - choose a default without Alt or the Windows key: Caps Lock alone, Ctrl + Shift + Space (VS Code's parameter hints), or Ctrl + Æ
- **Measurements:** manual tests in Notepad, with the user watching the menu bar. The hook caught every press, 20–110 µs from the key to the channel.
  - With the hook's harmless key sent right after the hotkey, Notepad still showed its access keys.
  - With the release held back, the unassigned key 0xE8 injected before it, then the release: still shown.
  - The same with F24 as the injected key: still shown.
- **Decision:** the default hotkey is Caps Lock alone, chosen by the user, and configurable.
  - Swallowing it keeps caps lock from toggling. Shift + Caps Lock doesn't match the hotkey, so it still toggles caps lock.
  - The release disguise stays in the hook for anyone who configures a hotkey with Alt or the Windows key. It is AutoHotkey's fix for classic menus and the Start menu, though it didn't help in Notepad.

## D-013 · 2026-11-10 · Cached, event-driven UI Automation; ten label keys

- **Context:** M1 finds elements with UI Automation alone. Spike C measured what UIA queries cost on the primary machine, with 37 windows open, and what signals that a window's elements changed.
- **Options:**
  - walk windows when the hotkey fires, or keep snapshots that are walked in the background
  - walk every window, or only the visible ones
  - refresh on a timer, or on WinEvents
  - eight label keys, or ten
- **Measurements** (Spike C, [C-uia.md](spikes/C-uia.md)):
  - One window takes 17–177 ms to walk warm, and Visual Studio and Fork (WPF) take 430–680 ms. The whole desktop takes 3.8 s warm and 6.2 s cold.
  - 83% of the clickable elements were covered by other windows; 640 were visible.
  - The occlusion check costs 3.3 µs per element.
  - Chromium and Electron apps return a skeleton at the first query, and the full tree from the second.
  - With Chrome in front, 18 of 21 changes came with WinEvents from Chrome. The events also fire often when nothing changed.
  - Switching accessibility on cost Chrome and VS Code nothing measurable at idle.
- **Decision:**
  - **Never walk on the hotkey path.** The hotkey uses the newest snapshot of each window.
  - **Background walks, on one worker thread:**
    - It walks only windows that are at least partly visible, judged from the window rectangles in z-order. A window that becomes visible is walked then.
    - A Chromium or Electron window is walked twice when first seen.
    - Any WinEvent from a window, except capture start and end, schedules a walk of that window 150 ms after the last event.
    - Each window has at most one walk in flight, and at least 500 ms between its walks.
  - **The client** is created as `CUIAutomation8`, with a 500 ms connection timeout and a 2 s transaction timeout. A window whose walk times out keeps its old snapshot.
  - **Occlusion is checked when the hotkey fires,** over the elements of visible windows only (about 2 ms for 640).
  - **The default label alphabet has ten keys:** the home row, then G and H. Up to 1,000 labels fit in three keystrokes.
- **Still open:** how File Explorer and VS Code signal changes. M1's provider logs the same data in normal use.

## D-012 · 2026-11-10 · Clicks on Windows go through enigo

- **Context:** the brief assumes enigo for clicks. enigo 0.6.1 normalises absolute coordinates against the primary monitor only, without `MOUSEEVENTF_VIRTUALDESK`. The primary machine has a monitor at negative x and a 150% laptop panel.
- **Options:** enigo; `SendInput` with `MOUSEEVENTF_VIRTUALDESK`; `SetCursorPos` followed by a `SendInput` click.
- **Measurements** (Spike A, [A-overlay.md](spikes/A-overlay.md)): 20 points per monitor, reaching into the corners, from a per-monitor DPI aware (v2) process. All three methods hit 20 of 20 on every monitor. enigo was off by at most 1 px on the 150% panel, from rounding. The other two methods were exact.
- **Decision:** enigo, as the brief assumes. The process must be per-monitor DPI aware (v2). If 1 px ever matters, `SetCursorPos` + `SendInput` is exact and about ten lines.

## D-011 · 2026-11-10 · The Windows overlay is native DirectComposition, always visible

- **Context:** Spike A asked whether a pre-created overlay can put 300 hints on screen within 2 frames of the hotkey (p95 ≤ 34 ms) on all three monitors, without taking focus.
- **Options:**
  - a Tauri v2 webview window per monitor, shown with Tauri's `show()` (1a), with our own `ShowWindow(SW_SHOWNOACTIVATE)` (1b), or left visible (1c)
  - a native DirectComposition + Direct2D + DirectWrite window per monitor, shown and hidden, with or without DWM's show animation
  - the same native window, never hidden (`always-visible`)
- **Measurements** (Spike A, [A-overlay.md](spikes/A-overlay.md)), as t2 p95 on the two NVIDIA monitors and the Intel panel:
  - Native `always-visible`: 22.4, 22.5 and 14.2 ms. There were zero misses and zero focus changes in 200 triggers.
  - Native, hidden and shown: 52–57 ms on NVIDIA, and still 35–39 ms with the show animation off. On NVIDIA, about one show in five first puts the previous trigger's hints on screen.
  - Tauri: 59–136 ms in every variant. The webview adds about two frames after the page has updated.
  - Native `always-visible` passed click-through, and the Win32, Notepad and Edge menus stayed open. Idle cost is 0.16% of a core and a 100 MB working set.
- **Decision:** the native overlay. Tauri stays for tray, settings and calibration. The backend goes into `hootkey-overlay` (D-004). It must:
  - create one window per monitor, with its D3D11 device on the GPU that drives that monitor
  - give each monitor its own render thread, use cached DirectWrite layouts, and draw one prewarm frame at startup
  - keep the window shown, transparent and click-through, and "hide" the hints by presenting an empty frame
  - on a monitor where a full-screen app is in front, present an empty frame and then hide the window, so the full-screen app is not composed under a topmost window. A hotkey on that monitor then renders before showing, and accepts the hidden-mode latency, about 52 ms p95 on NVIDIA. Because of the empty frame, the stale frame it may show first is blank.
- **Known cost:** the first show after 10 minutes idle took 43 ms on the Intel laptop panel (one sample), against 16–17 ms on the NVIDIA monitors. The time is lost after the present, probably while the panel or GPU wakes from power saving. It is accepted for now.
- **Not yet measured:** whether a full-screen app actually loses independent flip under the always-visible window.

## D-010 · 2026-11-10 · Desktop Duplication is the Windows capture backend

- **Context:** Spike B was to choose between DXGI Desktop Duplication and Windows.Graphics.Capture for dirty-rect capture on Windows. The primary machine has a hybrid NVIDIA + Intel laptop with three mixed-DPI monitors.
- **Options:** Desktop Duplication through the `windows` crate; Windows.Graphics.Capture with dirty regions (`windows-capture` 2.0.1).
- **Measurements** (Spike B, [B-capture.md](spikes/B-capture.md)):
  - Desktop Duplication opened on all three monitors via `DuplicateOutput1`, including the Intel-driven panel. The hybrid-GPU failure in KB3019314 did not occur.
  - Capture used under 1.1% of a core per monitor at 60 changed frames a second, and handling a frame took under 170 µs at p95.
  - There were zero move rects in about 20 minutes of driven and real use, so Windows.Graphics.Capture's lack of move rects is no disadvantage.
  - After five driven desktop switches, every monitor recovered 23–199 ms after the switch back.
- **Decision:** Desktop Duplication, through the `windows` crate. The Windows.Graphics.Capture comparison is not built. The backend must:
  - create one D3D11 device per adapter
  - treat any `AcquireNextFrame` error as "drop and reopen", since `INVALID_CALL` showed up as well as `ACCESS_LOST`
  - keep retrying through `E_ACCESSDENIED` while another desktop is showing
  - survive a reopened duplication being lost again within about 20 ms
  - expect the first frame after a recovery to be 100% dirty

## D-009 · 2026-11-10 · Read pixels back only when tiles settle, with one Map per frame

- **Context:** the CPU detection path needs pixels from GPU-side desktop frames. Separately, the Intel-driven laptop panel's frames live on a different GPU from the NVIDIA one.
- **Options:**
  - read back every frame's dirty rects
  - read back only settled or requested tiles
  - for the laptop panel: read back to the CPU, or copy to the NVIDIA GPU
- **Measurements** (Spike B, [B-capture.md](spikes/B-capture.md)):
  - Readback on real desktop frames costs a fixed 0.5–2 ms per `Map`, whatever its size. A full frame takes 2.5–5.8 ms at p50.
  - Reading back every frame while scrolling took the capture thread from about 1% to 7% of a core, and held frames for up to 9 ms.
  - Intel → CPU → NVIDIA costs 0.57 ms per 384 px tile and about 5 ms per full frame.
- **Decision:**
  - Readback follows the per-tile stillness rule (D-008): a tile is read when it settles or when the hotkey needs it.
  - All of a frame's tiles share one `Map`.
  - The laptop panel uses the CPU path like the other monitors; no cross-GPU copies of full frames.
  - Whether to keep a GPU-side shadow copy of each monitor, so frames can be released sooner, is to measure in M2.

## D-008 · 2026-11-10 · Track stillness per tile, and gate re-detection on content hashes

- **Context:** the brief re-detects dirty tiles "once the screen has been still for about 150 ms" and treats dirty rects as the measure of change.
- **Options:**
  - screen-wide stillness and dirty-rect-driven re-detection, as the brief has it
  - per-tile stillness, with the per-tile content hash deciding whether a tile is re-detected at all
- **Measurements** (Spike B, [B-capture.md](spikes/B-capture.md)):
  - At idle, a window on the primary repainted 974×1097 px about 60 times a second, so the primary was never still.
  - Typing one character per frame marked the whole text box dirty, 40–58% of the window or about 20 tiles, 12 times a second.
  - A blinking caret produced a 3×29 px rect every 0.53 s.
- **Decision:**
  - Stillness is tracked per tile. Tiles that change on almost every frame are marked hot and are only detected on demand.
  - A dirty tile is re-detected only when its content hash changed.
  - Tiny repeating rects get a floor or a per-tile rate limit, tuned in M2 with `hootkey-bench`.

## D-007 · 2026-11-10 · Move rects are not handled

- **Context:** Desktop Duplication can report move rects for scrolled or dragged content, and the plan was to apply them before dirty rects.
- **Measurements:** zero move rects across about 20 minutes on three monitors and two GPUs. That covers driven scrolling, typing, video, dragging a window across all monitors, idle, and mixed use (Spike B).
- **Decision:** the capture backend keeps reporting move rects, since that costs nothing, but the tile cache doesn't use them. Reusing detections after a scroll relies on per-row hashing.

## D-006 · 2026-11-02 · CPU inference is the default path

- **Context:** the brief's GPU path (D3D11 frame → shader → `ort` IO binding) meets a D3D12-only DirectML input, a CUDA copy step, and a laptop panel driven by the Intel GPU. DirectML is in sustained engineering.
- **Options:** zero-copy GPU first; CPU first with GPU as an experiment.
- **Measurements:** none yet. Neverclick, the speed bar, ships a CPU-only ONNX Runtime.
- **Decision:** CPU path first-class; GPU execution providers (TensorRT for RTX, then DirectML) are an M5 experiment decided with numbers.

## D-005 · 2026-11-02 · Development tools in a devcontainer

- **Context:** nothing installed on the Windows host; Dev Containers cannot run Windows containers.
- **Options:** host toolchain; Linux devcontainer with cross-compilation.
- **Measurements:** none.
- **Decision:** Debian devcontainer with Rust 1.99.1, cargo-xwin and cargo-deny. Windows binaries are cross-compiled and run on the host. CI builds natively on all three OSes.

## D-004 · 2026-11-02 · `OverlayRenderer` lives in its own crate

- **Context:** the engine depends on the overlay trait, so it cannot live in `app/`.
- **Decision:** new crate `hootkey-overlay` with the trait and, if Spike A picks native, the native backends. `app/` (Tauri) is created in M1. No numbers.

## D-003 · 2026-11-02 · Spikes live outside the workspace

- **Context:** spikes are throwaway Windows binaries and pull heavy dependencies (Tauri, wgpu).
- **Decision:** `spikes/*` are separate Cargo projects, not built in CI, deleted or archived after their decision. No numbers.

## D-002 · 2026-11-02 · Threads and channels, no async runtime

- **Context:** the hot path must be easy to measure and must not block on an executor.
- **Decision:** std threads, `std::sync::mpsc` and atomics. No numbers.

## D-001 · 2026-11-02 · Monitor-local physical pixels

- **Context:** macOS's global space is in points with a different scale per display; Windows mixes 100% and 150% monitors.
- **Decision:** every element, hint and dirty rect is in its monitor's own physical pixels. Only input injection uses global coordinates, via `Monitor::to_global`. No numbers.

## Not yet decided

- Whether D-011's always-visible overlay costs a full-screen app independent flip, which a PresentMon check would show. Until it's measured, D-011 hides the overlay behind full-screen apps.
