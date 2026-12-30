#!/usr/bin/env python3
"""Compare two directories written by the `pass_images` example, pass by pass.

usage: compare_passes.py REFERENCE NEW [--tolerance STEPS] [--allow NAME=PIXELS ...] [--markdown]

Files are raw texels named `<scene>.<width>x<height>.<format>`:

- `rgba8`, `r8`: the difference is in steps of 8 bits, per channel;
- `rgba16f`: the HDR scene color. The difference is in steps of the displayed 8-bit value
  (default exposure, clamped, sRGB-encoded), before rounding;
- `raw16f`: 16-bit floats compared by the distance of their representations (units in the last
  place).

A scene passes when no channel differs by more than the tolerance (1 step by default). `--allow`
accepts a number of pixels above it in one scene, for a difference that is explained in the
roadmap. `picks.txt` must be equal. Standard library only.
"""

import argparse
import math
import pathlib
import struct
import sys

# The default exposure of a camera: EV100 15.
EXPOSURE = 1.0 / (1.2 * 2.0**15)


def display(value):
    """A scene value as a displayed 8-bit sRGB value, not rounded."""
    if math.isnan(value):
        return math.nan
    value = min(max(value * EXPOSURE, 0.0), 1.0)
    value = value * 12.92 if value <= 0.0031308 else 1.055 * value ** (1 / 2.4) - 0.055
    return value * 255.0


def ordered(bits):
    """A half's bits as an integer whose order is the order of the values."""
    return -(bits & 0x7FFF) if bits & 0x8000 else bits


def distances(kind, a, b):
    """The largest channel difference of every texel that differs, with its index."""
    code = {"rgba8": "I", "r8": "B", "rgba16f": "Q", "raw16f": "Q"}[kind]
    left, right = memoryview(a).cast(code), memoryview(b).cast(code)
    size = left.itemsize
    for i, (x, y) in enumerate(zip(left, right)):
        if x == y:
            continue
        ta, tb = a[i * size : (i + 1) * size], b[i * size : (i + 1) * size]
        if kind in ("rgba8", "r8"):
            yield i, max(abs(p - q) for p, q in zip(ta, tb))
        elif kind == "raw16f":
            pairs = zip(struct.unpack("<4H", ta), struct.unpack("<4H", tb))
            yield i, max(abs(ordered(p) - ordered(q)) for p, q in pairs)
        else:
            pairs = zip(struct.unpack("<4e", ta)[:3], struct.unpack("<4e", tb)[:3])
            steps = [abs(display(p) - display(q)) for p, q in pairs]
            yield i, math.inf if any(map(math.isnan, steps)) else max(steps)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("reference", type=pathlib.Path)
    parser.add_argument("new", type=pathlib.Path)
    parser.add_argument("--tolerance", type=float, default=1.0)
    parser.add_argument("--allow", action="append", default=[], metavar="NAME=PIXELS")
    parser.add_argument("--without", action="append", default=[], metavar="NAME",
                        help="a scene that only the reference has, as its limits are too small in the other")
    parser.add_argument("--markdown", action="store_true")
    options = parser.parse_args()
    allowed = dict(entry.split("=") for entry in options.allow)
    names = lambda d: {p.name for p in d.iterdir() if p.is_file()}
    reference, new = names(options.reference), names(options.new)
    without = {name for name in reference - new if name.split(".")[0] in options.without}
    reference -= without
    failures = [f"only in one directory: {name}" for name in sorted(reference ^ new)]
    if len(without) < len(set(options.without)):
        failures.append("a scene of --without is there, or in neither directory")
    if not reference & new:
        sys.exit("nothing to compare")
    if options.markdown:
        print("| Pass | Texels | Differ | Above tolerance | Largest |\n|---|---:|---:|---:|---:|")
    for name in sorted(reference & new):
        a, b = (options.reference / name).read_bytes(), (options.new / name).read_bytes()
        if name.endswith("picks.txt"):
            print(f"{name}: {'equal' if a == b else 'DIFFERENT'}", file=sys.stderr)
            if a != b:
                failures.append("pick answers differ")
            continue
        scene, extent, kind = name.rsplit(".", 2)
        width, height = map(int, extent.split("x"))
        if len(a) != len(b):
            failures.append(f"{name}: sizes differ")
            continue
        differing = list(distances(kind, a, b)) if a != b else []
        above = [(i, d) for i, d in differing if d > options.tolerance]
        largest = max((d for _, d in differing), default=0)
        label = f"{scene} ({kind})"
        if options.markdown:
            print(f"| {label} | {width * height} | {len(differing)} | {len(above)} | {largest:.3g} |")
        else:
            where = "".join(f" ({i % width},{i // width})" for i, _ in above[:6])
            print(f"{label:34} {len(differing):7} differ, {len(above):5} above, largest {largest:.3g}{where}")
        if len(above) > int(allowed.get(scene, 0)):
            failures.append(f"{label}: {len(above)} texels above {options.tolerance:g}, largest {largest:.3g}")
    for failure in failures:
        print(f"FAIL {failure}", file=sys.stderr)
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
