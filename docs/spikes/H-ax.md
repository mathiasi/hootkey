# Spike H: what walking the macOS accessibility tree costs

Status, 2026-11-25: **done, decision accepted** (see "The decision"). What is still open is at the end; none of it changes the walk.

The plan is [M3-spikes.md](../plans/M3-spikes.md), and the tool is [spikes/mac-ax-walk](../../spikes/mac-ax-walk/src/main.rs), run as `mac-ax-walk walk | wake | watch`. It records executable names, roles, counts and times, never titles or text. Raw logs are in its git-ignored `logs/`.

## Against the rule

5 warm rounds per window, on one thread, in ms. Runs 1–4 are 13 windows of 8 apps (65 walks), run 5 is 16 windows of 11 apps (80). Most windows were covered, which shouldn't change what a walk costs. Runs 1–3 are from before the visible walk asked for `AXHeader`:

| Run | Every element, p50 / p95 / max | Visible elements only, p50 / p95 / max |
| --- | --- | --- |
| 1 | 11 / 973 / 1,193 | 22 / 52 / 54 |
| 2 (windows changed, machine busier) | 23 / 1,877 / 2,157 | 33 / 65 / 74 |
| 3 (windows changed) | 12 / 637 / 858 | 14 / 92 / 101 |
| 4 | 10 / 632 / 819 | 13 / 66 / 75 |
| 5 (hands off; load average 26 at its start) | 10 / 2,661 / 3,079 | 13 / 134 / 146 |

- **Every element fails** the 500 ms at p95, in all five runs.
- **One thread per app can't fix it.** Activity Monitor and Notes exceed 500 ms alone, and System Settings does in some runs. All apps together took 2.1–4.9 s on one thread and 0.7–2.7 s with one per app.
- **Visible elements only passes** in all five, by 3.7 times or more.

The machine was in use in runs 1–4, at a load average of 6 to 9. Runs 2 and 5 show how far load moves the numbers: Activity Monitor's full walk took 0.5 to 2.9 s. An M1 Air with other work going on is a fair case, but not a controlled one.

## What it shows

Run 4, ms, p50 (max) of 5 warm rounds. Claude's tree was off in that run, so its row is from run 3.

| Window | Elements, all / visible | Every element | Visible only | App CPU, every / visible |
| --- | --- | --- | --- | --- |
| Activity Monitor | 6,159 / 259 | 563 (575) | 32 (50) | 506 / 29 |
| Notes | 1,170 / 160 | 632 (644) | 18 (31) | 613 / 16 |
| System Settings | 204 / 146 | 602 (819) | 70 (75) | 418 / 31 |
| Claude (Electron) | 1,073 / 837 | 144 (344) | 95 (101) | 112 / 84 |
| Photos | 354 / 287 | 109 (116) | 34 (55) | 76 / 31 |
| Finder | 301 / 279 | 43 (50) | 30 (30) | 37 / 26 |
| Chrome, the browser's own UI | 75–127 / the same | 6–10 (11) | 7–13 (14) | 5–9 / 6–11 |
| TextEdit | 19 / 14 | 8 (9) | 7 (8) | 7 / 6 |
| Safari, with a page (run 5) | 1,123 / 196 | 288 (357) | 61 (93) | 12 / 15 |

1. **The target app pays for the walk,** except Safari, whose own CPU time is small: its page's process presumably does the work, and the spike doesn't see that process (every element answers as Safari). Its CPU time is about 70–97% of the walk's duration in the larger windows. 613 ms of Notes' time per walk would be felt.
2. **One message per attribute is far worse:** 2.6 s for Notes and 1.3 s for Activity Monitor, about 2 to 4 times one message per element.
3. **Off-screen rows are the cost.** Asking tables and outlines for `AXVisibleRows`, and cutting off what is scrolled away, makes Notes 35 times faster.
4. **The visible walk loses nothing that matters,** once a table's `AXHeader` is asked for too (the first version missed 16 column-header and similar buttons). In run 5, judged from geometry:
   - of 1,380 clickable elements, it left out 55 that were scrolled off and 7 inside scroll bars, and none otherwise
   - of 1,541 others (text, images, groups), it left out 58 scrolled off, 6 inside scroll bars, and 21 otherwise: 20 table columns, which are containers for cells it does return, and one text in Activity Monitor
   - so M2's `known` can come from the visible walk: it needs only what can be seen
5. **`AXPress` alone finds little more.** Of the elements no role makes clickable, up to 88 groups (nearly all in Claude) and 8 static texts have a click action.
6. **`AXUIElementsForSearchPredicate` is fast where it works:** 101–123 elements of Claude's page in 4–7 ms, plus 7–12 ms to read them. Chrome's pages weren't in the tree, so it isn't tried there yet.

### Which accessibility window is which

Process and bounds are ambiguous for Chrome: six accessibility windows shared the bounds of four on screen. Taking the n-th of them for the n-th on screen was right for all four, each time (checked with the private `_AXUIElementGetWindow`, which plan question 5 allows for this). That is one app. Windows of other Spaces may break it.

### Occlusion

- The window list takes 0.4 ms at p50 (up to 7 ms).
- Asking for the element at a point takes 0.3–1.0 ms at p50, 1.4–6.5 ms at p95 and up to 35 ms, for each point.
- The two agreed for every point in runs 1, 3, 4 and 5 (226, 203, 289 and 187). In run 2 the front window changed and only 55 of 152 did.
- **So the window order decides,** as M1's occlusion check does with rectangles, and the per-point call isn't used on the hotkey path.

### Outside windows

- **Menu bar:** one app's menu bar is 282–944 elements, with all its menus, and takes 80–570 ms. Only its first level should be walked.
- **Status items** have no windows in the window list. 69 clickable elements in 8 of 511–604 processes (75 in run 5), 0.8–2.2 s to ask all of them. 54 of the 69 are inside Amphetamine's closed menu, so only the first level counts. It can be done once and cached.
- **Dock:** 25 elements, 15 ms, with stalls of 498 and 977 ms.
- **Notification Centre:** 225 elements, none of them clickable by role.
- **Desktop widgets** are in the window list, far below normal windows.

## Switching a tree on

One run per app, on the windows open, with the attributes put back after each.

| App | Untouched | `AXManualAccessibility` | `AXEnhancedUserInterface` |
| --- | --- | --- | --- |
| Safari | full from the second query | not needed | not needed |
| Claude | on already | switches it on (4 s after `rewake`) | returns an error (-25208), on after about 3 s |
| Obsidian | 10 elements | 589 after 1 s | the same error, 589 after 1 s |
| Chrome | 136, the browser's own UI | not supported | the same error, 1,916 after about 3 s |
| Spotify | 16–17 | not supported | the same error, no effect in 5 s |

- **An error doesn't mean no effect.** `AXEnhancedUserInterface` reported -25208 (not implemented) every time, and worked in Chrome, Obsidian and Claude.
- **On is slow the first time** (1–3 s), so it must happen when an app comes up, not at the hotkey.
- **Walking the woken page:** Chrome 148 ms with the visible walk (187 ms for the first of three), Obsidian 29–34 ms.
- **Windows stayed where they were,** and the apps' own CPU at rest stayed within noise (0–2.5% of a core). Animations weren't measured.
- **Obsidian is mostly unlabelled:** 589 elements, 5 clickable by role. What its actions add wasn't measured.
- **Spotify is a candidate for a poor tree** on the Mac.

**Side effect found.** Claude's tree was already on before the run, though `AXManualAccessibility` read `false`. Putting that `false` back switched it off: 1,072 elements became 14, and stayed so until `mac-ax-walk rewake` put it back on. `wake` now leaves alone apps whose tree is on. So **what the attribute reads isn't the tree's state**, and Hootkey must never write it back blindly. After the last run, every app's element count was as before, and Claude's attribute reads `true` where it read `false` (a restart of Claude clears it).

## What signals a change

`watch` for 7 minutes of normal use (22:01, 2026-11-25): the front window is re-walked (visible walk) every 250 ms or so, and the notifications its app sent in between are counted. As in Spike C, a tick is "changed" if at least 10%, and at least 3, of the clickable elements differ.

| App | Ticks | Changed | Changed with a notification in the same tick | Unchanged ticks that had one | Walk p50 / p95 / max, ms |
| --- | --- | --- | --- | --- | --- |
| Safari | 150 | 38 | 34 | 62 of 112 | 41 / 204 / 646 |
| Chrome (own UI only) | 925 | 31 | 21 | 124 of 894 | 25 / 37 / 183 |
| Finder | 38 | 8 | 8 | 8 of 30 | 69 / 82 / 83 |
| Claude | 152 | 6 | 4 | 38 of 146 | 150 / 305 / 1,013 |
| System Settings | 2 | 1 | 0 | 1 of 1 | 38 / 97 / 97 |

- **67 of 84 changes (80%) came with a notification in the same tick;** Spike C saw 18 of 21 (86%) on Windows. 13 of the 17 others had one within a second, but a busy app would have had one anyway, so that proves little.
- **They are noisy:** 14–55% of the unchanged ticks in the apps with many ticks had one too. Safari's `AXLayoutComplete` fired in 57 of 112 unchanged ticks.
- **Useful ones:** `AXTitleChanged`, `AXValueChanged`, `AXFocusedUIElementChanged`, `AXUIElementDestroyed`; Finder's `AXRowCountChanged` (7 of 8 changes); Safari's `AXLayoutComplete` (28 of 38).
- **Menus:** a menu was open in 26 of Safari's ticks, and `AXMenuOpened` came in 2. How many menus were opened wasn't recorded, and neither was what their elements look like in the tree.
- **A walk can stall with its app:** up to 1.0 s in Claude and 0.6 s in Safari, so it must stay on its own thread with the 2 s timeout.
- WindowManager became the front window once, and refused most notifications. It isn't a window to walk.

## The decision

Accepted on 2026-11-25. It goes into `DECISIONS.md` under the next free number when this branch merges, so that it doesn't clash with the Windows branch's.

- **The walk asks for visible elements only:** `AXVisibleRows` and `AXHeader` of tables and outlines, `AXVisibleChildren` of lists, and nothing below what is scrolled off or a leaf. D-013's other rules stay: background walks, never on the hotkey path, at most one in flight per window, at least 500 ms between two.
- **Several attributes per message.** One per message is 2 to 4 times slower.
- **M2's `known` comes from the same walk,** which returns text as well.
- **Occlusion by window order,** not by asking for the element at each point.
- **Which window is which:** process, bounds and order, with `_AXUIElementGetWindow` as a check in the spike only. Right for every ambiguous window so far, all of them Chrome's.
- **Notifications schedule walks, as D-013's WinEvents do,** with the same debounce, and the front window is also walked again after 2 s without one, since about one change in five came with none.
- **Trees that are off are switched on when an app comes up:** `AXManualAccessibility` first, `AXEnhancedUserInterface` if that isn't supported, for the Chromium and Electron apps that a user lists, with Chrome by default. Only where no web area is in the tree, never written back, and off in the config for anyone who notices a side effect. The attributes are private, so a macOS or app update can break this, and then those apps get no hints inside pages.
- **Window layers other than 0, and WindowManager's windows, are skipped** when looking for the front window.

## Open

- **Change signals in Chrome's pages:** its tree was off during `watch`, so its numbers cover the browser's own UI only.
- Finder was in front for only 38 ticks, and nothing was recorded for Obsidian or Spotify.
- Uncovered windows: the run was hands off, but Claude's window covered the Dell.
- WhatsApp (no window on screen), and Photoshop or Lightroom
- `AXUIElementsForSearchPredicate` in Chrome
- what turned Claude's tree on in the first place, and what `AXEnhancedUserInterface` does to animations
- windows of other Spaces, and the cost of matching them
