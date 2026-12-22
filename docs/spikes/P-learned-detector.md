# Spike P: is a learned detector worth it, and fast enough?

Status, 2026-12-22: measured. This is M5's step 1 in [M5.md](../plans/M5.md). Nothing was trained.

- **By the plan's rule, M5 stops here.** Two of its three rows miss, and all three have to pass:

  | | Needed | Best model | |
  | --- | --- | --- | --- |
  | As if blind, on Spike F's 9 images, at no more than 813 extras | 82% found | UI-DETR-1: 79% (1,229 of 1,553) | misses |
  | Blind windows, at the same threshold | at least 135 controls and at most 67 wrong hints | UI-DETR-1: 128 and 89 | misses |
  | Speed, p50 on one performance core | 100,000 parameters or more in at most 2 ms a tile | 100,731 parameters in 1.58 ms | passes |

- **On 200 public screenshots of 20 other desktop apps the models are clearly better:** UI-DETR-1 finds 95% of the controls, today's detector 85%, at the same number of extras. The rule has no row for them. They were in the plan as a check on apps that neither side was tuned on.
- **The runtime would be ONNX Runtime,** with the network as float. RTen takes 3.7 times as long, and int8 is slower than float here.

The tool is [spikes/learned-detector](../../spikes/learned-detector/README.md), with `hootkey-bench run --boxes`, `--max-extras` and `--labels`.

## How it was measured

- **The machine:** an i7-12700H with an RTX A2000 8 GB, Windows 11 Enterprise (build 26300). The models ran in a Linux container without a network, and the corpus was mounted read-only.
- **The 9 images** are Spike F's, from 2026-12-01: the only ones with blind windows, 3 of Bambu Studio and 3 of Fusion 360.
- **Hand labels** in those 6 windows: 301 controls, and 55 places marked "can't tell", which count for neither side. They were made before any model ran, and only for controls that accessibility doesn't report as clickable. 147 of the 301 are in a gap. The merge drops hints on the others, whoever finds them, so 147 is the most anyone can reach.
- **A wrong hint** is one on nothing that clicks, or a second one on a control that has one.
- **The threshold** of each model is the lowest with at most 813 extras over the 9 images, today's number. `--max-extras` finds it.
- **UI-DETR-1** ran as on its model card, squashed to 1600×1600. **AetherUI v4-S** ran as in its package, fitted into 768×768, with dark screens made lighter. Each ran on the whole monitor, and on four overlapping quarters.
- **GroundCUA:** 10 screenshots from each of 20 apps, picked at random with a fixed seed. Of their 11,871 boxes, the 4,743 typed as a button, menu, input, navigation or sidebar, and of a usable size, are the targets. A detection on any other box is neither found nor extra.

## Results

**Your screenshots,** each detector at 813 extras (AetherUI in four parts: 812):

| | Today's | UI-DETR-1, whole | UI-DETR-1, four parts | AetherUI, whole | AetherUI, four parts |
| --- | --- | --- | --- | --- | --- |
| Threshold | 0.50 | 0.24 | 0.34 | 0.10 | 0.28 |
| Found as if blind, of 1,553 | 1,122 (72%) | 1,229 (79%) | 1,224 (79%) | 980 (63%) | 1,098 (71%) |
| Blind windows: controls with a hint | 135 | 128 | 119 | 118 | 121 |
| Blind windows: hints on nothing | 114 | 48 | 50 | 57 | 30 |
| Blind windows: second hints | 21 | 41 | 25 | 28 | 10 |
| Blind windows: can't tell | 39 | 38 | 35 | 55 | 54 |
| Time a monitor, p50 | 28 ms, one core | 454 ms on the GPU, 3.8 s on the CPU | 1.7 s on the GPU | 0.6 s on the CPU | 1.4 s on the CPU |

- **No threshold rescues the second row.** From 0.20 to 0.50, no model reaches 135 controls. The most is AetherUI in four parts at 0.20: 130, with 125 wrong hints.
- **The first row isn't missed because of how extras are counted.** 507 of today's 813 are in the two blind apps, where accessibility doesn't report many real controls. In the other five apps alone, at about today's 306 extras there, UI-DETR-1 finds 76% (1,057 of 1,384, with 314) and today's detector 71% (986).
- **The mistakes differ.** Today's detector puts many hints on Bambu Studio's 3D model and its lettering. UI-DETR-1 puts none there in one window and a few in the other. It marks the "mm" beside number fields, gives a button and its text a hint each, and misses the five tilted icons beside the plate in both windows.
- **Fusion 360 says little here.** Accessibility covers all but 3 of its 149 labelled controls. Today's detector gives 32 wrong hints there, UI-DETR-1 one.

**GroundCUA,** each at no more than today's 9,524 extras:

| | Today's | UI-DETR-1, whole | UI-DETR-1, four parts | AetherUI, whole | AetherUI, four parts |
| --- | --- | --- | --- | --- | --- |
| Controls found, of 4,743 | 4,025 (85%) | 4,505 (95%) | 4,518 (95%) | 4,321 (91%) | 4,313 (91%) |

- **At about the same share found,** UI-DETR-1 in four parts (threshold 0.40, 87%) has 717 hints on nothing that GroundCUA lists, and today's detector 2,234. Second hints are 4,777 against 6,548. Today's are counted over the hints that the merge keeps, at most 200 a picture.
- **UI-DETR-1 hasn't seen these.** Its card lists 2,656 training screenshots from six sets, none of them GroundCUA. AetherUI's makers name no sources, only "18,568 images across 7 OSes", so for it that isn't known.
- **GroundCUA's types tell a control from a label only in part:** 4,851 boxes (41%) have none, and 1,136 are "Others".

**Speed,** p50 per tile on one core, with the pixels' conversion and picking the peaks included (n = 240):

| Parameters | Multiplications | ONNX Runtime, performance core | efficiency core | RTen, performance core | ONNX Runtime, int8, performance core |
| --- | --- | --- | --- | --- | --- |
| 34,067 | 18.5 million | 1.03 ms | 1.86 ms | 3.58 ms | 2.44 ms |
| **100,731** | 40.0 million | **1.58 ms** | 3.01 ms | 5.87 ms | 3.08 ms |
| 163,139 | 70.6 million | 2.17 ms | 4.40 ms | 8.60 ms | 3.86 ms |
| 294,587 | 95.6 million | 2.75 ms | 5.57 ms | 10.33 ms | 4.05 ms |

- A second performance core gave the same within 4%. Both runtimes gave the same output for the same file.
- Int8 is the usual QDQ format. The other one, `ConvInteger`, took ONNX Runtime 11 to 42 ms, and RTen about as long as float.
- At the 200 tiles a minute that vision searches on average, the 100,731-parameter network would cost 0.5% of a core.

## What it means

- **The plan's reason for stopping:** if networks hundreds of times the student's size can't do it on your screenshots, the student hardly will. UI-DETR-1 has about 340 times the parameters of the network that is fast enough.
- **What speaks against stopping:** on the 20 other apps the big network can do it, and it was trained on websites only. The blind windows here are two screens of one app, and three windows of another with almost nothing in a gap. Two of today's detector's rules were chosen on those Bambu Studio images.
- **What the user would gain at best,** with a student as good as UI-DETR-1: in these 6 windows, 89 wrong hints instead of 135, and 7 controls fewer with a hint.

## Not measured

- **The M1.** The timing there matters only if M5 goes on.
- **A trained student.** How close 100,000 parameters come to 34 million isn't known.
- **AetherUI on a GPU,** and its newer v5, which its makers call faster but not better.
- **UI-DETR-1 with a clean-up of second hints.** 41 of its 89 wrong hints are of that kind. It wouldn't change the rule's outcome, since the controls it finds stay under 135 at every threshold tried.
- **UI-DETR-1's file** holds one Python type that PyTorch's strictest mode refuses, `argparse.Namespace`. RF-DETR's own loader allows it with its default settings, still without running code from the file, and that is how it was opened.
