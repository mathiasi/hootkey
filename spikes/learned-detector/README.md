# Spike P: a learned detector

Step 1 of [M5's plan](../../docs/plans/M5.md). The results are in [P-learned-detector.md](../../docs/spikes/P-learned-detector.md).

## How to run it

From this folder, with Docker, a GPU and a Bash shell. In Git Bash, set `MSYS_NO_PATHCONV=1` first and use `$(cygpath -m "$PWD")` for `$PWD`. `CORPUS` is the folder of the collected runs, and `RUNS` the names of the runs to use, with spaces between them. The spike used all 3 runs of 2026-12-01.

1. Build the container, then download the models and the sample into `logs/data`. This is the only step with a network:

   ```bash
   docker build -t hootkey-spike-p .
   docker run --rm -v "$PWD:/work:ro" -v "$PWD/logs/data:/data" hootkey-spike-p python fetch.py
   ```

2. Make the sample a dataset that the bench reads, and write the untrained networks:

   ```bash
   offline() { docker run --rm --network none --cap-drop ALL --security-opt no-new-privileges -v "$PWD:/work:ro" -v "$PWD/logs/data:/data" "$@"; }
   offline hootkey-spike-p python groundcua_coco.py /data/groundcua /data/gc/annotations.json
   offline hootkey-spike-p python nets.py /data/nets
   ```

3. Write a model's boxes, with `ui-detr-1` or `aether`, and `whole` or `four`. `--gpus all` is for UI-DETR-1; without a GPU, add `--cpu` at the end:

   ```bash
   offline --gpus all -v "$CORPUS:/corpus:ro" hootkey-spike-p python detect.py ui-detr-1 whole /data/boxes/c-uidetr-whole.json $(printf '/corpus/%s ' $RUNS)
   offline --gpus all hootkey-spike-p python detect.py ui-detr-1 whole /data/boxes/g-uidetr-whole.json /data/gc
   ```

4. Score them on the same runs, since an image without boxes is an error, and so is a label for a run that isn't there. 813 is today's number of extras over all 3 runs:

   ```bash
   hootkey-bench run $(printf -- "--corpus $CORPUS/%s " $RUNS) --boxes logs/data/boxes/c-uidetr-whole.json --max-extras 813 --labels logs/labels.json
   hootkey-bench run --corpus logs/data/gc --boxes logs/data/boxes/g-uidetr-whole.json --max-extras 9524
   ```

5. Time the networks, with the ONNX Runtime that `scripts/fetch-models.ps1` places in `models/`: `cargo run --release --manifest-path speed/Cargo.toml -- --ort ../../models/onnxruntime/onnxruntime.dll --nets logs/data/nets --cpu 2`.

Don't pass `num_classes=1` to RF-DETR for UI-DETR-1: it grows the head to two copies of its one class, and each box then takes two of the 300 places.

## Files

`pick.py` and `fetch.py` choose and download the sample, `Dockerfile` builds the container, `detect.py` runs a model, `groundcua_types.py` and `groundcua_coco.py` read GroundCUA, `pictures.py` draws the hints in the blind windows, `ideas.py` is the clean-up and the filter tried after the results, and `pickle_types.py` lists what a checkpoint would import, without running it. Models run in the container without a network, with the corpus read-only. Everything from the corpus stays in `logs/`, which git ignores, the hand labels too. They took the most work, and another detector can't be scored on the blind windows without them, so copy `logs/labels.json` out before you remove this folder.
