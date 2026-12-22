# Spike P: a learned detector

Step 1 of [M5's plan](../../docs/plans/M5.md). The results are in [P-learned-detector.md](../../docs/spikes/P-learned-detector.md).

## How to run it

From this folder, with Docker and the GPU:

1. `docker build -t hootkey-spike-p .`, then `fetch.py` in the container downloads the models and the sample into `logs/data`.
2. `detect.py ui-detr-1|aether whole|four OUT.json DATASET_DIR...` writes a model's boxes. Give it `--network none` whenever the corpus is mounted.
3. `hootkey-bench run --corpus DIR --boxes OUT.json --max-extras 813 --labels logs/labels.json` scores them.
4. `nets.py` writes the untrained networks, and `speed/` times them: `student-speed --ort onnxruntime.dll --nets logs/data/nets --cpu 2`.

Don't pass `num_classes=1` to RF-DETR for UI-DETR-1: it grows the head to two copies of its one class, and each box then takes two of the 300 places.

## Files

`pick.py` and `fetch.py` choose and download the sample, `Dockerfile` builds the container, `detect.py` runs a model, `groundcua_types.py` and `groundcua_coco.py` read GroundCUA, `pictures.py` draws the hints in the blind windows, and `pickle_types.py` lists what a checkpoint would import, without running it. Models run in the container without a network, with the corpus read-only. Everything from the corpus stays in `logs/`, which git ignores, the labels too.
