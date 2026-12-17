# Spike F: what accessibility misses

Status, 2026-11-27: done. The rule for `known` is C, and the app for M2's done check is Bambu Studio, both chosen by the user the same day; the decision is D-027. M2's step 2 in [PLAN.md](../PLAN.md).

The tool is `spikes/gaps`, run as `out\windows\gaps.exe measure|collect|report|redraw` from the repository's root. Its `collect` has since moved to `hootkey-bench collect` (M2's step 3), with the same rules and format; the spike keeps `measure`, `report` and `redraw`.
- It lists the windows a hint could be on, as `hootkey-a11y` does, and walks every visible one with Hootkey's query, twice (Chromium apps return a skeleton at first, D-013), with Hootkey's 2 s timeout.
- For each window, it measures the share of its visible area that is a **gap**: covered by no element that a rule counts as known. It counts pixel by pixel, with what other windows cover cut away, so the numbers are exact for the rectangles the apps report.
- It sends no input and changes no window. Its logs, in `spikes/gaps/logs/` (git-ignored), carry executable names, window classes, rectangles, control types, counts and times: never titles, element names or text.

## The rules

All three decide from what one walk already caches (bounds, control type, enabled, four patterns), so none adds a UI Automation call. "Inside" is by bounds: the walk is one flat `FindAll`, without parents.

| Rule | Counts as known |
| --- | --- |
| Clickable only | What M1 hints, any size. Not a candidate: the floor. |
| A, the plan's starting rule | An element under a quarter of its window that is clickable, or has no smaller element inside it. |
| B | Every element under a quarter of its window, containers too. |
| C | A, plus Text and Edit elements of any size, whatever is inside them, and Document elements of any size with nothing inside. |

C first required Text and Edit to have nothing inside them too. VS Code showed that this was wrong (below), so C was changed after run 2. The tables use the changed C, recomputed from the logs.

## The runs

Three arranged runs on 2026-11-27, with one target app maximised on each monitor, and the user hands-off from a 15 s delay until the screenshots were taken. Plus a smoke run before them, of the desktop as it was. On the laptop panel (150%) were Chrome (run 1), Outlook (run 2) and Bambu Studio (run 3). The other two monitors are at 100%.

| Run | Left monitor | Middle monitor | Laptop panel | In front | Walks, all windows |
| --- | --- | --- | --- | --- | --- |
| 1 | Fusion 360 | Bambu Studio, its update dialog open | Chrome | Bambu's update dialog | 1.29 s, 9 windows |
| 2 | VS Code | Slack | Outlook | Outlook | 0.59 s, 6 windows |
| 3 | File Explorer | Chrome | Bambu Studio | Chrome | 1.21 s, 6 windows |

No window opened, closed or moved during any run. No walk timed out or failed.

## Results

Gap, as a share of each window's visible area. Largest: the window's largest connected gap under C, in whole cells of 8 logical px, as a share of the same area, and its bounding box.

| Window | Run | Visible | Elements | Clickable | Walk | Clickable only | A | B | C | Largest, C |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Bambu Studio | 3 | 3.89 MP | 140 | 41 | 238 ms | 98.1% | 87.9% | 70.6% | 87.9% | 75%, 2544 × 1476 |
| Bambu Studio, under its dialog | 1 | 3.19 MP | 212 | 67 | 301 ms | 90.2% | 82.3% | 62.9% | 82.3% | 79%, 2560 × 1360 |
| Bambu Studio's update dialog | 1 | 0.37 MP | 54 | 18 | 54 ms | 7.6% | 55.7% | 26.8% | 39.3% | |
| Fusion 360 | 1 | 3.21 MP | 331 | 76 | 85 ms | 1.7% | 69.3% | 67.6% | 69.3% | 67%, 1856 × 1160 |
| Fusion 360's browser panel | 1 | 0.34 MP | 9 | 9 | 5 ms | 0.0% | 86.7% | 86.7% | 86.7% | |
| VS Code | 2 | 3.56 MP | 156 | 97 | 31 ms | 0.0% | 93.2% | 89.9% | **6.2%** | 1% |
| File Explorer | 3 | 3.56 MP | 335 | 281 | 105 ms | 64.1% | 62.8% | 38.5% | 62.8% | 59%, 2560 × 1392 |
| Chrome, in front | 3 | 3.56 MP | 495 | 265 | 222 ms | 50.8% | 48.0% | 41.1% | 48.0% | 43%, 2560 × 1264 |
| Chrome, not in front | 1 | 3.91 MP | 406 | 225 | 139 ms | 38.2% | 34.1% | 22.7% | 34.1% | 26% |
| Outlook | 2 | 3.91 MP | 309 | 118 | 150 ms | 14.5% | 13.6% | 4.8% | 13.6% | 4% |
| Slack | 2 | 3.56 MP | 324 | 219 | 54 ms | 0.0% | 12.8% | 5.9% | 12.8% | 5% |
| Taskbars, 9 windows | 1–3 | 0.12–0.18 MP each | 24–33 | 19–26 | 14–21 ms | 49–66% | 49–66% | 49–66% | 49–66% | the space between icons |

Each app was measured in one arrangement, Chrome and Bambu Studio in two: n = 1 or 2 per app, so only large differences count.

What the pictures of the gaps show (checked by eye on 9 of the 27, with the user's OK):

1. **Bambu Studio has the poorest tree.** Under A and C, nearly all of it is a gap: the 3D plate, the tab bar, the toolbar above the plate, the icon column beside it, and the labels and section icons of the settings panel. Its text fields, check boxes and a few buttons are known: 41 clickable elements in the whole window in run 3. B covers the settings panel as one container (it is under a quarter of the window), and so also hides the icons in it that the app doesn't report.
2. **Fusion 360 reports its interface, but not its 3D view.** The toolbar, data panel, browser tree and timeline are known. The gap is the 3D view, with the ViewCube and the view toolbar at its bottom inside it: those two are drawn and not reported. Its browser panel is a separate window over the 3D view, and most of it is the 3D view seen through it.
3. **VS Code reports its editor as one Text element** over 87% of the window, with a pattern (so M1 already gives it one hint). Its hidden input field and its find box lie inside it, so it isn't a leaf, and A and B leave the whole editor as a gap: vision would put hints on the code's words. C counts it, and leaves 6%: the title bar and the activity bar's background.
4. **In Chrome, File Explorer, Outlook and Slack, the gaps are background.** On a page, the text, links and buttons are known, and the gap is the space between them. In File Explorer it is the empty space beside the file list's columns. In Outlook and Slack, margins.
5. **B is smaller everywhere, but only by covering containers.** In these apps what B adds is background, and in Bambu Studio it hides unreported controls. Background costs vision little: it rarely changes, and nothing is found in it.

### Where the reported bounds are wrong

The pictures checked by eye show two elements reported far larger than what is drawn, which count as known where they aren't. The other pictures weren't searched for more:
- **Bambu Studio's update dialog shows a release-notes page, which is reported a second time in the main window's walk,** as part of its subtree. One group of it is 645 × 11,698 px, the whole page scrolled out. Clipped to the main window, its part below the dialog, 645 × 418 px or 0.27 MP of the 3D plate, counts as known under A and C. In the dialog's own walk it is clipped to the dialog, and does no harm.
- **File Explorer's address and command bar is reported as a clickable group of 1650 × 380 px,** which reaches about 290 px down over the file list. There it covers empty space, so it costs nothing in this run.

The plan's risk "gaps may be wrong" is real, then, but small in these runs. A fix for the first kind: drop from a window's walk the elements of an owned window, which is walked on its own. That needs the tree order, and whether one `FindAll` returns elements in tree order isn't checked.

### What vision would read

A tile counts here when it holds at least one whole 8 × 8 logical px cell of gap. Any target of 16 × 16 px holds one; the slivers between elements don't.

| Run | Tiles with a gap under C | of |
| --- | --- | --- |
| 1 | 189 (79, 80, 30) | 208 |
| 2 | 103 (39, 41, 23) | 208 |
| 3 | 182 (76, 66, 40) | 208 |

Gaps spare few tiles: 50–91% of them hold one, because background counts. So the gaps cut what vision may hint, but they won't cut what the background loop reads much. What it reads is set by which tiles change (D-008, D-009).

### Things found on the way

- **No timeout in Fusion 360:** 85 ms per walk. Hootkey's logs since 2026-11-14 have 30 walks of it that timed out or found it hung; when, and doing what, isn't known.
- **One Chrome window reported nothing of its page.** In the smoke run, a Chrome window on the left monitor, not in front, returned 124 elements in both walks, and its page area, 2560 × 1264 px, was one gap under every rule. In run 1, a Chrome window on the laptop panel, also not in front, returned its page (406 elements). Why the first didn't isn't known. M1 can't give hints on such a page either.
- **Some apps report one clickable element over the whole window:** Slack, Claude and VS Code have a group or text with a pattern that covers it. So "clickable only" reads 0% for them, and M1 gives each of those one hint.
- **A GDI screenshot of all three monitors took 172–224 ms,** with no Direct3D device.

## The first corpus

`collect` saves each monitor as PNG, every element of every visible window as a COCO box (the brief's format), and a picture of the gaps under each candidate rule, into `corpus/local/<time>-<label>/`. That folder is git-ignored, and it has its own `.gitignore` that ignores everything in it, so its pictures can't be committed from a branch whose `.gitignore` doesn't list it yet. It writes only when the user runs it (open question 3).

- 3 runs, 9 monitor images, 2,956 boxes, 1,584 of them clickable; 30 MB, in the main checkout's `corpus/local/`, never committed.
- Each box has, besides COCO's fields: its window, its control type, whether M1 hints it, whether it is a leaf, which candidate rules count it as known, and how much of it shows. Categories are M1's roles for clickable elements (button 612, other 362, edit 212, link 140, list item 100, tree item 91, tab 36, menu item 26, check box 3, radio button 2), and text 384, image 195, other leaf 258 and container 535 for the rest.
- `redraw` draws the pictures and annotations again from a run's saved images, after the rules change. Runs 1 and 2 were redrawn after C changed.

## The decision

[D-027](../decisions/2026-11-27-D-027.md):
- **`known` is rule C.** It is A where A works, and the only rule that keeps vision off a large text area such as VS Code's editor. B covers more, but what it adds is background, and in Bambu Studio it hides unreported controls.
- **M2's done check is Bambu Studio,** whose tree leaves real buttons out: its tabs, the toolbars around the plate and the settings panel's icons. Fusion 360's gap is mostly the 3D model itself, with two unreported controls in it.

## Not measured

- **What is in the gaps:** whether vision finds targets there, how many hints that adds, and how many of them are wrong. That is step 3, on this corpus.
- **Other states of each app:** one or two arrangements each, one moment each. Bambu Studio's Preview and Device tabs, Fusion 360's other workspaces, dialogs and menus weren't measured.
- **A remote desktop or canvas app:** none is in use here. The canvas test page of the done check is drawn in a browser; how Chrome reports a page's `<canvas>` wasn't measured. C counts a Document only when nothing is inside it, so a page with a canvas in it doesn't hide the canvas, unless the canvas itself is reported as Text or Edit, which wasn't seen.
- **The cost of making gaps in Hootkey:** the spike counts pixels; Hootkey will cut rectangles, and that cost comes in step 8.
- **Why one Chrome window reported nothing of its page,** and why Fusion 360 timed out before.
- **Whether `FindAll` returns elements in tree order,** which the fix for owned windows needs.
- At 150%, only one window per app was measured (Chrome, Outlook, Bambu Studio).
