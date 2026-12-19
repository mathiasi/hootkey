# The classical detector, measured

Status, 2026-12-01: M2's step 3 is built and measured, looked at by eye in Bambu Studio, and given two more rules, which the user chose after the look (below, "Two more rules"). The user then chose to go on to step 4 the same day ([PLAN.md](../PLAN.md), step 3). The results before "Two more rules" are the first version's.

## What was built

- **`hootkey-vision::classic`**, our own loops on plain slices, no model, tested on all three OSes:
  1. Luma, and an edge wherever a pixel differs from its right or lower neighbour by at least 12 (10 on tiles downscaled from 150%). Only the size of the difference counts, so a dark theme gives the same edges as a light one; a unit test inverts a tile and gets the same detections.
  2. Edges to 8-connected components, labelled by runs, each with its box. An **outline** is a component that reaches all four sides of its box and has almost nothing inside: a button, a field, a check box, or a panel if it is larger than 480 × 64 logical px.
  3. **Text:** the other components up to 40 px tall, merged sideways into words (gaps up to a fifth of the height), and words into lines (up to three quarters). Since 2026-12-01, two icon-sized shapes join only when nearly touching, and a line that is mostly icon-sized shapes is a toolbar, split into its icons.
  4. **Rules** by size, aspect and nesting, one confidence each, so the bench can tell which rule made a hint:

     | Rule | Confidence |
     | --- | --- |
     | Outline of a control's size with text or an icon inside: its contents get no hint of their own | 0.85 |
     | Empty square outline up to 24 px: a check box | 0.7 |
     | One compact shape on its own, or short bars stacked (a menu or list icon): an icon | 0.6 |
     | Empty outline twice as wide as tall: a field | 0.55 |
     | Short line of text on its own or in a list: a label, menu entry, tab or link; since 2026-12-01 not if every word of it is taller than 24 px | 0.5 |
     | Other empty outline | 0.4 |
     | Long line on its own | 0.35 |
     | Long lines above each other: prose | 0.2 |

     An outline that holds lines above each other, other outlines, or three things in a row (two if a tile's edge cuts it) is a panel or a toolbar: its contents get the hints. Words are returned too, at 0.3, and aren't hints in M2.
- **`hootkey-tilecache`:** `pixels::downscale` (area average from physical to logical pixels; a plain copy at 100%), `pixels::hash` (xxh3), and `seams::join`, which joins an element found twice in the overlap, and one cut in two by a tile edge.
- **`hootkey-core::merge::keep_vision`**, the plan's merge rule: a box is dropped below the threshold, if its click point is in no gap or on a known area, or at an IoU of 0.5 with a known area; the rest most confident first, at most 200 per monitor. Step 8 wires it in.
- **`hootkey-a11y::win::inspect`:** the provider's own window list and walk, public, so `collect` uses Hootkey's query instead of a copy.
- **`hootkey-bench`:**
  - `run` puts every image of the fixtures or the corpus through what Hootkey will do (per tile: downscale, hash, search; then seams and merge), times each stage, and scores it. `--draw` writes pictures and each image's hints (positions and rules only); for the corpus they go into the git-ignored `corpus/local/`.
  - `gate`, for CI: the base commit's bench and this one, built on the same runner and run in turns (5 each). It fails if searching a tile, or all tiles of a monitor, is more than 20% slower at p50, or if one target fewer is found. That is how it was built; since 2026-12-18 it checks more ([PLAN.md](../PLAN.md), "Bench and fixtures").
  - `collect`, moved here from Spike F's tool with its rules (A, B, C and "clickable" flags per box): only when you run it, into `corpus/local/`, which has its own `.gitignore`. It never commits pixels.
  - `fixtures`, which turns the fixture pages' own truth into COCO with the same rules.
- **Fixtures**, committed: two pages of our own, light and dark, at 100% and 150%, rendered in headless Chrome by `scripts/fixtures.ps1`: 8 images, 0.9 MB.
  - `elements.html`, drawn as normal elements: 71 targets (links, tabs, a toolbar, a form, buttons, cards).
  - `canvas.html`, drawn on one canvas, the done check's page: 100 buttons in ten styles (filled, outlined, flat, tabs, framed and flat icons, icon and text, pills, check boxes, a segmented strip), row captions, prose, and a shaded "3D view" with nothing to click. Its window is marked blind, so nothing on it is known.
  - The truth is each page's own layout, the boxes Chrome hands its accessibility tree, not a UI Automation walk of the page. A check box or radio is its whole label, as native apps report one.
- **Golden files** in `crates/hootkey-bench/fixtures/golden/`: every detection on every fixture, and its score. `HOOTKEY_UPDATE_GOLDEN=1 cargo test -p hootkey-bench` writes them again.
- **CI:** a `bench` job prints the fixtures' report into the run's summary on every push, and runs the gate on every pull request. This pull request's base has no bench, so its gate is skipped; the first comparison comes with the next one.

## How it is scored

From the plan: **recall** is the share of accessibility's targets with a detection's click point inside, and **extras** are detections whose click point is in no element. A target is an element M1 hints, smaller than a quarter of its window, at least half of it showing, and at least 6 logical px each way. An element is a target, or anything rule C counts as known. The threshold for showing a hint is 0.5.

**Since 2026-12-18,** each detection after the first on the same element is an extra too. The numbers here are from before that. On the same detections, the 8 fixtures' 3 extras became 75, and the 3 among their hints in gaps became 43. Recall didn't change.

Inside a gap, accessibility has no truth: rule C makes a gap of everything it knows nothing about. So the corpus gets two numbers per app:
- **Recall as if blind:** the detector over whole windows, scored against what accessibility does report there. It says how much of an app's drawn controls these rules find, not what they find in its gaps.
- **Hints in gaps:** what the merge keeps under rule C, the hints vision would add. Every one of them is an extra by the definition above, right or wrong, so only a look tells which are right.

## Results

### Fixtures, 10 rounds

| Page | Images | Targets per image | Found | Extras | Hints vision adds |
| --- | --- | --- | --- | --- | --- |
| Canvas | 4 | 100 | 100 on each | 0, 3, 0, 0 | 119–122 each: every button has at least one; 0–3 are on nothing, the rest are second hints on a button or on the page's own text |
| Elements | 4 | 71 | 69 on each | 0 | none: accessibility knows the whole page |

- The two misses on the elements page are links inside prose: the detector sees one line of text and can't tell the link's colour.
- **The rules were tuned on these pages while they were written**: the first version found 91 of the canvas page's 100 buttons with 69–241 extras per image, and 82% on the elements page. So the fixtures flatter the detector; the corpus is the fair test.

### The local corpus: Spike F's 3 runs, 9 monitor images

Per app, over every window of it in the 3 runs. Hints in gaps by the rule that made them.

| App | Windows | Targets | Found as if blind | Hints in gaps | Of them labels | Icons | Outlines |
| --- | --- | --- | --- | --- | --- | --- | --- |
| **Bambu Studio** | 3 | 106 | 78 (74%) | **173** | 113 | 48 | 12 |
| Fusion 360 | 3 | 63 | 41 (65%) | 34 | 12 | 22 | 0 |
| Chrome | 2 | 489 | 271 (55%) | 12 | 8 | 4 | 0 |
| File Explorer, taskbars included | 10 | 473 | 368 (78%) | 11 | 6 | 4 | 1 |
| Outlook | 1 | 118 | 97 (82%) | 5 | 3 | 2 | 0 |
| VS Code | 1 | 87 | 62 (71%) | 2 | 1 | 1 | 0 |
| Slack | 1 | 217 | 143 (66%) | 1 | 0 | 1 | 0 |
| All | 21 | 1,553 | 1,060 (68%) | 238 | 143 | 82 | 13 |

Bambu Studio's 173 are 86 on the middle monitor in run 1 (the main window and its update dialog) and 87 on the laptop panel in run 3.

Found as if blind, by kind of control: list items 89 of 99 (90%), tree items 77 of 91 (85%), tabs 35 of 36, buttons 435 of 611 (71%), fields 145 of 212 (68%), links 90 of 139 (65%), menu items 16 of 26, other clickables 171 of 334 (51%).

By threshold, all 9 images:

| Threshold | Found as if blind | Hints in gaps |
| --- | --- | --- |
| 0.5, labels shown | 1,060 of 1,553 (68%) | 238 |
| 0.55, no labels | 527 (34%) | 95 |
| 0.7, filled outlines and check boxes only | 103 (7%) | 7 |

What this says:
- **Outside Bambu Studio and Fusion 360, vision adds few hints:** 31 over 15 windows. Spike F found by eye that those apps' gaps are background, so these are most likely wrong, but they weren't looked at.
- **In Bambu Studio it adds 173**, 113 of them on lines of text. Spike F saw unreported tabs, toolbars, an icon column, and the settings panel's labels and section icons in its gaps. Tabs are text and get a hint that way; the settings panel's labels can't be clicked, and the rules can't tell them apart. Which of the 173 are right isn't known yet: the pictures are ready for a look (below).
- **Half of what the detector finds is text.** Without labels it finds 34% of real controls, not 68%. Words in a line say nothing about whether the line is clickable.

### A look at Bambu Studio's hints, 2026-12-01

With the user's OK, I looked at both Bambu Studio images (run 1's middle monitor at 100%, run 3's laptop panel at 150%): every hint enlarged on a numbered sheet, and the toolbar, side panel and plate edges at full size. One person's judgement, from how things look, nothing clicked; n = 2 images of one arrangement.

| | Run 1 | Run 3 | Both |
| --- | --- | --- | --- |
| Hints in gaps | 86 | 87 | 173 |
| On a control, or part of one | 28 | 20 | **48 (28%)** |
| On nothing that clicks | 54 | 62 | **116 (67%)** |
| Can't tell | 4 | 5 | 9 |

- **Where the wrong ones are:** 80 on the 3D model, the bed and the axes (this model carries raised lettering, which the text rules take for labels), 31 on the settings panel's labels, which accessibility doesn't report, and 5 on group frames, between two icons, or on the plate's thumbnail.
- **By rule:** labels 25 right of 113, icons 19 of 48, filled outlines 4 of 6, fields 0 of 6.
- **What it finds of what accessibility misses:** of about 68 unreported controls I could pick out over the two images (the toolbar above the plate, the plate's icon column, its name and thumbnail icons, the view cube, its fit button, a notification's close button, a small icon by the tabs), 34 have a hint's click point on them. The plate's icon column: 9 of 10. The view cube and the buttons near it: all. **The toolbar above the plate: 12 of 44 icons**, because icons 10–20 px apart join into one long line of text, and that line gets one hint in its middle. Of the 48 right hints, 41 are on those 34 controls (7 of them a second hint on one), and 7 are on other controls: a dialog's scroll bar, units inside fields, a spin button.
- So in the done check's app, **the classical rules put about 2.4 wrong hints on screen for each right one, and miss about half of what's missing.** Two causes account for most of it: the 3D scene, and toolbars joined into lines.

### Two more rules, 2026-12-01

Chosen by the user after the look: one rule for each cause, then the same measurement.

1. **Toolbars:** two icon-sized shapes (at least 14 px tall, at most 1.5 times as wide) join into one word only when they nearly touch (a tenth of their height), and a line whose icon-sized words cover at least half its width is split into its icons. A text line keeps its short words.
2. **The 3D scene:** the plan was to keep text and icon hints out of areas shaded like a rendered scene. Measured on the hints judged by eye, it doesn't work here: the share of pixels a little different from a neighbour, around each hint, is 0.01–0.28 for right ones and 0.00–0.58 for those on the model, half of them under 0.10, since Bambu Studio draws its model flat; pixels with no difference at all overlap as much. Thin slivers don't tell them apart either (15 wrong, 14 right). What does: the model's lettering is 23–88 px tall, a control's text 13–17 px. So the rule is **no label for a line whose every word is taller than 24 px** (headings and lettering), and an icon with a short label beside it keeps its hint.

Bambu Studio's two images, judged as before: hints that didn't change keep their verdict (an IoU of at least 0.8 with one judged before), and the 47 new ones were judged on new sheets.

| Bambu Studio, 2 images | First version | With the two rules |
| --- | --- | --- |
| Hints in gaps | 173 | 182 |
| On a control, or part of one | 48 (28%) | **73 (40%)** |
| On nothing that clicks | 116 (67%) | **100 (55%)** |
| of them on the 3D model, bed and axes | 80 | 65 |
| of them on settings labels | 31 | 31 |
| of them elsewhere | 5 | 4 |
| Can't tell | 9 | 9 |
| Unreported controls with a hint, of about 68 | 34 | **58** |
| of them toolbar icons, of 44 | 12 | **36** |
| Wrong hints per right one | 2.4 | 1.4 |

- The 8 toolbar icons still missed: one in both images that shares its hint with the icon beside it, a stack-of-bars icon in both, and 4 others once each, one of them greyed out.
- All other apps over the corpus, as if blind: 1,108 of 1,553 targets (71%, was 68%); buttons 487 of 611 (80%, was 71%). Hints in gaps: 245 (was 238): Bambu Studio 182, Fusion 360 35, and 28 in the other five apps (was 31).
- Fixtures: no detection changed; the golden files are the same.
- Time: the same. In turns on the corpus, 4 rounds each: search per tile 132 µs before and after, all tiles of a monitor 14.7 and 14.5 ms at p50. In turns on the fixtures, 7 each: search 1.02 times the first version.
- **What's left in Bambu Studio:** 65 hints on the model and bed, which no rule here tells from icons, and 31 on settings labels, which look like any clickable text. The labels each sit left of a field accessibility knows, in the same row, which only the merge can see (step 8).
- Chrome's recall is the lowest (55%): its pages are mostly text, links inside text, and controls without frames.

### Stages, on the corpus, 10 rounds

Release build, one thread, on this machine while it was in use.

| Stage | Per | p50 | p95 | n |
| --- | --- | --- | --- | --- |
| downscale | tile | 11 µs (100%: a copy) | 419 µs (150%) | 6,240 |
| hash | tile | 8 µs | 10 µs | 6,240 |
| search | tile | 123 µs | 210 µs | 6,240 |
| seams | monitor | 277 µs | 564 µs | 90 |
| merge | monitor | 17 µs | 67 µs | 90 |

**Open question 4, a whole monitor's tiles on one core:** 10.0–16.0 ms for the six 2560 × 1440 images at 100% (84 tiles each), and 21.2–23.2 ms for the three laptop-panel images at 150% (40 tiles, each downscaled from 384 × 384 px), p50 over 10 rounds each. The p95 over all 90 runs is 24.0 ms. That is under the 50 ms bar, so scroll offsets stay out of M2. At 150% most of the time is the downscale: about 0.4 ms of each tile's 0.55 ms.

Downscaling, hashing and searching 3 tiles at the hotkey takes under 2 ms at p95; the rest of the 10 ms budget is for reading them, which Spike G measures.

### Seams and tile size

Searched as one image, the 9 monitors have 1,637 elements; 108 of them (6.6%) have no match at an IoU of 0.5 among the tiles' joined results. That counts rules that decide differently on a part, not only cuts. The tile size is step 6's to pick; on this corpus, 5 rounds each:

| Tile / overlap, logical px | Found as if blind | Hints in gaps | Lost at seams | All tiles, 100% | All tiles, 150% | Search per tile, p50 |
| --- | --- | --- | --- | --- | --- | --- |
| 192 / 32 | 1,058 | 250 | 206 | 9.8–16.0 ms | 24.8–25.8 ms | 68 µs |
| 256 / 32, now | 1,060 | 238 | 108 | 10.2–16.8 ms | 22.1–24.2 ms | 126 µs |
| 256 / 64 | 1,046 | 268 | 128 | 12.5–20.6 ms | 28.9–30.0 ms | 124 µs |
| 320 / 32 | 1,084 | 216 | 90 | 8.9–14.1 ms | 20.2–21.7 ms | 200 µs |
| 384 / 48 | 1,063 | 197 | 97 | 11.3–17.1 ms | 23.5–25.7 ms | 280 µs |
| 512 / 64 | 1,091 | 206 | 49 | 11.7–19.7 ms | 26.3–27.9 ms | 517 µs |

320 / 32 is a little better than today's 256 / 32 on everything but the time per tile. The differences are small on 9 images.

## Not measured

- **Whether the hints in gaps are right**, outside Bambu Studio (above): Fusion 360's 34 and the 31 in the other apps weren't looked at. Pictures are in `D:\private\hootkey\corpus\local\detections\<run>\m0–m2.png` (git-ignored): gaps tinted magenta, accessibility's targets green if found and red if not, detections thin blue, the hints in gaps thick orange with a dot on the click point. Beside each, `m*-hints.json` lists the hints' positions and rules, without pixels or text, and the Bambu Studio runs have the numbered sheets used for the look.
- **Recall inside real gaps:** there is no truth there without labelling by hand.
- Reading tiles from the GPU (Spike G), hot tiles, the deadline at the hotkey.
- Other states and apps, as in Spike F; a remote desktop; a canvas in a real app (only our page).
- Timing on another machine, or on macOS and Linux: there, only the unit and golden tests run, in CI. One run of 10 rounds here, with other apps running.
- How accessibility reports the fixture pages: their truth is their own layout.
- Words: returned, not scored.
