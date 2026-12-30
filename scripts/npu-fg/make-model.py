"""Makes the network of the NPU's frame generation (engine/crates/hustler-pc/src/render/screen/between.rs) out of RIFE 4.25 lite.

usage: python -I make-model.py RIFEv4.25lite_1018.zip flow.onnx

The weights are hzwer's (https://github.com/hzwer/Practical-RIFE, MIT); the zip is the one its README links to. Nothing in the zip is run: the
weights are read by an unpickler that knows three names, and the network below follows its IFNet_HDv3.py. Needs nothing but Python.

Of its five blocks the first two are used, at a quarter and at half of 384x240. That is as far as the motion goes; the card draws the picture.
In: `before` and `after`, [1, 3, 240, 384], red green blue from 0 to 1. Out, in half precision: `flow` [1, 240, 384, 4], where the picture in the
middle finds its texel in `before` (x, y) and in `after` (z, w), in texels; `mask` [1, 1, 240, 384], how much of `before` (behind a sigmoid).
"""
import collections, io, math, pickle, struct, sys, zipfile

WIDTH, HEIGHT = 384, 240
FLOAT, INT64, HALF = 1, 7, 10


def weights(path):
    z = zipfile.ZipFile(io.BytesIO(zipfile.ZipFile(path).read("train_log/flownet.pkl")))
    root = next(n for n in z.namelist() if n.endswith("/data.pkl"))[: -len("data.pkl")]

    def rebuild(storage, offset, size, stride, *_):
        want, count = [], 1
        for d in reversed(size):
            want.insert(0, count)
            count *= d
        assert all(a == b or d == 1 for a, b, d in zip(stride, want, size)), "a tensor that does not lie in one piece"
        data = z.read(f"{root}data/{storage}")[4 * offset : 4 * (offset + count)]
        assert len(data) == 4 * count, "a tensor that is cut off"
        return list(size), data

    class Safe(pickle.Unpickler):
        KNOWN = {
            ("collections", "OrderedDict"): collections.OrderedDict,
            ("torch._utils", "_rebuild_tensor_v2"): rebuild,
            ("torch", "FloatStorage"): "float",
        }

        def find_class(self, module, name):
            if (module, name) not in self.KNOWN:
                raise pickle.UnpicklingError(f"refused: {module}.{name}")
            return self.KNOWN[module, name]

        def persistent_load(self, pid):
            assert pid[:2] == ("storage", "float"), pid[:2]
            return pid[2]

    return {k.removeprefix("module."): v for k, v in Safe(io.BytesIO(z.read(root + "data.pkl"))).load().items()}


# ---- As much of ONNX's protobuf as this takes ----
def varint(n):
    out = bytearray()
    while True:
        out.append(n & 127 | (128 if n > 127 else 0))
        n >>= 7
        if not n:
            return bytes(out)


def num(field, n):
    return varint(field << 3) + varint(n)


def blob(field, b):
    b = b.encode() if isinstance(b, str) else b
    return varint(field << 3 | 2) + varint(len(b)) + b


def attribute(name, v):
    if isinstance(v, float):
        return blob(1, name) + varint(2 << 3 | 5) + struct.pack("<f", v) + num(20, 1)
    if isinstance(v, int):
        return blob(1, name) + num(3, v) + num(20, 2)
    if isinstance(v, str):
        return blob(1, name) + blob(4, v) + num(20, 3)
    return blob(1, name) + b"".join(num(8, i) for i in v) + num(20, 7)


def value(name, shape, kind):
    return blob(1, name) + blob(2, blob(1, num(1, kind) + blob(2, b"".join(blob(1, num(1, d)) for d in shape))))


class Net:
    """Tensors are (name, shape)."""

    def __init__(self, weights):
        self.weights, self.nodes, self.constants, self.inputs, self.outputs, self.n = weights, [], [], [], [], 0

    def op(self, kind, xs, shape, name=None, **attributes):
        self.n += 1
        name = name or f"t{self.n}"
        node = b"".join(blob(1, x[0] if x else "") for x in xs) + blob(2, name) + blob(3, "n" + name) + blob(4, kind)
        self.nodes.append(node + b"".join(blob(5, attribute(k, v)) for k, v in attributes.items()))
        return name, list(shape)

    def constant(self, shape, data, kind=FLOAT):
        self.n += 1
        self.constants.append(b"".join(num(1, d) for d in shape) + num(2, kind) + blob(8, f"w{self.n}") + blob(9, data))
        return f"w{self.n}", list(shape)

    def floats(self, shape, *values):
        return self.constant(shape, struct.pack(f"<{len(values)}f", *values))

    def ints(self, *values):
        return self.constant([len(values)], struct.pack(f"<{len(values)}q", *values), INT64)

    def takes(self, name, shape):
        self.inputs.append(value(name, shape, FLOAT))
        return name, shape

    def gives(self, name, x):
        name, shape = self.op("Cast", [x], x[1], name, to=HALF)
        self.outputs.append(value(name, shape, HALF))

    def both(self, kind, a, b):
        a, b = (x if isinstance(x, tuple) else self.floats([1, 1, 1, 1], float(x)) for x in (a, b))
        return self.op(kind, [a, b], [max(p, q) for p, q in zip(a[1], b[1])])

    def add(self, a, b):
        return self.both("Add", a, b)

    def mul(self, a, b):
        return self.both("Mul", a, b)

    def join(self, *xs, axis=1):
        shape = list(xs[0][1])
        shape[axis] = sum(x[1][axis] for x in xs)
        return self.op("Concat", xs, shape, axis=axis)

    def part(self, x, first, end):
        return self.op("Slice", [x, self.ints(first), self.ints(end), self.ints(1)], [x[1][0], end - first, *x[1][2:]])

    def shaped(self, x, *shape):
        return self.op("Reshape", [x, self.ints(*shape)], shape)

    def sized(self, x, h, w):
        if x[1][2:] == [h, w]:
            return x
        shape = [*x[1][:2], h, w]
        return self.op("Resize", [x, None, None, self.ints(*shape)], shape, mode="linear", coordinate_transformation_mode="half_pixel")

    # ---- RIFE's ----
    def conv(self, x, key, stride=1):
        w, b = (self.constant(*self.weights[f"{key}.{part}"]) for part in ("weight", "bias"))
        n, c, height, width = x[1]
        assert w[1][1] == c and height % stride == width % stride == 0, key
        shape = [n, w[1][0], height // stride, width // stride]
        return self.op("Conv", [x, w, b], shape, kernel_shape=[3, 3], strides=[stride] * 2, pads=[1] * 4)

    def twice(self, x, key):
        w, b = (self.constant(*self.weights[f"{key}.{part}"]) for part in ("weight", "bias"))
        n, _, height, width = x[1]
        return self.op("ConvTranspose", [x, w, b], [n, w[1][1], 2 * height, 2 * width], kernel_shape=[4, 4], strides=[2, 2], pads=[1] * 4)

    def relu(self, x):
        return self.op("LeakyRelu", [x], x[1], alpha=0.2)

    def features(self, x):
        for i in range(3):
            x = self.relu(self.conv(x, f"encode.cnn{i}", 2 if i == 0 else 1))
        return self.twice(x, "encode.cnn3")

    def block(self, i, x, scale):
        """Its flow, mask and features, in full size."""
        x = self.relu(self.conv(x, f"block{i}.conv0.0.0", 2))
        x = self.relu(self.conv(x, f"block{i}.conv0.1.0", 2))
        for r in range(8):
            y = self.mul(self.conv(x, f"block{i}.convblock.{r}.conv"), self.constant(*self.weights[f"block{i}.convblock.{r}.beta"]))
            x = self.relu(self.add(y, x))
        x = self.twice(x, f"block{i}.lastconv.0")
        x = self.op("DepthToSpace", [x], [1, 13, 2 * x[1][2], 2 * x[1][3]], blocksize=2, mode="CRD")
        x = self.sized(x, HEIGHT, WIDTH)
        return self.mul(self.part(x, 0, 4), scale), self.part(x, 4, 5), self.part(x, 5, 13)

    def warped(self, a, b, flow):
        """Both, each by its half of the flow. In one GridSample: with two of them in a network the NPU's result is wrong (driver 32.0.100.5600)."""
        channels = a[1][1]
        across, down = self.floats([1, 1, 1, WIDTH], *range(WIDTH)), self.floats([1, 1, HEIGHT, 1], *range(HEIGHT))
        flow = self.shaped(flow, 2, 2, HEIGHT, WIDTH)
        x = self.add(self.mul(self.add(self.part(flow, 0, 1), across), 2 / (WIDTH - 1)), -1)
        y = self.add(self.mul(self.add(self.part(flow, 1, 2), down), 2 / (HEIGHT - 1)), -1)
        at = self.op("Transpose", [self.join(x, y)], [2, HEIGHT, WIDTH, 2], perm=[0, 2, 3, 1])
        shape = [2, channels, HEIGHT, WIDTH]
        both = self.op("GridSample", [self.join(a, b, axis=0), at], shape, mode="bilinear", padding_mode="border", align_corners=1)
        return self.shaped(both, 1, 2 * channels, HEIGHT, WIDTH)

    def rife(self):
        a, b = (self.takes(name, [1, 3, HEIGHT, WIDTH]) for name in ("before", "after"))
        fa, fb = self.features(a), self.features(b)
        middle = self.constant([1, 1, HEIGHT, WIDTH], struct.pack("<f", 0.5) * (HEIGHT * WIDTH))

        def smaller(x, scale):
            return self.sized(x, HEIGHT // scale, WIDTH // scale)

        flow, mask, more = self.block(0, smaller(self.join(a, b, fa, fb, middle), 4), 4)
        w = self.warped(self.join(a, fa), self.join(b, fb), flow)
        seen = self.join(self.part(w, 0, 3), self.part(w, 7, 10), self.part(w, 3, 7), self.part(w, 10, 14), middle, mask, more)
        change, mask, _ = self.block(1, self.join(smaller(seen, 2), self.mul(smaller(flow, 2), 1 / 2)), 2)
        flow = self.add(flow, change)
        self.gives("flow", self.op("Transpose", [flow], [1, HEIGHT, WIDTH, 4], perm=[0, 2, 3, 1]))
        self.gives("mask", mask)

    def file(self):
        graph = b"".join(blob(1, n) for n in self.nodes) + blob(2, "between") + b"".join(blob(5, c) for c in self.constants)
        graph += b"".join(blob(11, i) for i in self.inputs) + b"".join(blob(12, o) for o in self.outputs)
        return num(1, 8) + blob(7, graph) + blob(8, blob(1, "") + num(2, 17))


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    net = Net(weights(sys.argv[1]))
    net.rife()
    with open(sys.argv[2], "wb") as out:
        print(f"{sys.argv[2]}: {out.write(net.file()) / 1e6:.1f} MB")
