# SPDX-License-Identifier: GPL-3.0-or-later
"""Runs MediaPipe's TFLite originals on the fixed synthetic pattern that
`headpose models` gives the ONNX conversions, and prints each output's
first values and sum, to compare by hand. No camera data.

    python -I spikes/headpose/tflite_parity.py DIR

DIR holds face_detector.tflite and face_landmarks_detector.tflite, taken
out of face_landmarker.task. Run it in the Python used for the conversion
(TensorFlow 2.19.1)."""
import sys, json
import numpy as np
import tensorflow as tf

B = sys.argv[1]


def pattern(h, w, lo, hi):
    y, x, c = np.meshgrid(np.arange(h), np.arange(w), np.arange(3), indexing='ij')
    v = ((x * 7 + y * 13 + c * 31) % 256) / 255.0
    return (lo + v * (hi - lo)).astype(np.float32)[None]


out = {}
for name, h, lo, hi in [('face_detector', 128, -1.0, 1.0), ('face_landmarks_detector', 256, 0.0, 1.0)]:
    it = tf.lite.Interpreter(model_path=f'{B}/{name}.tflite')
    it.allocate_tensors()
    i = it.get_input_details()[0]
    it.set_tensor(i['index'], pattern(h, h, lo, hi))
    it.invoke()
    o = {}
    for d in it.get_output_details():
        a = it.get_tensor(d['index']).ravel()
        o[d['name']] = {'shape': [int(s) for s in it.get_tensor(d['index']).shape], 'first': [round(float(v), 4) for v in a[:6]], 'sum': round(float(a.sum()), 3)}
    out[name] = {'input': [i['name'], [int(s) for s in i['shape']]], 'out': o}
print(json.dumps(out, indent=1))
