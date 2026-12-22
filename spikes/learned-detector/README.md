# Spike P: a learned detector (unfinished)

Step 1 of [M5's plan](../../docs/plans/M5.md). State on 2026-12-22.

## Results so far

On Spike F's 9 images, each at its lowest threshold with at most 813 extras. The hand labels (301 controls and 55 "can't tell" in the 6 blind windows) were made before any model ran.

| | Needed | Classical | UI-DETR-1, whole | UI-DETR-1, four parts | AetherUI, whole | AetherUI, four parts |
| --- | --- | --- | --- | --- | --- | --- |
| Targets found as if blind, of 1,553 | 82% | 1,122 (72%) | 1,229 (79%) | 1,224 (79%) | 980 (63%) | 1,098 (71%) |
| Blind windows: controls with a hint, of 147 in a gap | 135 | 135 | 128 | 119 | 118 | 121 |
| Blind windows: wrong hints (on nothing, or a second one) | at most 67 | 135 | 89 | 75 | 85 | 40 |
| Time per monitor, p50 | | | 454 ms, GPU | 1,710 ms, GPU | 621 ms, CPU | 1,445 ms, CPU |

- **By the plan's rule, both quality rows miss.** Over the thresholds tried (0.20 to 0.50), no model reaches 135 controls: the most is AetherUI in four parts at 0.20, with 130, and 125 wrong hints.
- **507 of the classical detector's 813 extras are in the two blind apps,** where accessibility doesn't report many real controls. So the first row counts some correct finds there as extras, for every detector.
- **GroundCUA's types** tell a control from a label only in part: of 11,871 boxes in the sample, 4,851 (41%) have no type, and 1,136 are "Others". The classical detector finds 4,025 of 4,743 typed controls (85%) there, with 9,524 extras.
- **UI-DETR-1's file** isn't opened by PyTorch's strictest mode, as it holds an `argparse.Namespace`. RF-DETR's own loader opens it with its defaults: `weights_only` stays on, and that type is allowed. `pickle_types.py` lists the file's four imports without running it.
- **Don't pass `num_classes=1` to RF-DETR here.** It grows the head to two copies of the one class, and each box then takes two of the 300 places.

## Left to do

1. Score GroundCUA for the two models: `logs/gc.sh` writes `logs/data/boxes/g-*.json`, then `hootkey-bench run --corpus logs/data/gc --boxes FILE --max-extras 9524`.
2. UI-DETR-1's time on the CPU (`detect.py --cpu`).
3. The speed test of four untrained networks, in ONNX Runtime and RTen. Not started.
4. The pictures for the user (`hootkey-bench run --boxes FILE --draw DIR`, into the git-ignored `logs/`), the doubtful labels, the write-up and the decision.

## Files

`pick.py` and `fetch.py` choose and download the sample, `Dockerfile` builds the container, `detect.py` runs a model, `groundcua_types.py` and `groundcua_coco.py` read GroundCUA. Models run in the container without a network, with the corpus read-only. Everything from the corpus stays in `logs/`, which git ignores, the labels too.
