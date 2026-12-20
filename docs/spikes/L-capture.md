# Spike L: ScreenCaptureKit for vision

Status, 2026-12-04: done. The decision is D-050, accepted by you the same day:
- Vision's streams capture at the display's points, not its pixels.
- A read uses the stream's newest complete frame, held, not a copy of our own or a screenshot. Tiles are read as their bounding box, row by row.
- Hootkey's own windows are left out of vision's filter. [D-n8e97](../decisions/2026-12-19-D-n8e97.md) changed this on 2026-12-19.
- Capture parks after 60 s without input by stopping its streams, not by slowing them.
- It closes 2 s into a full-screen app, as D-038 does on Windows.
- It stops on a lock and on display sleep. Display sleep ends a stream, so after it, it opens new ones.

**The detector found the same at points as at pixels:** 338 of the pages' 342 targets, on both displays. At points a page's tiles took a quarter of the time, and a stream's frames a quarter of the memory. **Holding the newest frame, the 16 tiles' box was read in 4.1 ms at p95 at points while scrolling** on the Dell, and the stream lost no frames. A copy of our own was as fast, but cost 15–30% of a core while scrolling. A screenshot per read took 48–88 ms. **An open stream on a still screen cost about 0.85 points of a core**, mostly in `replayd`, and macOS showed its recording indicator all the while. Stopped, it cost nothing.

**With our app left out of the filter, our hints still dirtied nearly the whole display at each show and hide, but no pixel under them changed.** **A full-screen video cost about 14.5 points of a core more with a stream open,** mostly in WindowServer. **A lock didn't pause the stream, and display sleep ended it.**

This is M3's step 9 in [M3.md](../plans/M3.md).

The tool is `spikes/mac-capture`, an app of its own, run by `spikes/mac-capture/run.sh` on the Mac:
- It has its own Screen Recording grant, which you gave it.
- `run.sh` copies the app to the internal disk and starts each part with `open`. A new app may not read files on an external disk. `caffeinate` keeps the Mac and its displays awake.
- Each part opens its own `SCStream`s, one per display, and logs every frame's status, dirty rects and times.
- Scenes are our own page, `pages/scenes.html`, in Chrome app windows on throwaway profiles. The video is macOS's own, the default wallpaper's 60 s `Golden Gate.mov`.
- **A grey curtain:** a plain window of ours at normal level covers each display during the measures. Apps' windows go under it, so they don't count. Without it, the Claude app's window on the Dell changed about 35 times a second while a session ran.
- Its logs, in `spikes/mac-capture/logs/` (git-ignored), hold counts, rects, times, statuses and executable names. Pixels stay in memory, except our own pages' captures for the detector. `summarize.py` makes the tables.

The machine: an M1 Air at 60 Hz on macOS 27.2.1, with two displays:
- **The Dell:** the main display, 3008×1692 points at 2×, so 6016×3384 pixels.
- **The built-in display:** 1680×1050 points at 2×, so 3360×2100 pixels.

Hootkey ran throughout as you use it daily: Part A's build from `~/Applications`, without vision, up since 07:19. The dev container's virtual machine ran too, at about 31% of a core.

## The runs

All on 2026-12-04, approved by you.

| Run | When | What | Usable |
| --- | --- | --- | --- |
| Trial | 19:37–19:40 | Dirty rects, hints, reads n = 2 | For the units of dirty rects. It found two bugs, since fixed |
| Long | 19:45–20:23 | Dirty rects, hints, our pages captured, reads, memory, opening, busy, full screen, then idle | All but the hints on the Dell, the memory and the full-screen video |
| Rerun | 20:27–20:39 | Hints, memory, held reads at user-interactive QoS with box reads, full screen | Memory and reads |
| At the Mac | 21:03–21:09 | The indicator; lock and display sleep, with you | Yes |
| Last rerun | 21:09–21:15 | Hints and the full-screen video again | The hints. The video stopped again |
| Video rerun | 21:17–21:20 | The full-screen video, a new Chrome each round | Yes |

What went wrong and was fixed:
- **The curtain left out with our app.** Leaving our app out of the filter left out the curtain too, so the hints' pass on the Dell saw the Claude app's window under it. The rerun kept the curtain in, but its test for the curtain also kept Hootkey's overlay panels, which cover whole displays too. The last rerun keeps only windows at normal level.
- **The video stopped at its end.** Chrome didn't loop macOS's 60 s video, and seeking back to its start left it stuck there. So the long run and both reruns had one minute of video each. The video rerun opens a new Chrome for each round of four slices, within one play.
- **The stream's memory isn't ours.** The frames' surfaces don't count in the app's footprint, which stayed at 11 MiB. The rerun counted the surfaces the frames came from.

## 1. Dirty rects

From the long run: each scene for 12 s in our page, 1000×720 points at 80,80 of each display, with a stream at points and one at pixels on each display at once.

| Scene | Display | Complete frames a second | Rects a frame | Typical rect, points | Share of the display |
| --- | --- | --- | --- | --- | --- |
| Still, 71 s | Dell | 1.9 | 2.0 | 9×10, in the menu bar | 0.01% |
| | Built-in | 1.7 | 1.9 | 9×10, in the menu bar | 0.01% |
| Caret blinking every 530 ms | Dell | 1.8 | 1 | 1000×199, the window's width | 3.9% |
| | Built-in | 1.8 | 1 | 1000×199 | 11.3% |
| Typing, a character every 150 ms | Dell | 8.4 | 1.3 | 1000×178 | 3.5% |
| | Built-in | 8.3 | 1.2 | 1000×178 | 10.1% |
| Scrolling at 60 frames a second | Dell | 57.2 | 1.0 | 1000×710, the page | 14.0% |
| | Built-in | 57.5 | 1.0 | 1000×710 | 40.3% |
| A 640×360 video | Dell | 25.7 | 1 | 640×360, the video | 4.5% |
| | Built-in | 25.1 | 1 | 640×360 | 13.1% |

- **Dirty rects are in the stream's own output pixels,** relative to the display. A stream at pixels reports each rect at twice the size and position of a stream at points: 160,180 2000×1420 against 80,90 1000×710.
- **They are as fine as the app draws.** A video's rect is the video, and a scroll's is the page. A caret's blink dirtied a band the window's width, which is Chrome's own damage.
- **A still screen sends idle frames.** A stream at up to 60 frames a second delivered 10–16 frames a second with the idle status, and 1.6–1.9 with an image, for a spot 9×10 points in the menu bar.
- **The share is of the display.** The same window dirties three times the share of the built-in display that it does of the Dell.

### Our hints, with our app left out of the filter

Hootkey's overlay (`MacOverlay`) showed 300 random two-key hints on each display for 400 ms, then hid them, 15 times, with a stream at points on each display. In one pass the filter left this app out, all but the curtain; in the other it didn't. Each frame's pixels under its dirty rects were compared with the last frame's. From the last rerun:

| Filter | Display | Frames a show or hide | Dirty share of the display | Pixels under it that changed |
| --- | --- | --- | --- | --- |
| Our app left out | Dell | 1.0–1.1 | 97.6% | 0.00% |
| | Built-in | 1 | 96.6% | 0.00% |
| Our app in | Dell | 1–2.8 | 97.7% | 3.21% |
| | Built-in | 1 | 96.6% | 9.07% |

- **With our app left out, each show and each hide still makes a frame.** Its one dirty rect is the box around all the hints, nearly the whole display, 30–60 ms after the call.
- **But its pixels don't change.** At most 116 of the Dell's 5 M pixels did, in the first frame, and none in most.
- **With our app in, the hints are in the frame:** 3% of the Dell's pixels changed and 9% of the built-in display's.
- The long run's built-in display gave the same, with the curtain left out too.

## 2. Pixels on demand

Per display: a still screen, and our page scrolling on 80%×85% of the display. Each way of reading had a stream of its own at up to 60 frames a second and queue depth 8. Reads came 150–250 ms apart, n = 20 per size, in random order. A read copies the tiles' rows into memory, from the held frame, from our copy, or from the screenshot. Tiles are `hootkey-tilecache`'s: 256 points with 32 overlap, the 1, 4 or 16 nearest a random point. ms p50 / p95 / max:

**While scrolling, at pixels** (long run, default QoS):

| Display | Reader | 1 tile | 4 tiles | 16 tiles | Whole display |
| --- | --- | --- | --- | --- | --- |
| Dell | Held | 0.33 / 1.30 / 2.25 | 2.31 / 4.65 / 4.84 | 6.07 / 10.59 / 11.65 | 9.52 / 12.19 / 13.07 |
| | Copy | 0.68 / 7.23 / 7.41 | 2.10 / 6.73 / 6.77 | 6.20 / 11.78 / 37.86 | 10.02 / 13.09 / 14.22 |
| | Screenshot | 47.99 / 56.59 / 58.48 | 49.74 / 59.77 / 79.14 | 51.48 / 61.05 / 61.78 | 86.79 / 108.26 / 118.21 |
| Built-in | Held | 0.33 / 1.34 / 1.55 | 1.04 / 2.27 / 5.07 | 4.28 / 7.78 / 14.03 | 3.61 / 5.31 / 9.46 |
| | Copy | 0.33 / 0.96 / 1.27 | 1.09 / 1.37 / 1.50 | 4.33 / 5.50 / 5.65 | 3.42 / 3.93 / 7.30 |
| | Screenshot | 51.28 / 55.10 / 58.27 | 52.00 / 57.38 / 60.65 | 57.95 / 63.73 / 64.54 | 61.48 / 71.83 / 77.15 |

**While scrolling, at points** (long run):

| Display | Reader | 1 tile | 4 tiles | 16 tiles | Whole display |
| --- | --- | --- | --- | --- | --- |
| Dell | Held | 0.24 / 1.57 / 1.83 | 0.53 / 3.81 / 4.02 | 2.53 / 4.83 / 5.28 | 3.04 / 5.66 / 5.77 |
| | Copy | 0.12 / 1.25 / 2.43 | 0.40 / 0.88 / 0.89 | 1.87 / 2.63 / 9.29 | 2.71 / 4.00 / 4.08 |
| | Screenshot | 49.78 / 55.52 / 55.70 | 52.80 / 55.87 / 57.50 | 53.12 / 59.72 / 67.17 | 68.23 / 74.53 / 110.91 |
| Built-in | Held | 0.13 / 0.19 / 0.64 | 0.37 / 0.62 / 1.68 | 1.44 / 2.30 / 2.30 | 0.90 / 1.21 / 2.20 |
| | Copy | 0.09 / 0.28 / 0.36 | 0.31 / 0.38 / 0.46 | 1.21 / 1.53 / 2.14 | 0.64 / 0.90 / 0.94 |
| | Screenshot | 51.23 / 55.58 / 57.72 | 50.72 / 56.12 / 58.18 | 55.29 / 58.86 / 64.93 | 56.28 / 60.95 / 62.47 |

**On a still screen, at pixels,** 16 tiles took 4.06–4.32 ms at p50 and at most 13.3 ms, held or copied, on both displays. Screenshots took 51–88 ms at p50.

**The held frame again, at user-interactive QoS,** with a fifth size: the 16 tiles' bounding box, read row by row as one rect (rerun, ms p50 / p95 / max):

| Display | Scene | Res | 16 tiles | 16 tiles as a box | Whole display |
| --- | --- | --- | --- | --- | --- |
| Dell | Scrolling | Pixels | 3.83 / 7.99 / 8.44 | 2.35 / 3.51 / 5.28 | 6.12 / 7.42 / 7.55 |
| | | Points | 1.57 / 7.30 / 7.97 | 0.72 / 4.10 / 4.50 | 2.78 / 7.74 / 9.55 |
| | Still | Pixels | 4.25 / 4.40 / 4.49 | 2.59 / 4.37 / 6.75 | 6.85 / 12.93 / 33.03 |
| Built-in | Scrolling | Pixels | 4.25 / 5.08 / 5.50 | 2.16 / 2.70 / 3.18 | 3.29 / 3.79 / 6.95 |
| | | Points | 1.43 / 2.95 / 4.38 | 0.64 / 1.93 / 3.11 | 0.86 / 1.90 / 2.58 |
| | Still | Pixels | 4.17 / 5.88 / 8.65 | 2.22 / 2.51 / 2.51 | 3.25 / 3.29 / 3.30 |

What the tables show:
- **Tile by tile, nothing has 16 tiles at pixels within 5 ms at p95 on the Dell.** Held took 8.0–10.6 ms, a copy 11.8 ms. 16 tiles at pixels are 16 MB.
- **At points, held and copied both do:** 4.8 and 2.6 ms on the Dell, 2.3 and 1.5 ms on the built-in display. The held frame's p95 on the Dell was 7.3 ms in the rerun, so it is near the bar.
- **Reading the box is about twice as fast as reading the tiles,** at either resolution: 3.5 ms at p95 at pixels on the Dell, 4.1 at points. The 16 tiles overlap, so their box is a sixth smaller, and it has a quarter as many row pieces.
- **Row pieces cost more than their bytes.** A whole display at pixels, 81 MB on the Dell, took 6–10 ms at p50, 8–13 GB a second. 16 tiles went at 2.5–4 GB a second. Most likely each tile's row is in a memory page of its own.
- **A screenshot took 48–88 ms at p50** and up to 118 ms, whatever its size. That confirms the plan's 90 ms as the order of it. No screenshot is fast enough for the hotkey.
- **Reading didn't cost the stream frames.** The held and copy passes got 56.3–57.0 complete frames a second while scrolling, with 0–10 gaps over 25 ms in about 20 s. The screenshot passes got 55.6–56.4, with 5–29 such gaps. Holding the newest frame got as many frames as not holding it, at every queue depth (section 3).
- **QoS isn't settled by these.** At user-interactive, the Dell's medians were lower while scrolling: 16 tiles at pixels in 3.8 ms against 6.1. But its p95 at points was higher, 7.3 against 4.8. The built-in display's were the same. One run each.

### What a copy of our own costs

The copy takes each frame's dirty rects from the frame into a buffer of ours, then lets the frame go, as D-034 does. While scrolling, per frame and over the pass:

| Display | Res | Pixels a frame | Copy µs p50 / p95 / max | Share of a core |
| --- | --- | --- | --- | --- |
| Dell | Pixels | 13.7 M | 8,790 / 11,595 / 23,528 | 51.5% |
| | Points | 3.4 M | 5,189 / 7,144 / 12,552 | 29.6% |
| Built-in | Pixels | 4.7 M | 4,078 / 4,963 / 10,608 | 23.8% |
| | Points | 1.2 M | 2,697 / 3,010 / 6,030 | 15.4% |

The held frame costs nothing per frame: the stream keeps it.

### Is the frame right outside its dirty rects?

A copy built from dirty rects was compared with whole frames, one in 30, while scrolling:

| Display | Res | Frames | Differing | Bytes differing |
| --- | --- | --- | --- | --- |
| Dell | Pixels | 12 | 0 | 0 of 977 M |
| | Points | 12 | 11 | 29,349 of 244 M (long run), 73,721 (rerun) |
| Built-in | Pixels | 12 | 0 | 0 of 339 M |
| | Points | 12 | 11 | 30,594 of 85 M (long run), 33,139 (rerun) |

- **At pixels, the dirty rects cover every change.** A frame is whole and right outside them.
- **At points, they miss a pixel at their edges,** about one row a frame: 670–1,700 pixels. The window server's scaling spreads a change into the next point. Vision would grow each rect by a point before marking tiles dirty.

## 3. Points or pixels

### Memory

While scrolling, 5 s per case, the frames' surfaces counted by their IOSurface IDs:

| Display | Res | At each queue depth, held or not | Each surface | All |
| --- | --- | --- | --- | --- |
| Dell | Pixels | 2 surfaces | 77.7 MiB | 155 MiB |
| | Points | 2 surfaces | 19.4 MiB | 39 MiB |
| Built-in | Pixels | 2 surfaces | 26.9 MiB | 54 MiB |
| | Points | 2 surfaces | 6.8 MiB | 14 MiB |

- **The frames came from two surfaces at every depth,** with the newest held or not. Points depths 3 and 8 were measured, pixels 3, 4, 6 and 8. A deeper queue may allocate surfaces it didn't use here.
- **At points, both displays' streams take 53 MiB, against 209 at pixels.** None of it counts in the spike's own footprint, which stayed at 11 MiB. A copy of our own would add one frame more.
- **No frames were lost** at any depth, held or not: 56.0–57.3 complete frames a second.

### What the detector finds

Our pages, at 1280×800 points on each display, captured by a stream at points and one at pixels: the canvas and elements pages, light and dark, rendered by headless Chrome at 2× and shown at their pixels. `hootkey-bench run` on each set, with the pages' truth at 1× for points:

| Set | Size | Targets | Found | Detections | Extras | All tiles, one core |
| --- | --- | --- | --- | --- | --- | --- |
| Dell, points | 1280×800 | 342 | 338 | 404 | 1 | 3.2–3.4 ms |
| Built-in, points | 1280×800 | 342 | 338 | 402 | 0 | 3.1–3.3 ms |
| Dell, pixels | 2560×1600 | 342 | 338 | 427 | 2 | 12.3–13.0 ms |
| Built-in, pixels | 2560×1600 | 342 | 338 | 428 | 3 | 12.0–12.3 ms |
| Chrome's render, 2× | 2560×1600 | 342 | 338 | 427 | 2 | 12.0–12.2 ms |

- **The same 338 targets at points as at pixels with our downscale.** All canvas targets, and 69 of each elements page's 71; the four missed are links, as with the committed fixtures.
- **The pages shown were Chrome's own 2× render,** so the pixel captures can be compared with it. The Dell's matched it exactly. The built-in display's were up to 0.96 levels off on average, none by more than 2.
- **At points, the window server does the downscale.** A page's tiles took a quarter of the time, in the container on the Mac.

### A tile's search by QoS

`pipeline::detect` over the captured pages, 3 rounds, on a thread at each QoS, on the Mac. µs per tile:

| QoS | Res | Tile p50 / p95 / max | Search p50 / p95 |
| --- | --- | --- | --- |
| Utility, first | Points | 158 / 382 / 571 | 128 / 292 |
| User-interactive | Points | 130 / 170 / 220 | 107 / 133 |
| Utility, second | Points | 129 / 167 / 192 | 106 / 132 |
| User-interactive | Points | 131 / 170 / 183 | 108 / 134 |
| Utility, first | Pixels | 475 / 580 / 911 | 109 / 138 |
| User-interactive | Pixels | 480 / 572 / 779 | 109 / 137 |
| Utility, second | Pixels | 471 / 526 / 543 | 107 / 134 |
| User-interactive | Pixels | 471 / 525 / 548 | 108 / 134 |

- **A tile costs 130 µs at points and 475 at pixels.** The difference is the downscale, which points don't need. 16 tiles save about 5.5 ms of D-042's 10.
- **QoS made no difference here,** but for the first utility round at points: its p95 was 382 µs against 170. On this quiet Mac, utility work ran as fast as user-interactive. Under load it may not.

## 4. An open stream's cost

### On a still screen

The curtain over both displays, no input, 60 s slices, 3 rounds, the states in turn. CPU time is from `ps`, in 10 ms steps. Our cycles are at a busy thread's pace, 2.67 GHz in this run. Means of the 3 slices, % of a core:

| State | Our cycles | Our wakeups a second | `replayd` | WindowServer | Frames a second, both displays |
| --- | --- | --- | --- | --- | --- |
| No stream | 0.003 | 0.0 | 0.017 | 1.12 | – |
| Stopped | 0.002 | 0.0 | 0.028 | 0.83 | 0 |
| Slowed to 1 a second | 0.016 | 0.1 | 0.183 | 1.04 | 1.9 idle, 0.1 complete |
| Open, up to 60 a second | 0.111 | 0.1 | 0.766 | 1.10 | 22–32 idle, 0.1 complete |

By slice, our cycles open were 0.090–0.137% and `replayd`'s 0.63–0.95%.

- **An open stream costs about 0.85 points of a core:** 0.11 in our process for its idle frames, and 0.74 in `replayd`. **Slowed, 0.17:** 0.014 and 0.16. **Stopped costs nothing measurable,** with the stream kept.
- **WindowServer's share didn't follow the stream.** It moved 0.7–1.6% between slices whatever the state, more than any difference the stream could make.
- **All processes' share can't be read here.** It was 62–87% of a core, with the dev container's virtual machine at 31% and a Chrome helper at 8–14%. The stream's cost is in the processes it wakes, which are counted above.
- **Against the bar:** step 8's baseline left vision 0.057 points. An open stream takes 15 times that, and a slowed one 3 times.

### While scrolling

Our page scrolling on one display, a stream on that display or none, 30 s slices, 2 rounds, % of a core:

| Display | Stream | Our cycles | Our CPU time | `replayd` | WindowServer | Our Chrome |
| --- | --- | --- | --- | --- | --- | --- |
| Dell | None | 0.006 | 0.012 / 0.009 | 0.000 / 0.066 | 42.4 / 27.4 | 15.4 / 16.4 |
| | Open | 1.27 / 1.34 | 1.99 / 2.20 | 2.49 / 2.13 | 45.4 / 37.7 | 17.9 / 18.9 |
| Built-in | None | 0.004 | 0.008 / 0.009 | 0.033 / 0.000 | 40.9 / 43.2 | 16.2 / 15.9 |
| | Open | 1.12 / 1.11 | 1.70 / 1.68 | 2.66 / 2.76 | 48.0 / 48.1 | 16.1 / 16.7 |

- **A busy display costs our process 1.1–1.3% of a core by cycles,** and `replayd` 2.1–2.8%. Spike B's under 1.1% a monitor on Windows was our process alone.
- **WindowServer rose 3–10 points** with the stream open, in each pair. It is busy compositing the scroll either way.
- The stream got 56.7–57.2 complete frames a second.

## 5. Opening

10 opens per display at pixels, on the curtain. "Kept" stops and starts one stream; "new" fetches `SCShareableContent` again and makes a new stream. ms p50 / p95 / max:

| Display | How | Content fetched | Start returns | First complete frame |
| --- | --- | --- | --- | --- |
| Dell | Kept | – | 57.8 / 65.3 / 65.3 | 75.3 / 86.7 / 86.7 |
| | New | 43.0 / 44.3 / 44.3 | 36.2 / 43.6 / 43.6, after | 97.8 / 104.6 / 104.6 |
| Built-in | Kept | – | 57.5 / 63.6 / 63.6 | 62.2 / 69.3 / 69.3 |
| | New | 42.2 / 49.5 / 49.5 | 37.6 / 45.5 / 45.5, after | 91.1 / 99.9 / 99.9 |

Times are from asking. Stopping took 9 ms at p50.

`updateConfiguration` on a running stream while scrolling, 8 times per display: slowing it to 1 frame a second took 38–53 ms, and speeding it up again 45–57 ms. The first frame at full speed came 58–105 ms after asking, 72 ms at p50. Slowed, the stream sent 3–4 frames in the first 200 ms, then 1 a second.

- **A kept stream has its first frame in 62–75 ms at p50, under 87 ms.** A new one takes 91–98 ms, up to 105. Spike G's duplication on Windows took 8–16 ms.
- **Slowing gains nothing over stopping:** speeding up takes as long as starting.
- So after a park, D-043's first hotkey opens capture, and vision has frames about 70–100 ms later.

## 6. What macOS shows

With you at the Mac, a label on the Dell named each phase for 12 s, twice: open, slowed, stopped, none. The window list was read every second.

- **The recording indicator is on while a stream runs, slowed or not.** It is a 28×28 window of the window server's at the right end of each display's menu bar. It came about 1 s after the stream opened, stayed while it was slowed, and went about 2 s after it stopped. You saw it the same way.
- **macOS didn't ask again** in the 90 minutes of runs, and showed no alert.
- The indicator went while the Mac was locked, and came back with the unlock.

## 7. A full-screen video

macOS's video in our page, with Chrome full screen on the Dell; its window covered the display. A stream on each display, stopped and open in turn, 11 s slices. Three rounds, each in a new Chrome, ABBA with the order flipped each round. The video played through every slice: its time, in the page's title, moved in each. % of a core, means of 6 slices each, with the range:

| Stream | WindowServer | `replayd` | Our process, by cycles | Our Chrome |
| --- | --- | --- | --- | --- |
| Stopped | 21.6 (19.9–24.7) | 0.12 | 0.014 | 40.7 |
| Open | 32.8 (31.8–34.4) | 2.44 | 1.08 | 40.8 |

- **An open stream costs a full-screen video about 14.5 points of a core:** 11 in WindowServer, 2.3 in `replayd` and 1.1 in our process. Every open slice's WindowServer was above every stopped one's.
- **Chrome's share didn't change,** nor did the video decoder's, 24–28% in every slice. Whether the video dropped frames wasn't measured.
- The stream got 45 complete frames a second from the Dell.
- **The earlier runs:** in the two reruns, the one minute of video gave the same, 21.2 stopped against 30.7 and 30.9 open. In the long run, the first slice, stopped, read 42.7% and the next, open, 30.5%. That doesn't fit, and isn't explained; its states weren't alternated.

## 8. Lock and display sleep

A stream open on each display, with you at the Mac:

| What | When | The streams |
| --- | --- | --- |
| Locked (Control-Command-Q) for 13 s | 21:05:42 | Went on, with no error. The lock screen animates: 30–54 complete frames a second, each the whole display |
| Unlocked | 21:05:55 | As before |
| Displays asleep (`pmset displaysleepnow`), which locked too | 21:06:01 | Both stopped at once, with `SCStreamErrorDomain` −3815: no display or window to capture |
| Woken, then unlocked | 21:06:35, 21:06:40 | Still stopped: no frames in the 2.5 minutes after |

- **A lock doesn't pause the stream.** It went on sending whole frames of the lock screen, faster than a scroll, so vision has to stop it.
- **Display sleep ends the stream** for good. Hootkey needs new streams after the displays wake, from `SCShareableContent` fetched again.

## Against the decision rule

| Rule | Found | So |
| --- | --- | --- |
| The reader: 16 tiles in memory within 5 ms at p95 on both displays while scrolling, no lost frames; if more than one, less memory | At points, held (4.8 and 2.3 ms) and copied (2.6 and 1.5 ms) pass, and no frames were lost. At pixels, only the box read passes. Screenshots don't | **Held**: it adds no memory, and the copy costs 15–30% of a core while scrolling |
| Points, if the detector finds as many targets at points as at pixels with our downscale | 338 of 342 either way | **Points** |
| Our panels are left out of the filter if their shows and hides then make no dirty rects | They still make one frame each, dirty around all the hints, but no pixel in it changes | **Not met as written.** D-050 leaves them out anyway: vision's pixels then never hold our hints, and D-049 already handles their frames |
| Capture parks after 60 s without input, unless an open stream on a still screen costs at most 0.05 points over all processes and macOS shows nothing | 0.85 points, and the indicator is on | **It parks.** Stopped: slowed costs 0.17 points, keeps the indicator, and comes back no sooner |
| Capture closes 2 s into a full-screen app only if the video costs more with the stream open | 14.5 points more, 11 of them in WindowServer | **It closes,** as D-038 |

## Not measured

- **WindowServer's memory,** and which process the frames' surfaces count against. `top` doesn't show WindowServer without root.
- **WindowServer's CPU on a still screen** to better than a point of a core.
- **Reading straight from the held frame,** without copying the tiles: the hash and search could read the frame's surface where it is.
- **A third surface:** whether a read that holds a frame across the next one makes the stream allocate another.
- **Opening at points,** and opening with Hootkey's overlay up. The opens ran at pixels.
- **Battery,** Low Power Mode and heat. The Mac was on power.
- **Re-asking over time:** macOS may ask again after a month, which a spike can't see.
- **What the frames show while locked.** Their pixels weren't looked at.
