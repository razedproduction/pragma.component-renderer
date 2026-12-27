#!/usr/bin/env python3
"""Make a star catalogue for `StarCatalogue::from_bytes` from the Bright Star Catalogue.

    python tools/stars.py catalog.dat stars.bin
    python tools/stars.py --self-test

The first file is `catalog.dat` of the Bright Star Catalogue, 5th Revised Edition (Hoffleit and Warren 1991, CDS
V/50): lines of 197 characters, with columns by its ReadMe. This program loads nothing: whoever has the file
gives it. Entries without a place (14 novae and clusters) are left out. A star without a color gets that of the
Sun.

What it writes: `PRGSTAR1`, the number of stars as u32, and for each star the right ascension as u32 in parts of
2^32 of a turn, the declination as i32 in parts of 2^31 of a quarter turn, the magnitude and B-V as i16 in
thousandths; all little endian, the brightest first (DECISIONS.md #193).

Standard library only.
"""
import argparse
import pathlib
import struct
import sys

MOST = 65536
SUN = 0.65


def star(line):
    """Right ascension and declination in degrees, magnitude and B-V of a line, or None without a place."""
    # As in the ReadMe, where bytes count from 1.
    def part(first, last):
        return line[first - 1:last].strip()

    if not part(76, 77) or not part(103, 107):
        return None
    hours = int(part(76, 77)) + int(part(78, 79)) / 60 + float(part(80, 83)) / 3600
    degrees = int(part(85, 86)) + int(part(87, 88)) / 60 + int(part(89, 90)) / 3600
    if part(84, 84) == "-":
        degrees = -degrees
    color = part(110, 114)
    return hours * 15, degrees, float(part(103, 107)), float(color) if color else SUN


def convert(lines):
    stars = [star(line) for line in lines]
    stars = sorted((s for s in stars if s), key=lambda s: (s[2], s[0], s[1]))
    if not stars or len(stars) > MOST:
        raise ValueError(f"{len(stars)} stars: not from 1 to {MOST}")
    out = bytearray(b"PRGSTAR1" + struct.pack("<I", len(stars)))
    for ra, dec, magnitude, color in stars:
        turn = round(ra / 360 * 2**32) % 2**32
        up = min(round(dec / 90 * 2**31), 2**31 - 1)
        out += struct.pack("<Iihh", turn, up, round(magnitude * 1000), round(color * 1000))
    return bytes(out)


def self_test():
    """Lines made here in the columns of the ReadMe, with the published numbers of three stars."""
    def line(place, magnitude, color):
        text = [" "] * 197
        for at, part in ((76, place), (103, magnitude), (110, color)):
            text[at - 1:at - 1 + len(part)] = part
        return "".join(text)

    lines = [
        line("023149.1+891551", " 2.02", " 0.60"),
        line("064508.9-164258", "-1.46", " 0.00"),
        # A nova: no place.
        line("", "", ""),
        line("055510.3+072425", " 0.50", ""),
    ]
    made = convert(lines)
    assert made[:12] == b"PRGSTAR1" + struct.pack("<I", 3) and len(made) == 12 + 3 * 12
    found = [struct.unpack_from("<Iihh", made, 12 + 12 * i) for i in range(3)]
    right = [(101.2871, -16.7161, -1460, 0), (88.7929, 7.4069, 500, 650), (37.9546, 89.2642, 2020, 600)]
    for (turn, up, magnitude, color), (ra, dec, m, c) in zip(found, right):
        assert abs(turn / 2**32 * 360 - ra) < 1e-4 and abs(up / 2**31 * 90 - dec) < 1e-4
        assert (magnitude, color) == (m, c)
    print("stars.py: three stars converted as they should be")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("catalogue", nargs="?", type=pathlib.Path)
    parser.add_argument("out", nargs="?", type=pathlib.Path)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        return self_test()
    if not args.catalogue or not args.out:
        parser.error("needs the catalogue and where to write")
    made = convert(args.catalogue.read_text(encoding="latin-1").splitlines())
    args.out.write_bytes(made)
    print(f"{args.out}: {(len(made) - 12) // 12} stars, {len(made)} bytes")


if __name__ == "__main__":
    sys.exit(main())
