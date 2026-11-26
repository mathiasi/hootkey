# Spike J: how fast a hint overlay gets on screen on macOS

Status, 2026-11-26: **done, decision accepted** (see "The decision"). Nothing passed the plan's 33 ms rule on both displays, so the decision measures against the brief instead.

The plan is [M3-spikes.md](../plans/M3-spikes.md), and the tool is [spikes/mac-overlay](../../spikes/mac-overlay/src/main.rs). Raw logs are in its git-ignored `logs/`.

## How it was measured

- **t0** when the trigger fires on a thread of its own, **t1** when the frame is handed over, **t2** the display time of the first ScreenCaptureKit frame with the trigger's marker colour. 200 triggers (60 for 50 and 1,000 hints), 600 ms apart on average, hints up for 150 ms. The first trigger is left out.
- MacBook Air M1, macOS 27.2.1, Dell U2720Q (3008×1692 points at 2×) and the built-in display, both 60 Hz.
- **The desktop wasn't quiet.** Something on the built-in display changed about 57 times a second throughout, and WindowServer used 44% of a core with no panel at all. Two Chrome helper processes used about 30% and 20% of a core right after the run; a page that keeps animating would explain all three. Load average fell from 9.5 to 2.3 during the run, so the variants measured first saw a busier machine.

## Against the rule

300 hints, t2 in ms, p50 / p95 / max. The rule is p95 at most 33 on both displays.

| Variant | Dell | Built-in | Passes |
| --- | --- | --- | --- |
| layers, always visible | 29 / 42 / 63 | 23 / 31 / 49 | no (Dell) |
| Metal, always visible | 31 / 42 / 92 | 26 / 38 / 54 | no |
| layers, ordered in and out | 41 / 59 / 64 | 42 / 61 / 64 | no |
| Metal, ordered in and out | 43 / 68 / 97 | 50 / 76 / 100 | no |

**Nothing passes.** Of the 1,280 triggers in the suite: none was missed, no stale colour came first, and the app in front never changed.

Hand-off is not the problem: t1 is 0.9 ms for layers and 0.3 ms for Metal at p50. The rest is the window server and the display.

### On a quiet desktop

`tune`, 2026-11-25 22:45–22:51: WindowServer 5% of a core at rest before and 9% after, load 2.2–2.4. 100 triggers per variant, 300 hints, always visible, t2 in ms, p50 / p95 / max.

| Variant | Dell | Built-in | Passes |
| --- | --- | --- | --- |
| layers | 32 / 52 / 79 | 27 / 35 / 78 | no |
| layers, display kept busy | 30 / 50 / 51 | 26 / 33 / 43 | no (Dell) |
| Metal | 29 / 37 / 63 | 29 / 40 / 49 | no |
| Metal, display kept busy | 29 / 40 / 50 | 32 / 50 / 56 | no |
| Metal, not waiting for the display | 19 / 31 / 51 | 24 / 40 / 53 | no (built-in) |

No misses, no stale colours and no change of the front app in these 500 triggers either.

**"Kept busy" did keep it busy:** with the animated square up, WindowServer used 49–53% of a core instead of 7% (`idle`, below). The capture only counts changes under the marker, which is why it saw no more frames. So the Dell's extra frame isn't a display or window server waking up, and keeping it awake would cost far too much anyway.

## What it shows

1. **Ordering panels in and out costs a frame or more.** Always visible is the only mode worth keeping, as on Windows (D-011).
2. **At 60 Hz the rule leaves almost no room.** A commit waits 0–17 ms for the next refresh, and one more frame passes before it is displayed. That alone gives 17–33 ms, so p95 is about 32 ms before anything goes wrong. On Windows, Spike A's always-visible overlay had 14–23 ms.
3. **The Dell adds a frame to many triggers:** 47 of 99 over 33 ms with plain layers and 28 of 99 with plain Metal. Keeping it awake didn't help, so waking isn't the reason. Its scaled mode (6016×3384 drawn, then scaled to the panel's 3840×2160) is the likeliest one left; it wasn't tested.
4. **Metal is no faster than layers as they are,** and is better with 1,000 hints on the Dell (p95 44 against 94 ms).
5. **Letting Metal not wait for the display** cut t2 by 5–10 ms at p50 on both displays, and is the only variant under 33 ms on the Dell. But its own `presentedTime` is 27–39 ms after t2, where it is one frame with the display's clock. One of the two clocks is wrong there, so I don't trust that gain.
6. **Metal's `presentedTime` is one frame after t2 in most runs.** So t2 is early compared with the light leaving the panel. Which clock is right for this mode isn't known without filming the screen.
7. **Hint count matters only for layers on the Dell:** with 1,000 hints their t2 p95 was 94 ms, against 42 ms with 300. M1 shows 598 hints at p50 over three monitors, so about 300 each is the fair case.
8. **The first suite's conclusions were about a busy machine.** Its figures are higher and noisier, so use the quiet ones.

## Checks

| Check | Result |
| --- | --- |
| Over the menu bar | marker seen in 6 of 6 shows, both displays, both renderers |
| Over the Dock | the same |
| Front app unchanged | yes, in every trigger |
| Clicks go through | yes, both displays and renderers, with the control seen as ours (a panel taking the mouse). macOS's own test says so; no click was made |
| Open menus stay open | yes, by eye, with layers always visible (`show`, 2026-11-26) |
| A real click on a label | goes through, by eye |
| Unplugging the Dell | labels came back on both displays; the spike saw the change within 3 s and rebuilt its panels |
| Spaces, Mission Control, Stage Manager, full screen | work, by eye |
| Cold show | done, see below |

**Idle cost** on a quiet desktop, 2026-11-26 08:31 (WindowServer 7% at rest):

| | CPU, empty | Wakeups, empty | CPU, 300 hints up | Memory | WindowServer, empty / hints up |
| --- | --- | --- | --- | --- | --- |
| no panel | 0.09–0.10% | 0.6–0.7/s | – | 8 MB | 6.9–7.3% |
| layers | 0.01% | 0.1/s | 0.00% | 12–13 MB | 7.3% / 7.1% |
| Metal | 0.01% | 0.4/s | 0.03% | 240 MB | 7.8% / 9.5% |
| either, with the busy square | 0.01% | 0.1–0.5/s | – | – | 49–53% |

- **An always-visible empty panel costs nothing measurable,** in our process or in WindowServer, which is read to 10 ms.
- **Metal holds 240 MB** for its full-size frames, 3 of 6016×3384 pixels, even when empty.
- The suite's idle numbers (0.32% for an empty layers panel, WindowServer at 44%) came from the busy desktop and are superseded.

**Cold show**, after 10 minutes with nothing shown, then three warm shows about 0.75 s apart. t2 in ms, one sample each:

| | Dell, cold | Dell, warm | Built-in, cold | Built-in, warm |
| --- | --- | --- | --- | --- |
| layers | 19.0 | 21.4, 23.6, 33.4 | 26.9 | 29.3, 31.4, 24.6 |
| Metal | 57.8 | 34.6, 28.4, 24.0 | 33.2 | 26.6, 37.0, 32.6 |

Layers show no cold cost. Metal's first show on the Dell took two frames longer, but that is one sample.

### A hung overlay leaves its labels up

On 2026-11-26 the SSD that held the spike was unplugged by accident during `show`. The process froze with its labels on both displays, until it was stopped (`SIGTERM` was enough). The panels ignore the mouse, so clicks still went through, but the labels covered whatever was under them.

Hootkey must not depend on the overlay's own thread to take its labels down. A watchdog on another thread or process, as M1's `exits.jsonl` watch of the main thread, should hide or close the panels when the overlay stops answering.

## The decision

Accepted on 2026-11-26. It goes into `DECISIONS.md` under the next free number when this branch merges, so that it doesn't clash with the Windows branch's.

- **The macOS overlay is one borderless, non-activating `NSPanel` per display,** above everything (`NSScreenSaverWindowLevel`), ignoring the mouse, on every Space and beside full-screen apps.
- **It draws with Core Animation layers:** one layer per hint and per glyph, with the glyph images made once. Not Metal: 13 MB against 240, nothing measurable when empty, no cold cost, and as fast on the built-in display. Metal was about a frame better at p95 on the Dell, and with 1,000 hints on one display.
- **Always visible,** as on Windows (D-011): a hide empties it, and nothing is ordered in or out.
- **Latency is measured against the brief:** under 100 ms from hotkey to first hint at p95, aiming under 50. The plan's 33 ms for the overlay alone is about what a 60 Hz display allows at best, and nothing met it on both displays. At p95, layers measured 31–35 ms on the built-in display and 42–52 ms on the Dell, over a busy and a quiet desktop.
- **A watchdog outside the overlay's thread takes the labels down** if the overlay stops answering.
- **Open:** why the Dell, in its scaled mode, adds a frame to many shows, and what a 120 Hz display gives.
