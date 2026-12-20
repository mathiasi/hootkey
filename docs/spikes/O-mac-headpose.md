# Spike O: the camera and the head's angles on the Mac

Status, 2026-12-20: done. This is step 9 of Part B in [M4.md](../plans/M4.md). **No candidate met all of M4's bars,** so the choice was the user's: our pose on Vision's points, with the hit, at 5 fps ([D-m94gc](../decisions/2026-12-20-D-m94gc.md)).

The choice was between two, both from Apple's Vision. Calibrated as you sit:

| M4's bar | Vision's own angles (`vision`) | Our pose on Vision's points, following the face (`follow-found`, with "hit") |
| --- | --- | --- |
| A face in 95% of the frames at every dot | met: 100% | met: 100% |
| Separation of 2 or more in every pass | **missed in pass 1:** 1.85, then 2.17 and 2.45 | **missed in pass 1:** 1.76, then 2.44 and 2.48 |
| Across passes, 95% right at the middle column | met: 99.9% (lowest pair of passes 99.8) | met: 99.0% (lowest 96.8) |
| At most 3% of a core at 5 fps, the camera included | **at the bar:** 2.96%, or 3.16% by the slowest clock (under Method) | met: 1.78% |

- **The missed separation is mostly how far the head turned,** not the noise in Vision's readings (under Separation). Windows' pick also got 1.93 and 1.84 in its only pass.
- **The camera should run at 10 fps, with every other frame read.** That costs 1.90% against 1.78% with the camera at 5, and the frames are 0.11 s fresher.
- **During a call it should stay under the bar too:** 2.54% with the camera at 1280×720 and 30 fps, as Chrome sets it. No call was running in that run.
- **The camera should be opened through CoreMediaIO, not AVFoundation.** AVFoundation runs Apple's hand-gesture recognition in our process, at 5–11% of a core. CoreMediaIO gives the same frames for 0.2–0.3%.
- **Chrome and Hootkey can use the camera at once,** in either order. But the size and the rate belong to the camera, not to each app: if Hootkey sets them during a call, the call freezes for up to 2.5 s and then gets half its frames. Putting the settings back froze it again, for 1.5 s.

The tool is `spikes/mac-headpose`. Build it with `scripts/mac-dev.sh exec bash scripts/mac-build.sh --bundle --release --manifest-path spikes/mac-headpose/Cargo.toml`, then run `spikes/mac-headpose/run.sh`, which lists its commands. `spikes/headpose`'s `analyse` reads the passes' logs of both systems.

## Method

- **Frames:** the StreamCam at 640×480, 420v. Passes 1 and 2 ran at 10 fps and pass 3 at 5. The permission check, the opening times and the first two live trials read it through AVFoundation; everything after through CoreMediaIO.
- **Candidates,** all on the same frames, one after another:
  - `vision`: `VNDetectFaceRectanglesRequest`, revision 3, on every frame. Its yaw and pitch are used as they are, with our signs.
  - `vision-pnp`: the same search, then `VNDetectFaceLandmarksRequest`, revision 3, then Hootkey's own pose (`hootkey-gaze`) from ten of its 76 points.
  - `follow-found`: as `vision-pnp`, but it searches only on every 10th frame, or after a frame with no plausible face. In between, the box follows the points, as on Windows. While the face is within a tenth of its width of where the last search found it, Vision is given that find again, which saves it a step.
  - `follow-2`: as `follow-found` without the last part, and with the search's second revision.
- **Apple doesn't say which point is which.** Their places were read from a drawn face, with macOS 27.3. Another number of points in the nose or the face's outline gives no pose. A change in their order wouldn't be noticed, nor one in the eyes or the lips, whose outermost points are used.
- **Features:** yaw and pitch, as on Windows, or "hit": where the nose's line meets the camera's plane, from the angles and the head's place. Vision's own angles come without a place, so they have no hit.
- **The pose assumes a camera that sees 60° across,** as Spike N did. The StreamCam wasn't calibrated.
- **A pass** is Spike N's ([N-headpose.md](N-headpose.md)), with two displays: five dots on each, as you sit, leaning back and leaning in. 1.5 s to settle and 3 s of samples a dot: 30 dots, about 2 min 40 s.
- **The analysis** is Spike N's too, with Hootkey's rule for picking a display: calibrated on the centre and the left and right edges, tested on all five points, the nearest display by Mahalanobis distance.
- **Cost** is the process's cycles, as a share of one performance core at 3.2 GHz, the fastest this M1's ran. In these runs the tool divided by a clock it read once before each, and that was 2.99–3.17 GHz for the 60 s runs and 2.41 for live trial 3. So the tables here are put on one clock, and the logs differ from them. The tool now takes the best of five readings, which still differ by a few percent. By the slowest clock of the 60 s runs, every cost would be 7% higher.
- **Privacy:** frames stay in memory, and each is dropped when the next comes. There is no preview. The logs, in `spikes/mac-headpose/logs/` (git-ignored), hold numbers: the face's box, Vision's points in it, the angles, the times, the dots, and the displays' sizes. The only names in them are the camera's and those of Apple's processes for the camera and the Neural Engine.

The machine: a MacBook Air M1 on macOS 27.3. The main display is a Dell U2720Q (3008×1692 points), with the StreamCam on top. The MacBook's own display (1680×1050) is to its right and lower.

## The runs

All on 2026-12-20.

| Run | When | What |
| --- | --- | --- |
| Permission | 10:37 | The Camera switch off and on again, with the camera open |
| Opening times | 11:20 | 5 openings of 3 s at each of 5, 10 and 30 fps |
| Live trial 1 | 11:40 | 20 s at the displays' centres, 10 fps |
| Ways to run Vision | 11:49–12:08 | Drawn heads, no camera |
| Live trial 2 | 12:41 | The cost per candidate, through AVFoundation. The looks were one sound late, so its places aren't used |
| The open camera | 12:48–12:53 | Its cost alone, AVFoundation against CoreMediaIO |
| Live trial 3 | 12:55 | As trial 2, through CoreMediaIO |
| Short try | 13:11 | 10 dots as you sit, then ended with Esc as planned |
| Passes 1, 2, 3 | 17:16, 17:21, 17:25 | 30 dots each |
| Cost | 17:34–17:38 | Four setups, 60 s each, you working as usual |
| Chrome | 17:51–17:56 | Two rounds |
| Cost, two more | 18:03–18:05 | follow-found at 5 fps, with the camera at 10 fps, and at 1280×720 and 30; 60 s each |

Passes 1–3 read 1,603, 1,604 and 801 frames, and have 898, 897 and 449 in their sample windows.

## Faces found

Every candidate found a face in 100% of the sample frames, at every dot of every pass (n = 29–30 frames a dot, and 14–16 in pass 3). `vision`, `vision-pnp` and `follow-found` had a usable pose in all of them too. `follow-2` fell to 93.3% at three dots, all on the MacBook's display and leaning in: 28 of 30 frames at one in pass 2, and 14 of 15 at two in pass 3. So it misses M4's 95% if a usable pose is what counts, by one frame each time. No second face was seen.

## Steadiness

The yaw's standard deviation within one dot's 3 s, the median over the 30 dots, degrees:

| Source | Pass 1 | Pass 2 | Pass 3 |
| --- | --- | --- | --- |
| vision | 0.73 | 0.77 | 0.85 |
| vision-pnp | 1.05 | 1.08 | 1.13 |
| follow-found | 1.05 | 1.08 | 1.11 |
| follow-2 | 1.32 | 1.13 | 1.06 |

On Windows: 0.82 for the pick, in its one pass.

## Separation

The Mahalanobis separation between the two displays, calibrated as you sit / on all postures. M4 asks for 2 or more as you sit.

| Source | Features | Pass 1 | Pass 2 | Pass 3 |
| --- | --- | --- | --- | --- |
| vision | yaw, pitch | **1.85** / 1.74 | 2.17 / 1.83 | 2.45 / 2.04 |
| vision-pnp | yaw, pitch | **1.72** / 1.68 | 2.37 / 1.91 | 2.46 / 2.15 |
| follow-found | yaw, pitch | **1.74** / 1.70 | 2.44 / 1.94 | 2.41 / 2.15 |
| follow-found | hit | **1.76** / 1.85 | 2.44 / 2.16 | 2.48 / 2.26 |
| follow-2 | yaw, pitch | **1.66** / 1.67 | 2.24 / 1.82 | 2.39 / 1.97 |

- **All of them missed in pass 1, and for the same reason: the head turned less.** As you sat, the displays' centres were 26° apart in yaw by `vision` in pass 1, against 34° and 32° in passes 2 and 3.
- **Vision's noise isn't the cause.** With each dot's frames replaced by their mean, pass 1 gives 1.85 and 1.77 in place of 1.85 and 1.76. This can't show an error that stays the same through a whole dot, such as reading every turn as too small.
- **So Windows' models would probably not have met the bar either.** They weren't run here. On Windows their pick got 1.93 as you sit and 1.84 on all postures, in the one pass it had.
- **The edges pull the two displays together.** The Dell's right edge and the MacBook's left edge are side by side, and the head's yaw at them was −22° and −18° in pass 1: the wrong way round.

## On the right display

**Across passes, calibrated as you sit** on one and tested on all 30 dots of another. Mean of the 6 ordered pairs (lowest), % of frames:

| Source | Features | All dots | Middle column: centre, top, bottom | Side edges |
| --- | --- | --- | --- | --- |
| vision | yaw, pitch | 88.7 (87.1) | **99.9 (99.8)** | 72.0 (67.8) |
| vision-pnp | yaw, pitch | 87.5 (83.6) | 96.5 (89.0) | 74.2 (72.1) |
| vision-pnp | hit | 89.2 (87.8) | 98.9 (96.3) | 74.6 (72.7) |
| follow-found | yaw, pitch | 87.8 (84.4) | 96.7 (90.1) | 74.6 (71.9) |
| follow-found | hit | 89.3 (88.3) | **99.0 (96.8)** | 74.8 (73.8) |
| follow-2 | yaw, pitch | 88.1 (85.4) | 97.4 (92.8) | 74.3 (73.6) |
| follow-2 | hit | 89.4 (88.7) | 99.5 (99.3) | 74.3 (72.2) |

- **Windows' models** had 95.0–96.6% at the middle column and 73–75% at the sides, with three monitors.
- **Our pose needs the hit.** With yaw and pitch alone, the lowest pair of passes is 90.1%. Most misses were at the MacBook's centre while leaning back: down to 20% right, when calibrated on pass 3 and tested on pass 1.
- **The hit helps there, but doesn't cure it.** 26 of its 33 misses at the middle column are at that same place: the MacBook's centre, leaning back. It is right on 67% of the frames there in two of the six pairs of passes, and on 80% in a third. `vision` has 2 misses in all, both there too.
- **The side edges miss on about a quarter of the frames,** mostly at the Dell's right edge, read as the MacBook: 92% of the side misses for `follow-found` with the hit, and 78% for `vision`. A target there is where the head alone will pick the wrong display, as on Windows.
- **Calibrated on all three postures,** `follow-found` with the hit gets 100.0% (99.8) at the middle column, and `vision` 100.0% (100.0).
- **Calibrated on the short try** it did worse: 93–99% for `follow-found` with the hit, and 95.0–99.6% for `vision`. The try had one posture, hours earlier. Why it did worse isn't known. So a calibration from another sitting may do worse than the table says.

## Cost

**The whole process, 60 s, one setup at a time,** with a face in view and you working as usual. Camera, Vision and pose are in it. One run each:

| Setup | % of a core | Its six 10 s parts | Frames' age when read, p50 | UVCAssistant, % of any core's time |
| --- | --- | --- | --- | --- |
| follow-found, 5 fps | 1.78 | 1.66–1.95 | 269 ms | 4.3 |
| follow-found, 10 fps | 3.36 | 3.10–3.56 | 142 ms | 5.2 |
| follow-found, 5 fps, the camera at 30 | 2.86 | 2.52–3.51 | 54 ms | 10.2 |
| follow-found, 5 fps, the camera at 10 | **1.90** | 1.84–2.03 | 161 ms | 5.3 |
| follow-found, 5 fps, the camera at 1280×720 and 30 | 2.54 | 2.38–2.75 | 55 ms | 10.8 |
| vision, 5 fps | 2.96 | 2.83–3.07 | 271 ms | 4.8 |

- **UVCAssistant is Apple's own process** for USB cameras. It isn't in M4's bar, but the battery pays for it: it works twice as long with the camera at 30 fps. Its column is time on any core, not cycles, so it can't be added to ours.
- **A slow camera gives old frames.** At 5 fps a frame is about 0.27 s old when it arrives. At 10 it is 0.16 s, for 0.12 points more in our process. That's less than the runs' own 10 s parts differ by.
- **The larger picture costs no more than the small one at the same rate:** 2.54% against 2.86% at 30 fps, one run each. What costs is the frames that arrive and are thrown away.
- **`follow-2` and `vision-pnp` had no run of their own.** By the cost per frame below, about 2.5% and 4.2% at 5 fps. An estimate.
- **Live trial 3 printed 2.78% for follow-found,** from 8 s and by its slow clock: 2.1% at 3.2 GHz. The 60 s run replaces it.

**Per frame in the passes,** mean ms of one core: `vision` 5.4–5.6, `vision-pnp` 7.7–7.9, `follow-found` 2.9–3.2, `follow-2` 4.4–4.5.

**Opening the camera alone,** 5 s runs at 640×480 and 5 fps. These logs lack the clock, so the shares are as printed, and any of them may be too high, as live trial 3's were:

| Through | % of a core | Runs |
| --- | --- | --- |
| AVFoundation | 5.2–11.0 | 8 |
| CoreMediaIO | 0.24 and 0.33 | 2 |

Nearly all of AVFoundation's share was hand-gesture recognition for macOS's video reactions. It ran with gestures reported as off, and both of Apple's Info.plist keys against it changed nothing. The 8 runs tried different settings, so their spread isn't only noise.

**What makes Vision cheaper,** on drawn heads at 5 fps with no camera, each way in its own process:

| Way | % of a core |
| --- | --- |
| Search on every frame, then points (`vision-pnp`) | 4.3–4.5 |
| The same on the CPU / the GPU | 20.0 / 5.7 |
| Choosing the Neural Engine, the background hint, one handler, a lower priority | 4.3–4.4: no gain |
| A picture half the size | 4.7: no gain |
| Search on every 10th frame | 2.4–2.8 |
| `follow-2` | 2.5–2.7 |
| `follow-found` | 1.6–1.8 |
| Giving Vision its last points back | 1.2, but the points then stop following the pitch |

Two traps: after one request on the CPU, later ones in the same process ran there too. And frames read back to back cost less than half as much each as frames 200 ms apart.

## Delay

From the dot being shown, and from the head starting to turn, to a settled estimate, ms, p50 / p90. Spike N's filter and rules. The frames' age isn't in it, since the log has when a frame arrived: add about 0.27 s with the camera at 5 fps and 0.16 s at 10. So with the camera at 10 and 5 read, about 0.42 s from the head to a settled estimate at p50, against 0.53 s with the camera at 5. That adds up two measurements; it wasn't timed as one.

| Source | Rate | Pass | From the dot | From the head | Settled |
| --- | --- | --- | --- | --- | --- |
| vision | 10 fps | 1 | 769 / 1142 | 221 / 422 | 23 of 27 |
| vision | 10 fps | 2 | 735 / 1061 | 220 / 521 | 21 of 27 |
| vision | 5 fps | 3 | 934 / 1110 | 275 / 407 | 23 of 27 |
| follow-found | 10 fps | 1 | 733 / 950 | 109 / 406 | 22 of 27 |
| follow-found | 10 fps | 2 | 769 / 1239 | 123 / 510 | 22 of 27 |
| follow-found | 5 fps | 3 | 851 / 1088 | 260 / 395 | 23 of 27 |

- **Yaw and pitch, not the hit:** Spike N's tool computes the delay from the angles.
- **Windows had 211 / 500 from the head,** for a 10 fps pass replayed at 5. Replayed the same way, `follow-found` had 210 / 411 and 209 / 804. The 260 here is a real 5 fps.
- **5 fps costs about 0.14 s at p50** after the head turns, plus 0.11 s in older frames. Different passes, so this is rough.

## The camera

- **Formats.** The built-in camera offers 1280×720 and 640×480, at 30 fps only. The StreamCam offers 176×144 to 1920×1080, at 5 to 30 fps. So with the built-in camera, frames always have to be skipped.
- **Opening and closing,** through AVFoundation, medians of 5:

| Rate | Opening to the first frame | Closing until macOS says it's off | Frames' age |
| --- | --- | --- | --- |
| 5 fps | 807 ms | 740 ms | 283 ms |
| 10 fps | 693 ms | 353 ms | 194 ms |
| 30 fps | 545 ms | 256 ms | 57 ms |

- **The permission.** macOS asks once and shows the app's own reason. No camera entitlement is needed without the hardened runtime.
- **Switching Camera off doesn't stop an app that is running.** The switch was off for 27 s, by macOS's own log. The app kept getting real pictures, its permission still read "allowed", and it could close and open the camera again. So Hootkey can't count on macOS to stop its camera, and can't tell the user that the switch is off until it's restarted. Checked through AVFoundation only.

## Chrome at the same time

Chrome 159 asked for 1280×720 at 30 fps; Hootkey's part wants 640×480 at 5. Two rounds, the same result in both. The gap is the longest between two frames.

| Case | Chrome got | Hootkey's part got | The camera |
| --- | --- | --- | --- |
| Hootkey alone | – | 5.0 fps, 271 ms old | 640×480 at 5 |
| Hootkey first, Chrome joins | 29.9 fps | 30 fps of 1280×720 | 1280×720 at 30 |
| Chrome has left | – | 30 fps of 1280×720 | 1280×720 at 30 |
| Chrome first, Hootkey joins and sets the camera | **a gap of 2.45 s, then 15 fps** | 4.9 fps | 640×480 at 5 |
| Hootkey leaves, and puts the settings back | **a gap of 1.46 s, then 29.9 fps** | – | 1280×720 at 30 |
| Chrome first, Hootkey joins and changes nothing | 29.9 fps, gap 68 ms | 5.0 fps of 1280×720, 55 ms old | 1280×720 at 30 |

The gaps are the longest of both rounds. Outside the changes themselves, Chrome's longest was 69 ms, except while Hootkey's part held the camera at 5 fps.

## What this means for Hootkey

1. **Change nothing on a camera that another app uses.** Read what comes.
2. **Always skip frames ourselves,** whatever rate the camera was opened with. When Chrome joined, the spike suddenly read 30 frames a second, not 5.
3. **Take any frame size,** and let it change while reading.
4. **Alone with the camera, set 640×480 at 10 fps and read every other frame.** Go back to that after a call: Chrome leaves the camera at 1280×720 and 30 fps.
5. **When closing, put the old settings back only if nobody else uses the camera.** The spike always does, and it froze Chrome for 1.5 s. A call that joined later would also get a size and rate it didn't ask for. That order isn't tested.
6. **Open it through CoreMediaIO.** M4.md says AVFoundation, so step 10 changes there.
7. **The hit needs a place in the classifier.** Hootkey's calibration already saves the head's place.

## Not measured

- **The cost during a real call.** The run at 1280×720 and 30 fps had the camera to itself.
- **A pass with the camera at 10 fps and every other frame read.** Pass 3 had the camera at 5.
- **Another day.** All three passes are from one evening, within ten minutes. Spike N's were over two days.
- **The built-in camera:** its angles from the side, its cost, and sharing it.
- **Other call apps:** Zoom, Teams, FaceTime, Safari.
- **Hootkey leaving while a call that joined later goes on,** and the StreamCam unplugged while open.
- **The Camera switch, through CoreMediaIO,** and what an app started with Camera off sees.
- **The hit's delay.**
- **Windows' models on the Mac.** M4 keeps them as the way out, after a decision.
- **Another macOS.** The points' places, and that CoreMediaIO's frames skip the gesture recognition, are seen on macOS 27.3 only.
- **Other people, glasses, other light, and a second face.**
