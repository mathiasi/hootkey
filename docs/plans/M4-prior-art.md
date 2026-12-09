# M4 prior art: zmk-gaze-switch

Status: **read on 2026-11-27, not run.** Notes for M4's plan, now [M4.md](M4.md), approved 2026-12-09, which says what it takes from them. Nothing here is decided by itself: the brief's "Webcam monitor selection" stays the spec, and D-024 still holds.

## The source

- [zmk-gaze-switch](https://github.com/aimdevlee/zmk-gaze-switch) v0.3.0 (`3bd6a78`, 2026-11-26), MIT.
- It has two parts:
  - a ZMK firmware module that lets a computer switch a keyboard's output between USB and a Bluetooth profile. Nothing for us.
  - **GazeSwitch**, a macOS menu bar app in Swift. It reads the MacBook's built-in camera, decides whether you look at the MacBook or at another computer, and switches the keyboard. These notes are about it only: `app/Sources/GazeSwitch/`, about 1,500 lines in the four files that matter (`GazeTracker.swift`, `GazeModel.swift`, `Calibration.swift`, `main.swift`).
- MIT, as Neru: code may be ported with its MIT notice kept, and that code stays MIT (M0's "What we borrow").
- The Mac here has the layout GazeSwitch was built for: the camera on the built-in display, the Dell beside it ([M3-spikes.md](M3-spikes.md), "The machine").

Its problem differs from ours:

| | GazeSwitch | Hootkey M4 |
| --- | --- | --- |
| Targets | 2: the MacBook and one other computer | one per monitor: 3 on Windows here, 2 on the Mac |
| Camera | the MacBook's own, fixed to its screen | the C920 on the middle monitor on Windows; the built-in one on the Mac |
| Signals | head yaw and pitch, plus pupil and iris position | head pose only (brief, D-024) |
| Output | switches the keyboard when its verdict changes | an estimate read at hotkey time, which ranks monitors for labels |
| A wrong guess costs | typing sent to the wrong computer | one more keystroke |

## Worth taking

### 1. Apple Vision for head pose on the Mac

M0's open question 5 says M4 first checks whether Apple's Vision framework can stand in for shipped face models on the Mac. GazeSwitch does that, with no model file:
- `VNDetectFaceRectanglesRequest` gives each face's yaw, pitch and roll. It needs **revision 3**: the source says earlier revisions quantize yaw to 45°.
- `VNDetectFaceLandmarksRequest`, also revision 3, runs only on the face already picked (the largest), through `inputFaceObservations`, instead of searching the frame again.
- **Both requests are built once and reused.** By the source's comment, setting `revision` on new requests every frame cost about a fifth of each frame's time.
- Capture is AVFoundation at 720p in BGRA, late frames dropped, and 10 fps by skipping frames. 720p is for the pupils; head pose alone may need less.
- Rust bindings exist at the version our objc2 crates use: `objc2-vision`, `objc2-av-foundation`, `objc2-core-media` and `objc2-core-video`, all 0.3.2.

Not known:
- how accurate Vision's yaw and pitch are at the angle a side monitor needs, and whether the face is still found there. They are not a PnP solve.
- what it costs per frame. GazeSwitch doesn't measure it, and M4 needs that number for the camera's always-warm mode.

### 2. Calibrate across postures, with a floor on each signal's spread

The source's finding (`noiseFloor` in `GazeModel.swift`):
- A one-minute calibration in one sitting posture makes the signals look far steadier than they are over a working day.
- Without a floor, their model leaned on head pitch, at 0.12 of its score per degree: slouching by 5° flipped every decision.
- Their fix adds a fixed spread to each signal's variance before solving: 1° for yaw, 5° for pitch, and 0.02 eye widths for the eye signals. They say these values keep all postures correct across a ±5° change in pitch, on their own calibration data.

The brief plans one centroid per monitor, from 1–2 s of looking at its center. With monitors side by side, yaw separates them and pitch is mostly posture, so a plain distance on yaw and pitch falls into the same trap.

Their calibration mixes postures for each target, in 11 steps of about a minute in all: sitting naturally, eyes only with the head held still, the head turned toward the other target, and the other screen's two edges. For us, with head pose only:
- collect each monitor's center and both side edges, sitting naturally. The edges matter more on large monitors and for the ultrawide stretch goal.
- skip the eyes-only steps. They teach the eye signals, and for head pose alone they put frames labelled with one monitor onto another monitor's head pose.

### 3. One classifier for N monitors, with a confidence

GazeSwitch uses a two-class linear discriminant (LDA): the two targets' pooled covariance, with the floors added on its diagonal, gives `w = S⁻¹Δ`. The score is scaled so the two calibrations sit at −0.5 and +0.5. It is 195 lines with its own Gaussian elimination, and no dependencies.

The same model for N monitors:
- pool the covariance over all monitors and add the floors;
- pick the monitor whose mean is nearest by Mahalanobis distance. With yaw and pitch only, that is a 2×2 matrix.

What it gives us:
- `GazeEstimate.confidence`, from the gap between the nearest and the second-nearest monitor.
- an order of all monitors, if M4 wants the second monitor to get shorter labels than the third. Today's `GazeSource` returns one monitor (`crates/hootkey-gaze/src/lib.rs`).
- the numbers for the report below.

### 4. A report when calibration ends

GazeSwitch shows:
- **Separation:** the Mahalanobis distance between the targets. Its words: 3 or more is "plenty", 2 or more "good enough", below 2 "switching may be unreliable". For N monitors, the smallest distance between neighbours would play this part.
- **Accuracy by posture:** the share of each step's own frames that the new model puts on the right side.
- **Weak steps:** fewer than 4 frames a second recorded, out of 10, means the face was mostly lost, for example with the head turned too far for the camera.
- **The raw frames** of the last calibration, in a JSON file of numbers only, for tuning offline.

Why for us: with the C920 on the middle monitor, a side monitor is where the face may be lost or the yaw may stop growing. The report shows that on the first calibration, not after a week of use. The JSON fits `invokes.jsonl` and `hootkey report`: M4 can tune the floors and hysteresis on real data, and its done check (95% of invokes in a logged 5-minute session) needs the log anyway.

### 5. Reject landmarks that don't look like a face

- With a mask or a hand over the nose and mouth, Vision still returns landmarks, in the wrong places.
- GazeSwitch's check (`plausible` in `GazeTracker.swift`): roll under 0.6 rad (about 35°), and the two eye centres, in face-box coordinates, more than 0.2 apart across and less than 0.7 of that apart vertically. When it fails, the eye signals are dropped and head pose is kept, since that comes from the face box.
- For us, landmarks feed the PnP solve on Windows, and bad landmarks give a bad pose that looks confident. A check like this lets the source return `None`, and the brief's fallback to the cursor's monitor takes over. The thresholds depend on the landmark model M4 picks.
- On the Mac, head pose comes from Vision's face box, as in GazeSwitch, so a mask may not hurt it. Not checked.

### 6. Smaller things

- **Cues during calibration:** a sound when recording starts, another when it ends and a third when calibration is done. Instructions are spoken for the steps where the user can't see the screen. There is 1.5 s to move after an instruction, 1 s for a new dot in the same posture, and a live "face not visible" warning. The brief highlights the monitor being looked at, so speech matters less for us; the sounds and the settle times still help.
- **Tie the calibration to the camera.** GazeSwitch prefers the built-in camera because its place relative to the screen is fixed. A moved C920 makes a calibration wrong, and on the Mac an iPhone can show up as a camera (Continuity Camera). Store the camera's unique ID, and the monitor arrangement, with the calibration, and ask for a new one when either changes. It's the same idea as M0's "key monitors by a stable ID".
- **A versioned calibration format.** An older format is dropped and the user calibrates again; it isn't converted.
- **Live rows in the tray menu:** the face's angles and the verdict, drawn as a small gauge, updated while the menu is open. Useful for judging M4 in daily use.
- **No estimate until calibrated.** GazeSwitch switches nothing before calibration. For us, `NoGaze` runs until there is a calibration for the current camera and monitors.

## Not to copy

- **The 0.4 s dwell.** A new target must win for 0.4 s, on top of a 0.35 s time constant on the score and a band of ±0.08 around the middle. That suits a keyboard, where a wrong flip sends typing to the wrong computer. We read the estimate at hotkey time, and people turn their head and press almost at once: a dwell gives the short labels to the monitor they just left, which counts against M4's 95%. A wrong guess costs us one keystroke. Keep the brief's hysteresis, keep the smoothing short, and let the invoke log show how short.
- **Holding the last target when no face is seen.** GazeSwitch keeps the current output; the brief falls back to the cursor's monitor, then the focused window's, which suits us better.
- **Eye signals in v1.** GazeSwitch adds two eye readings:
  - Vision's pupil landmark;
  - its own iris position: the darkness-weighted centre of the darkest 30% of pixels inside each eye's outline, from both eyes or neither.

  Both are smoothed and carried over blinks, and they need 720p. Together with head pose they tell "head on one screen, eyes on the other" apart, but by the source's comment, glances with the eyes only reach about ±0.2 on its ±0.5 scale. D-024 keeps head pose. This is the known next step if head pose alone misses M4's 95%, and on the Mac it needs no extra model; on Windows it needs eye outlines from whichever landmark model M4 picks.
- **Eye crops on disk.** Its diagnostic mode, off by default, saves enlarged eye crops during calibration. The brief says frames never leave memory and are never written to disk.
