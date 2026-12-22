# Four networks of the student's shape with random weights, for the speed test:
# one tile in, a map of peaks and their width and height out, one cell every
# 4 px. Each as float, as int8 the way ONNX Runtime likes it (QDQ) and as int8
# the way RTen does (ConvInteger).
import os, sys
import numpy as np, onnx, torch
from onnxruntime.quantization import CalibrationDataReader, QuantFormat, QuantType, quantize_dynamic, quantize_static
from torch import nn
from torch.nn import functional as F

torch.manual_seed(20261222)


def conv(i, o, k=3, s=1, g=1):
    return nn.Sequential(nn.Conv2d(i, o, k, s, k // 2, groups=g, bias=False), nn.BatchNorm2d(o), nn.ReLU())


def sep(i, o, s=1):
    return nn.Sequential(conv(i, i, 3, s, i), conv(i, o, 1))


class Student(nn.Module):
    """`c`: channels at strides 2, 4, 8, 16 and 32. `n`: blocks at 4 to 32."""

    def __init__(self, c, n, neck):
        super().__init__()
        self.stem = conv(3, c[0], 3, 2)
        self.down = nn.ModuleList(nn.Sequential(sep(c[k], c[k + 1], 2), *(sep(c[k + 1], c[k + 1]) for _ in range(n[k] - 1))) for k in range(4))
        self.side = nn.ModuleList(conv(w, neck, 1) for w in c[1:])
        self.join = nn.ModuleList(sep(neck, neck) for _ in range(3))
        self.heat, self.size = (nn.Sequential(conv(neck, neck, 3, 1, neck), nn.Conv2d(neck, o, 1)) for o in (1, 2))

    def forward(self, x):
        x = self.stem(x)
        f = []
        for d in self.down:
            x = d(x)
            f.append(x)
        x = self.side[3](f[3])
        for k in (2, 1, 0):
            x = self.join[k](F.interpolate(x, scale_factor=2.0, mode="nearest") + self.side[k](f[k]))
        return torch.sigmoid(self.heat(x)), F.relu(self.size(x))


NETS = {
    "a": ((8, 16, 32, 64, 96), (1, 2, 2, 2), 24),
    "b": ((12, 24, 48, 96, 184), (2, 2, 3, 2), 32),
    "c": ((16, 32, 64, 128, 192), (2, 3, 4, 2), 40),
    "d": ((16, 32, 72, 144, 232), (2, 3, 5, 3), 48),
}


class Tiles(CalibrationDataReader):
    def __init__(self):
        r = np.random.default_rng(1)
        self.t = iter([{"tile": r.random((1, 3, 256, 256), np.float32)} for _ in range(4)])

    def get_next(self):
        return next(self.t, None)


def macs(net):
    total, hooks = 0, []
    def count(m, i, o):
        nonlocal total
        total += m.weight.numel() * o.shape[2] * o.shape[3]
    for m in net.modules():
        if isinstance(m, nn.Conv2d):
            hooks.append(m.register_forward_hook(count))
    net(torch.zeros(1, 3, 256, 256))
    for h in hooks:
        h.remove()
    return total


out = sys.argv[1]
os.makedirs(out, exist_ok=True)
for name, spec in NETS.items():
    net = Student(*spec).eval()
    n = sum(p.numel() for m in net.modules() if isinstance(m, nn.Conv2d) for p in m.parameters())
    f = f"{out}/{name}-float.onnx"
    torch.onnx.export(net, torch.zeros(1, 3, 256, 256), f, input_names=["tile"], output_names=["heat", "size"], opset_version=17, dynamo=False)
    quantize_static(f, f"{out}/{name}-qdq.onnx", Tiles(), quant_format=QuantFormat.QDQ, per_channel=True, activation_type=QuantType.QUInt8, weight_type=QuantType.QInt8)
    quantize_dynamic(f, f"{out}/{name}-int.onnx", weight_type=QuantType.QInt8, op_types_to_quantize=["Conv"])
    print(f"{name}: {n} parameters, {macs(net) / 1e6:.1f} million multiplications a tile")
