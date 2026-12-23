"""Check the known views_pick scene without requiring a byte-identical GPU golden."""

from collections import Counter
import math
from pathlib import Path
import struct
import sys


def colors(folder, mode):
    path, = folder.glob(f"{mode}-*.rgba16f")
    width, height = map(int, path.stem.split("-")[1].split("x"))
    pixels = Counter(struct.iter_unpack("<eeee", path.read_bytes()))
    if pixels.total() != width * height or not all(
        math.isfinite(c) for pixel in pixels for c in pixel
    ):
        raise ValueError(f"{path}: invalid extent or nonfinite channel")
    print(path.name, pixels.most_common(3))
    return pixels


def check(folder):
    normals = colors(folder, "Normals")
    # The ground normal +Y maps to (0.5, 1, 0.5) before exposure compensation.
    if sum(n for (r, g, b, _), n in normals.items()
           if g > 0 and math.isclose(2*r, g, rel_tol=0.01)
           and math.isclose(2*b, g, rel_tol=0.01)) < normals.total() // 5:
        raise ValueError("missing upward ground normals")

    overdraw = colors(folder, "Overdraw")
    levels = Counter()
    for (r, g, b, _), n in overdraw.items():
        if r == g == b and r > 0:
            levels[r] += n
    single = levels.most_common(1)[0][0]
    if sum(n for level, n in levels.items()
           if math.isclose(level, single*2, rel_tol=0.01)) < overdraw.total() // 100:
        raise ValueError("missing double coverage")

    wire = colors(folder, "Wireframe")
    # The ground crosses the near plane. A solid fill here catches incorrect interpolation.
    black = sum(n for (r, g, b, _), n in wire.items() if r == g == b == 0)
    white = sum(n for (r, g, b, _), n in wire.items() if r == g == b and r > single*7)
    if black < wire.total() // 3 or white < wire.total() // 1000:
        raise ValueError("expected sparse bright edges and dark interiors")


if __name__ == "__main__":
    check(Path(sys.argv[1]))
