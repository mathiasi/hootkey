# Spike N: faces, landmarks and pose

Status, 2026-12-11: done. This is M4's step 2 in [M4.md](../plans/M4.md). The decision is D-066:
- **YuNet finds the face, and Qualcomm's 3DMM fits it.** YuNet runs at 320×240, once every 10 frames or when the face is lost. The 3DMM runs on every frame, and between detections its box follows the last frame's landmarks.
- **Yaw and pitch from our PnP** are the features, as M4 planned. The head's position isn't.
- **5 fps, not 10.** The pair costs 3.08% of a core at 5 fps in the spike, and 6.17% at 10.
- **Head pose alone separates the monitors' middles, but not their shared edges.** Calibrated as you sit and tested on another pass, Qualcomm's landmarks put 95–97% of frames on the right monitor at the monitors' middle columns of dots, and 73–75% at the side dots. Both are pooled over the three monitors; each monitor's own share wasn't tabulated. M4's 95% check in step 8 shows what that means for real invokes.

The tool is `spikes/headpose`, built natively with `cargo build --release --manifest-path spikes/headpose/Cargo.toml` and run as `spikes\headpose\target\release\headpose.exe models|bench|live|pass|trial|analyse` from the repository's root. It needs ONNX Runtime's DLL and the model files in `%LOCALAPPDATA%\hootkey-spike-n\` (`ort\`, `models\`); `--ort` and `--models` point elsewhere. In `models\`, the files keep their downloaded names: `face_detection_yunet_2026may.onnx` (`yunet_2026may.onnx` also loads), Qualcomm's `facemap_3dmm.onnx` and `.data`, `meanFace.npy`, `shapeBasis.npy`, `blendShape.npy` and `face_det_lite.onnx`, and MediaPipe's two models converted to `face_detector.onnx` and `face_landmarks_detector.onnx`.
  - **MediaPipe's conversion:** `face_landmarker.task` is a zip. Take `face_detector.tflite` and `face_landmarks_detector.tflite` out of it. Then, in Python 3.12 with TensorFlow 2.19.1 and tf2onnx 1.17.0, convert each: `python -m tf2onnx.convert --tflite face_detector.tflite --output face_detector.onnx --opset 17`, and the same for `face_landmarks_detector`. `headpose models` then runs both on a fixed pattern and prints each output's first values and sum. It doesn't compare them itself: compare by hand with TFLite's sums on the same pattern. `spikes/headpose/tflite_parity.py` prints those: run `python -I spikes/headpose/tflite_parity.py DIR` in the Python used for the conversion, with DIR the folder of the two `.tflite` files. In the spike they were 137424.75 for `regressors`, −37066.379 for `classificators`, 127969.133 for the 1,434 landmark values and −23.8844 for the presence. The spike's ONNX files print 137424.747, −37066.366, 127969.171 and −23.884.
  - **The pick alone:** `--cands pair-track --fps 5` needs only YuNet and Qualcomm's 3DMM files, for example `headpose.exe live --seconds 30 --no-preview --cands pair-track --fps 5`. The default list of candidates loads MediaPipe too.
- **Frames** come from Spike M's Media Foundation reader: the C920 at 640×480 YUY2, exclusive, 10 fps (5 fps in one cost run). Each frame becomes RGB (BT.601), then a pyramid at 640, 320 and 160 wide. Each model takes its input from the pyramid by an affine map with bilinear sampling.
- **Candidates,** all on the same frames, one after another on one worker thread:
  - `yunet640` and `yunet320`: YuNet alone, its box and 5 points, on the frame at 640×480, or at 320×240 padded to 320×256.
  - `mediapipe`: BlazeFace short range on every frame, then the Face Landmarker on a 256×256 crop, 1.5 times the face and turned upright by the eyes. The crop follows the last frame's landmarks, and BlazeFace's box when there are none. 9 of its 478 points go to the pose.
  - `qualcomm`: Face-Det-Lite on the grey frame, then facemap_3dmm on the box, 10% larger, as Qualcomm's app does. Its 265 parameters give 68 points through Qualcomm's mean face and bases; 10 go to the pose. The 3DMM also gives its own pitch, yaw and roll ("qualcomm-3dmm"). In these runs its input's outermost samples blended in the pixels just outside the box, and boxes over 256 pixels were read from the half-size frame. Qualcomm's app resizes the box alone from the full-size frame, repeating its edge; the tool now does too. Not rerun.
  - `pair` and `pair-track`, added after pass 2: YuNet at 320×240 for the box, then the 3DMM. YuNet 320's box is Face-Det-Lite's within a few percent: width ×0.98, height ×1.02, centre 1–2% off, medians over 4,559 frames of passes 1 and 2. `pair` runs YuNet on every frame. `pair-track` runs it every 10th frame, or after a frame with no plausible face; in between, the box keeps the relation to the 68 points' centre and spread that it had on the last detector frame.
- **ONNX Runtime 1.31.1** on the CPU, loaded by `ort` =2.0.0-rc.15 (`load-dynamic`): one session per model, one thread each, graph optimisation level 3. The time per model is the worker thread's cycles over the run, at the core's rate (2.66 GHz).
- **Pose:** our PnP, damped Gauss-Newton on rotation and translation, started from the last frame's pose and 5 fixed guesses. A generic face in mm, with the nose tip at the origin. The camera is assumed to see 60° across; it wasn't calibrated. Yaw and pitch come from the face's forward direction: yaw positive towards the laptop, on your left, and pitch positive up. "Hit" is where the nose's line meets the camera's plane.
- **Plausibility check,** M4's, on the eyes' spacing measured against the box: across, divided by the box's width, over 0.2; up and down, divided by the box's height, under 0.7 times the first. A frame that fails gives no pose.
- **A run's result:** a run that is stopped, loses the camera, can't show a dot or can't write its log ends with an error and says why. The analysis compares and calibrates only on complete runs, and only between runs where Windows gave the same monitors in the same places. These checks came after the runs here, which all ended complete with the same monitors.
- **A pass** shows a red dot at 5 points per monitor: the centre, the left and right edges at 6% and 94% of its width, and the top and bottom at 8% and 92% of its height. It does this in three postures: as you sit, leaning back, and leaning in. Each posture's 15 dots are shuffled so that the next dot is always on another monitor. Each dot gets 1.5 s to settle and 3 s of samples, and an 8 s banner comes before each posture. That's 45 dots in 3 min 48 s.
- **The analysis,** `headpose analyse`, follows M4's classifier: each monitor's mean over its calibration frames, one covariance pooled over the monitors, a floor added to each feature's variance (1° for yaw, 5° for pitch, GazeSwitch's), and the nearest monitor by Mahalanobis distance. It calibrates on the centre and the left and right edges, as M4's calibration will, and tests on all 5 points.
- **Privacy:** frames stay in memory, and each is dropped when the next comes. The logs, in `spikes/headpose/logs/` (git-ignored), hold numbers only:
  - per frame and candidate: found or not, scores, the box, the landmarks in box coordinates, the pose, and the times
  - the dots and their times
  - the monitors' rectangles
  
  The live preview, mirrored and in memory, was on only in the first 60 s check. No image was saved or shown anywhere else.

The machine: an i7-12700H, Windows 11 Enterprise 26H2 (build 26300). Hootkey's held build ran throughout; it doesn't use the camera.

**The desk** (M4's open question 5), recorded before the first pass:
- The C920 sits centred on the top edge of the middle monitor (DISPLAY6, 2560×1440, primary).
- The laptop's panel (DISPLAY1, 2560×1600 at 150%) is left of it and lower. The right monitor is DISPLAY5, 2560×1440.
- The eyes are 60–75 cm from the middle monitor.

## Licences

Checked before any download. M4's rule (M0's answer 5): permissive weights are enough for the free edition, and `MODELS.md` records each model's training data and its terms.

| Candidate | Files | Weights | Training data |
| --- | --- | --- | --- |
| YuNet | `face_detection_yunet_2026may.onnx` from OpenCV's model zoo | MIT (the zoo's folder); BSD-3-Clause upstream (libfacedetection.train) | WIDER FACE, CC BY-NC-ND; the 5 points' labels come from InsightFace's SCRFD, for non-commercial use only |
| MediaPipe | `face_landmarker.task` (float16, v1): BlazeFace short range and Face Mesh V2 in TFLite | Apache-2.0, by Google's model cards (2021-06-09 and 2022-09-15) | Not named; the cards describe images from phones and AR apps |
| Qualcomm | `face_det_lite` and `facemap_3dmm`, ONNX float, ai-hub-models v0.68.0; the 3DMM's `meanFace`, `shapeBasis` and `blendShape` | BSD-3-Clause, by the v0.68.0 manifests | "A proprietary dataset of faces", not released |

- **Qualcomm's terms changed this year.** Up to v0.43.0 (December 2025), compiled assets from AI Hub were under the Qualcomm AI Hub Proprietary License. v0.44.0 (2026-01-13) dropped that clause. The zips hold no licence file, only the model and `metadata.json`.
- **MediaPipe has no official ONNX.** The spike converted its two TFLite models with tf2onnx 1.17.0 (TensorFlow 2.19.1, opset 17). On a fixed test pattern the ONNX outputs matched TFLite's closely: the 1,434 landmark values summed to 127969.171 against 127969.133, and the face's presence was −23.8844 in both. Apache-2.0 allows the conversion.
- **ONNX Runtime 1.31.1** is MIT. Its zip matched the release's published SHA-256.

Every download went into a new, empty folder of its own, with its SHA-256 recorded. `MODELS.md` lists the two models D-066 picks.

## The runs

| Run | When | What |
| --- | --- | --- |
| Live check | 12-10 14:32 | 60 s with the preview, the first four candidates, you in view |
| Pass 1 | 12-10 14:36–14:40 | 45 dots, three postures; yunet640, yunet320, mediapipe, qualcomm |
| Hand | 12-11 09:22 | A hand over the mouth, then a control; the 3 centres twice each, 3 s a dot |
| Cost 1 | 12-11 09:23–09:27 | Each first candidate alone for 60 s, no preview, no dots, you working as usual |
| Pass 2 | 12-11 09:27–09:31 | As pass 1, the next morning |
| Pair check | 12-11 10:25 | 20 s: qualcomm, pair, pair-track |
| Pass 3 | 12-11 10:26–10:30 | As pass 1, with yunet320, mediapipe, qualcomm, pair, pair-track |
| Cost 2 | 12-11 10:30–10:32 | pair-track alone, 60 s at 5 fps, then 60 s at 10 fps |

Each pass read 2,281–2,282 frames and dropped 1–4 while the worker was busy, and had 1,349–1,351 frames in its sample windows. No run had a read error.

## Faces found

YuNet 320, Qualcomm and both pairs found a face in every sample frame of every pass: 100% in each monitor and posture (n = 148–152 frames per cell).

- **MediaPipe lost the face leaning in towards the right monitor:** 62.7%, 86.0% and 62.0% found in passes 1–3 (n = 150 each), and 97.3% leaning in towards the laptop in pass 1. Everywhere else, 100%.
- **YuNet's 5 points often failed the plausibility check leaning in,** at 640×480: 53.3% and 82.0% of frames posed on the side monitors in pass 1. At 320×240: 98.7% and 88.0%. In passes 2 and 3, YuNet 320 posed 100%.

## Steadiness

The yaw's standard deviation within one dot's 3 s sample, the median over its 43–45 windows, degrees:

| Source | Pass 1 | Pass 2 | Pass 3 |
| --- | --- | --- | --- |
| yunet640 | 1.66 | 2.21 | – |
| yunet320 | 1.52 | 1.83 | 1.98 |
| mediapipe | 0.73 | 1.13 | 0.76 |
| qualcomm | 0.67 | 1.12 | 0.75 |
| qualcomm-3dmm | 0.49 | 0.66 | 0.54 |
| pair | – | – | 0.89 |
| pair-track | – | – | 0.82 |

YuNet's 5 points are 1.6–2.6 times as noisy as Qualcomm's 68.

## On the right monitor

Share of the frames with a usable pose that the nearest monitor got right, from yaw and pitch. A frame with no face, a face that failed the plausibility check, or no pose isn't counted here; how often that happened is under Faces found and the plausibility check's margins. Three tests:
- **Across passes,** the one most like Hootkey's use: calibrated as you sit on one pass, tested on all 45 dots of another. Over the 6 ordered pairs of passes 1–3. The pairs ran only in pass 3, so they can't be tested across passes.
- **One posture left out:** calibrated on two postures of a pass, tested on the third.
- **Sit only:** calibrated as you sit, tested on leaning back and in, in the same pass.

**Across passes, calibrated as you sit,** mean of the 6 pairs (lowest):

| Source | All dots | Middle column: centre, top, bottom | Side edges |
| --- | --- | --- | --- |
| yunet320 | 80.5 (73.5) | 86.7 (76.8) | 71.2 (68.2) |
| mediapipe | 83.3 (77.3) | 92.2 (82.7) | 69.4 (62.9) |
| qualcomm | 86.9 (84.7) | 95.0 (91.1) | 74.7 (69.1) |
| qualcomm-3dmm | 87.1 (79.5) | 96.6 (88.6) | 72.9 (65.9) |

n = 1,262–1,350 frames per pair. Calibrated on all three postures instead, each gains 1–4 points overall: Qualcomm 87.9 overall, 96.6 at the middle column, 74.9 at the edges. YuNet 640 ran only in passes 1 and 2: 82.5 (80.1) overall.

**Within each pass,** mean of the three postures left out / sit only:

| Source | Pass 1 | Pass 2 | Pass 3 |
| --- | --- | --- | --- |
| yunet640 | 77.3 / 77.7 | 82.3 / 77.0 | – |
| yunet320 | 82.4 / 86.5 | 79.5 / 73.9 | 77.6 / 82.2 |
| mediapipe | 87.6 / 88.8 | 81.2 / 75.3 | 84.5 / 86.2 |
| qualcomm | 88.0 / 89.8 | 81.0 / 79.8 | 89.0 / 93.3 |
| pair | – | – | 86.8 / 88.9 |
| pair-track | – | – | 87.2 / 90.2 |

n = 354–450 frames per posture left out, and 804–900 for sit only. In pass 3, the pairs were 2–4 points below Qualcomm's own detector, and 2–4 above MediaPipe.

**Other features,** across passes, calibrated as you sit:
- **"Hit"** (where the nose's line meets the camera's plane) did better than yaw and pitch for YuNet 320, MediaPipe and Qualcomm, by 0.4–1.9 points on average, and 0.1 worse for YuNet 640. But it did worse in some pairs of passes: Qualcomm's lowest was 79.8 against 84.7.
- **The head's x and y as two more features** helped in passes 1 and 2 with a posture left out: MediaPipe 88.8 and 89.4 against 87.6 and 81.2. Not in pass 3: Qualcomm 79.9 against 89.0. And calibrated as you sit, they did worst: 63–75% in passes 2 and 3, against 74–93% without them. Leaning moves the head, and the calibration as you sit doesn't see that.

**Where the misses go: the side edges.** A dot at a monitor's edge beside its neighbour is a bezel away from the neighbour's dot. The head turns only part of the way to a dot, and the eyes do the rest. How far it turns depends on where it came from. Mean yaw as you sit, Qualcomm, degrees:

| Edge | Pass 1 | Pass 2 | Pass 3 |
| --- | --- | --- | --- |
| Laptop's right edge / middle monitor's left edge | 23.4 / 14.5 | 38.4 / 21.2 | 22.1 / 21.9 |
| Middle monitor's right edge / right monitor's left edge | −12.9 / −10.1 | −1.3 / −15.2 | −14.3 / −18.5 |

The two sides were 0.2–17° apart, and once in the wrong order. The monitors' centres were 14–29° (laptop) and 27–35° (right) from the middle monitor's, as you sit.

## Separation

The smallest Mahalanobis separation between neighbouring monitors, yaw and pitch, calibrated on all postures / as you sit. M4's words: 3 or more is plenty, 2 or more is enough, under 2 may be unreliable.

| Source | Pass 1 | Pass 2 | Pass 3 |
| --- | --- | --- | --- |
| yunet320 | 2.08 / 2.18 | 1.80 / 3.86 | 1.88 / 1.95 |
| mediapipe | 2.29 / 2.11 | 1.81 / 3.30 | 1.71 / 1.72 |
| qualcomm | 2.43 / 2.24 | 2.15 / 4.32 | 1.88 / 1.82 |
| pair-track | – | – | 1.84 / 1.93 |

The closest pair was the laptop and the middle monitor in 19 of these 20 cells. The calibration's edge dots pull the neighbours' means together, so a calibration like M4's will often report about 2.

## Time and cost

**Per model,** ms of one core's cycles per run, pass 3 (YuNet 640: pass 2):

| Model | n | p50 | p95 |
| --- | --- | --- | --- |
| yunet320 | 4,827 | 1.84 | 3.03 |
| yunet640 | 2,278 | 6.19 | 8.85 |
| blazeface | 2,279 | 1.20 | 2.15 |
| landmarker (MediaPipe) | 2,251 | 5.40 | 8.08 |
| facedetlite | 2,279 | 22.94 | 31.72 |
| facemap3dmm | 6,709 | 3.65 | 5.04 |

Our PnP took 0.02 ms at p50 and 0.04–0.05 ms at p95. That's wall time, and the per-candidate costs below include it; the tool now logs PnP's thread cycles instead. On a synthetic frame (`bench`, n = 200) the models' p50 was 4–14% higher.

**Per candidate,** all its models per frame, mean ms in pass 3: yunet320 2.08, pair-track 4.05, pair 5.77, mediapipe 7.05 (BlazeFace on every frame), qualcomm 28.24.

**The whole process with one candidate,** 60 s with a face in view. It includes reading the camera, the full-frame conversion and pyramid (1.13–1.61 ms per frame), the models, and a log line per frame:

| Candidate | fps | Frames | % of a core | Models, ms per frame |
| --- | --- | --- | --- | --- |
| yunet320 | 10 | 596 | 4.62 | 2.08 |
| yunet640 | 10 | 597 | 13.19 | 7.73 |
| mediapipe | 10 | 597 | 15.69 | 11.42 |
| qualcomm | 10 | 597 | 30.24 | 28.12 |
| pair-track | 10 | 597 | 6.17 | 4.09 |
| pair-track | 5 | 298 | 3.08 | 3.95 |

- **Nothing here fits M4's 3% at 10 fps** (open question 4). YuNet 320 alone came closest: 4.62%, of which its model was 2.1 points.
- **The pair at 5 fps is 3.08%:** 2.0 points of models, 0.6 of conversion, and 0.6 for the camera, the threads and the log. Hootkey needs no full-frame RGB or pyramid: YuNet wants 320×240 and the 3DMM a 128×128 crop. So it should come in under 3%; not measured.
- **The cost runs vary.** MediaPipe alone took 11.42 ms per frame against 7.05 in pass 3; its landmarker 6.12 ms at p50 and 9.19 mean, against 5.40 at p50 in pass 3. You were working as usual, so other programs shared the cores and caches. Not looked into further.
- **The camera kept 5 fps when asked:** 298 frames in 60.0 s.

**Following the face** (`pair-track`): the box followed the landmarks on 2,010 of 2,235 frames with a face in pass 3. When YuNet ran again after 9 followed frames, its box overlapped the followed one by 0.92 at p50 and 0.73 at p10 (intersection over union, n = 222). At 5 fps, after 2 s of following: 0.89 at p50 and 0.79 at p10 (n = 28).

## Delay

From the dot being sent to its window, and from the head starting to turn, to a settled estimate, ms, p50 / p90. The first includes painting and showing the dot (under Not measured). The head starts to turn at the first frame whose raw yaw is 5° from where it was. The estimate is settled when it's the dot's monitor and stays so until the next dot. A One Euro filter (1 Hz when still, beta 0.3 per °/s) and hysteresis of 0.5. Calibrated with one posture left out. Pass 3, filter on.

The 5 fps columns replay every other frame of the 10 fps pass. The candidates saw every frame, so pair-track's detector ran every 10th frame of the pass: once in the time of 5 kept frames, not 10 as it would at 5 fps, and sometimes on a frame the replay drops. They show what dropping half the frames does, not the delay of the chosen setup at 5 fps.

| Source | 10 fps, from the dot | from the head | 5 fps, from the dot | from the head | Settled |
| --- | --- | --- | --- | --- | --- |
| yunet320 | 876 / 3339 | 306 / 2498 | 876 / 2114 | 306 / 1490 | 33–34 of 42 |
| mediapipe | 840 / 1461 | 199 / 406 | 872 / 1557 | 214 / 407 | 33 of 42 |
| qualcomm | 864 / 1370 | 220 / 427 | 893 / 1394 | 238 / 524 | 36 of 42 |
| pair | 842 / 1373 | 198 / 406 | 871 / 1373 | 198 / 501 | 34 of 42 |
| pair-track | 827 / 1307 | 115 / 404 | 840 / 1307 | 211 / 500 | 33 of 42 |

- **Most of the delay is the person:** 0.8–0.93 s from the dot at p50, at either rate, in all three passes.
- **The 5 fps replay added 0–100 ms at p50 after the head turned,** in all three passes, and up to about 200 ms at p90 for the landmark models.
- **The filter cost 0–80 ms at p50** after the turn, and nothing for most sources.
- 6–9 of the 42 moves never settled within the dot's 4.5 s. Which dots they were wasn't tabulated.

## A hand over the mouth

n = 1 trial: the three monitors' centres, twice each, with a hand over the mouth, then without. 90 frames per phase, calibrated on pass 1.

| Source | Found with the hand | On the right monitor, hand / control |
| --- | --- | --- |
| yunet640 | 100% | 58.9 / 93.3 |
| yunet320 | 100% | 95.6 / 100.0 |
| mediapipe | 100% | 85.6 / 100.0 |
| qualcomm | 100% | 100.0 / 100.0 |
| qualcomm-3dmm | 100% | 100.0 / 100.0 |

The pairs weren't in the trial; their two parts each held here.

## A second face

The trial with a second face was skipped, but pass 2 had one: someone was in view during its first posture, by your account. No images are kept, so where they stood and how large their face was isn't known.
- **Pass 2:** two or more faces in 877 of 1,350 sample frames for YuNet 640, 105 for YuNet 320, 123 for MediaPipe and 139 for Qualcomm. Most came in the first posture and the countdown before it; YuNet's and Qualcomm's at the same dots. The pose used the largest face: 100% found and posed in those cells, and 87.8–94.0% on the right monitor with that posture left out of the calibration, against 59.3–67.1% for leaning back and 86.4–92.5% for leaning in (yaw and pitch). So the largest face was most likely yours.
- **Passes 1 and 3:** 0–68 frames per detector. pair-track counts faces only on its detector frames: 0.

## The plausibility check's margins

On the frames with a face, all passes:
- **Across:** the eyes' spacing was 0.26–0.32 of the box's width at p1 for the landmark models in passes 2 and 3, against the limit of 0.2. In pass 1, MediaPipe's was 0.19 and Qualcomm's 0.21; YuNet 640's 0.15.
- **Up and down:** under 0.18 of the spacing at p99 for the landmark models, against 0.7.
- **Failures:** 0–29 frames of 2,164–2,281 for the landmark models, the 29 MediaPipe's in pass 1; 2 for pair-track. YuNet 640 failed 116 in pass 1.

So the limits catch YuNet's bad points leaning in, and hardly touch the landmark models.

## What this means for Hootkey

- **The landmark models are about equal; the detectors aren't.** Qualcomm's 3DMM and MediaPipe's landmarker were within 0–5 points of each other. They were about twice as steady as YuNet's 5 points, and 3–6 points better across passes. Qualcomm's Face-Det-Lite costs 23 ms a frame, so the pair puts the 3DMM on YuNet 320's box instead, at 2–4 points below Qualcomm's own detector in pass 3. MediaPipe lost the face leaning in towards the right monitor, in all three passes.
- **Following the face is as good as detecting it.** pair-track was as steady and as often right as pair (87.2 against 86.8 with a posture left out), for 1.7 ms less a frame.
- **5 fps costs about 0.1 s after a turn** in the replay, against half the cycles. A pass at 5 fps, with the detector every 10th frame, would give the chosen setup's own delay; not measured.
- **Yaw and pitch are enough as features.** The hit and the head's position didn't help consistently, and position hurt when calibrated as you sit. The calibration still saves position, as M4 planned, for tuning later.
- **The 95% bar is at risk near shared edges.** At the monitors' middle columns, pooled over the three monitors, Qualcomm's landmarks calibrated as you sit were right on 95.0–96.6% across passes; at the side edges, 72.9–74.7%. A target near the edge beside another monitor is where head pose alone will miss. M4's check in step 8 has buttons anywhere on a monitor and will say how often that happens in use. Eye signals stay the known next step (M4.md, "Not in M4").
- So D-066 takes YuNet 320 with Qualcomm's 3DMM, following between detections, yaw and pitch, at 5 fps.

## Not measured

- **The pair across passes,** and in the hand trial: it ran only in pass 3. Its parts were each measured across passes and in the trial.
- **The pair at 5 fps in a pass:** pass 3 ran at 10 fps, and 5 fps was every other of its frames, with pair-track's detector once in the time of 5 kept frames. The camera at 5 fps ran only in the cost run, with no dots.
- **The screen's own delay:** in these runs a dot's time was when it was sent to its window, so "from the dot" includes painting and showing it, likely a refresh or two. The tool now logs when DwmFlush returned after the dot was painted. When the panel lit wasn't measured; that needs a light sensor.
- **Hootkey's own cost:** without the spike's full-frame conversion, pyramid and log, at 5 fps. Nor Windows' camera service at 5 fps.
- **320×240 for the 3DMM:** its crop came from the 640×480 frame. D-063's size stays.
- **The camera's real field of view.** The pose assumed 60° across; the calibration absorbs a wrong focal length for yaw and pitch, but not exactly.
- **Glasses, other people, other light:** one person, one room, daytime.
- **Eyes-only glances:** the dots asked you to look naturally, and the misses at the edges are partly that.
- **A second face larger than yours,** which the largest-face rule would follow.
- **MediaPipe with its detector only every Nth frame.** Its landmarker alone is 5.4 ms, above the 3DMM's 3.7.
