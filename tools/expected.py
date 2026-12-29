#!/usr/bin/env python3
"""Compare what the examples drew on lavapipe with the expected results in `tests/expected`.

    python tools/expected.py passes target/passes/native
    python tools/expected.py ui_path target/ui_path/lavapipe/shots target/validation/ui_path.log
    python tools/expected.py views_pick target/views_pick/lavapipe/shots target/validation/views_pick.log

The first argument names the set, then come a directory of pictures (`*.rgba8` of `pass_images`, `*.png`
of the other examples) and the log of the program. `<set>.blocks` holds the mean of every 8 by 8 texels
of every picture, for red, green and blue, and `<set>.frames` the `frame` lines of the log up to the
hashes: passes, draws and pick answers.

They are the results of the last run in which native Vulkan and wgpu drew the same bytes
(DECISIONS.md #108). Two versions of Mesa differ in single texels, by up to 12 steps of 255 in the
passes and 57 at the horizon of the grid; that moves the mean of a block by at most 1 and 3. So a mean may
be off by 1 in `passes` and by 4 in the others; also by 4 in the impostors of `passes`, whose edges are where filtered
textures reach a half, so that some 70 pixels of half a million are on the other side of it. And by 4 in the shadows
of 2D lamps (`lit_2d_*_shadows`): a ray that just touches a corner is stopped by one version and not by the other,
which is one pixel of the mask, four of the picture. `ui_path.sse41` is `ui_path` as lavapipe draws it without
AVX, as on Windows in CI: where the UI is stretched by 1.25, texels end in the middle of pixels, and the
rounding goes the other way. Its lines are those of `ui_path`. Lines and the `*picks.txt` have to be equal. `--bless` writes the files instead; say in the commit why the picture is another one.

Standard library only.
"""
import argparse
import hashlib
import json
import lzma
import pathlib
import struct
import sys
import zlib

EXPECTED = pathlib.Path(__file__).resolve().parent.parent / "tests" / "expected"
BLOCK = 8
TOLERANCES = {"passes": 1}


def read_png(path):
    """Width, height, bytes of a texel and texels of a PNG as the examples write it: 8 bits, no filter."""
    data = path.read_bytes()
    at, packed = 8, b""
    while at < len(data):
        size, kind = struct.unpack_from(">I4s", data, at)
        body = data[at + 8 : at + 8 + size]
        if kind == b"IHDR":
            width, height, depth, color, *_ = struct.unpack(">IIBBBBB", body)
        elif kind == b"IDAT":
            packed += body
        at += 12 + size
    channels = {2: 3, 6: 4}.get(color)
    if depth != 8 or channels is None:
        sys.exit(f"{path}: not RGB or RGBA with 8 bits")
    rows, line = zlib.decompress(packed), width * channels + 1
    if any(rows[::line]):
        sys.exit(f"{path}: has a filter")
    texels = b"".join(rows[y * line + 1 : (y + 1) * line] for y in range(height))
    return width, height, channels, texels


def read(path):
    if path.suffix == ".png":
        return read_png(path)
    width, height = map(int, path.name.rsplit(".", 2)[1].split("x"))
    return width, height, 4, path.read_bytes()


def blocks(width, height, channels, texels):
    """The mean of every block, row by row, three channels each."""
    if len(texels) != width * height * channels:
        sys.exit("a picture has another size than its name says")
    line, step = width * channels, BLOCK * channels
    means = bytearray()
    for top in range(0, height, BLOCK):
        rows = [texels[y * line : (y + 1) * line] for y in range(top, min(top + BLOCK, height))]
        for left in range(0, line, step):
            count = len(rows) * (min(step, line - left) // channels)
            for c in range(3):
                total = sum(sum(row[left + c : left + step : channels]) for row in rows)
                means.append((total + count // 2) // count)
    return bytes(means)


def frames(log):
    """The `frame` lines without their hashes, which hold for one version of the driver or the data."""
    lines = log.read_text(encoding="utf-8").splitlines()
    return [line.split(", capture ")[0] for line in lines if line.startswith("frame ")]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("set")
    parser.add_argument("pictures", type=pathlib.Path)
    parser.add_argument("log", type=pathlib.Path, nargs="?")
    parser.add_argument("--bless", action="store_true", help="write the expected files")
    options = parser.parse_args()
    files = sorted(p for p in options.pictures.iterdir() if p.suffix in (".rgba8", ".png"))
    found = {}
    for path in files:
        width, height, channels, texels = read(path)
        found[path.name] = ((width, height), blocks(width, height, channels, texels))
    # Those of the 3D scenes, and of the scenes with sprites.
    picks = b"".join(p.read_bytes() for p in sorted(options.pictures.glob("*picks.txt")))
    digest = hashlib.sha256(picks).hexdigest() if picks else None
    lines = frames(options.log) if options.log else None
    if not found or lines == []:
        sys.exit("expected: no pictures, or no `frame` lines")
    pictures_file = EXPECTED / f"{options.set}.blocks"
    frames_file = EXPECTED / f"{options.set.split('.')[0]}.frames"
    if options.bless:
        EXPECTED.mkdir(parents=True, exist_ok=True)
        head = {"picks": digest, "pictures": [[name, *size] for name, (size, _) in found.items()]}
        body = json.dumps(head).encode() + b"\n" + b"".join(means for _, means in found.values())
        pictures_file.write_bytes(lzma.compress(body, preset=9))
        if lines:
            frames_file.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
        print(f"expected: wrote {len(found)} pictures of {options.set}")
        return
    head, body = lzma.decompress(pictures_file.read_bytes()).split(b"\n", 1)
    head = json.loads(head)
    tolerance = TOLERANCES.get(options.set, 4)
    failures, largest, at = [], 0, 0
    names = {name for name, *_ in head["pictures"]}
    failures += [f"{name}: not expected, or not drawn" for name in sorted(names ^ found.keys())]
    for name, width, height in head["pictures"]:
        across, down = -(-width // BLOCK), -(-height // BLOCK)
        want = body[at : at + across * down * 3]
        at += len(want)
        if name not in found:
            continue
        size, means = found[name]
        if size != (width, height):
            failures.append(f"{name}: {size[0]}x{size[1]}, expected {width}x{height}")
            continue
        steps = [abs(a - b) for a, b in zip(want, means)]
        largest = max(largest, *steps)
        edges = name.startswith("impostors") or (name.startswith("lit_2d_") and "_shadows." in name)
        allowed = max(tolerance, 4 if edges else 0)
        above = [i // 3 for i, step in enumerate(steps) if step > allowed]
        if above:
            x, y = above[0] % across * BLOCK, above[0] // across * BLOCK
            failures.append(f"{name}: {len(set(above))} blocks differ by up to {max(steps)}, the first at ({x}, {y})")
    if digest != head["picks"]:
        failures.append("the answers of picks differ")
    if lines is not None:
        want = frames_file.read_text(encoding="utf-8").splitlines()
        if len(want) != len(lines):
            failures.append(f"{len(lines)} frames, expected {len(want)}")
        other = [(a, b) for a, b in zip(want, lines) if a != b]
        if other:
            failures.append(f"{len(other)} frames differ, first expected\n  {other[0][0]}\nfound\n  {other[0][1]}")
    print(f"expected: {len(found)} pictures of {options.set}, the means differ by at most {largest}")
    for failure in failures:
        print(f"FAIL {failure}", file=sys.stderr)
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
