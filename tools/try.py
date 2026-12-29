#!/usr/bin/env python3
"""Measures the experiments of `frame_budget --try` in one go (docs/speed.md).

    python tools/try.py [--scenes relief,court] [--times 1] [--adapter gtx] [NAME...]    all without a name
    python tools/try.py ao_math -- --size 1280x720 --quality high    with other options of `frame_budget`

Builds `frame_budget`, then runs each scene as it is, once with each experiment, and as it is again: how far the
two are apart says what a difference is worth. Prints one table for each scene, in ms of the median, and how much
the last picture differs. With `--times 3` the median of three runs of each. Goes away with the experiments.
Standard library only.
"""
import argparse
import pathlib
import re
import statistics
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
HERE = ROOT / "crates" / "pragma_renderer" / "examples" / "experiments"
OPTIONS = ("--size 1920x1080 --quality high --shadows all --around sky --develop exposure,bloom,local "
           "--passes").split()
NO_SHADERS = ["probe_shadow_copies", "probe_shadow_draws", "shadow_copy", "shadow_touched", "shadow_copy,shadow_touched",
              "cascade_one", "cascade_shift", "cascade_one,cascade_shift"]
LINE = re.compile(r"^\S+ +(\S.*?) +median +([0-9.]+) ms +p95 +([0-9.]+) ms")


def program():
    build = "cargo build --release --locked -p pragma_renderer --all-features --example frame_budget"
    subprocess.run(build.split(), cwd=ROOT, check=True)
    import os
    target = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    return target / "release" / "examples" / ("frame_budget" + (".exe" if os.name == "nt" else ""))


def run(exe, scene, name, options, times):
    """The medians by what was measured, and the picture."""
    found, picture = {}, b""
    for _ in range(times):
        with tempfile.TemporaryDirectory() as out:
            command = [str(exe), "--scene", scene, "--out", out, *options] + (["--try", name] if name else [])
            done = subprocess.run(command, cwd=ROOT, capture_output=True, text=True, encoding="utf-8")
            if done.returncode:
                print(f"{scene} {name}: failed\n{done.stderr[-2000:]}", file=sys.stderr)
                return None
            for line in done.stdout.splitlines():
                if match := LINE.match(line):
                    # Passes of some frames only say of how many.
                    key = re.sub(r" \(.*\)$", "", match[1])
                    found.setdefault(key, []).append(float(match[2]))
                    if "3d shadow" in key or key in ("GPU passes", "frame to frame"):
                        found.setdefault(key + " p95", []).append(float(match[3]))
            for file in pathlib.Path(out).glob("*.rgba8"):
                picture = file.read_bytes()
    return {key: statistics.median(times) for key, times in found.items()}, picture


def apart(a, b):
    if len(a) != len(b):
        return "another size"
    steps = [abs(x - y) for x, y in zip(a, b) if x != y]
    return f"{len(steps)} bytes, most {max(steps)}" if steps else "same"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("names", nargs="*")
    parser.add_argument("--scenes", default="relief,court")
    parser.add_argument("--times", type=int, default=1)
    parser.add_argument("--adapter")
    mine, options = sys.argv[1:], []
    if "--" in mine:
        at = mine.index("--")
        mine, options = mine[:at], [*mine[at + 1:], "--passes"]
    args = parser.parse_args(mine)
    options = options or OPTIONS
    if args.adapter:
        options = [*options, "--adapter", args.adapter]
    names = args.names or [p.stem for p in sorted(HERE.glob("*.patch"))] + NO_SHADERS
    exe = program()
    for scene in args.scenes.split(","):
        first = run(exe, scene, None, options, args.times)
        if not first:
            return 1
        base, picture = first
        print(f"\n{scene}: " + ", ".join(f"{key} {ms:.2f}" for key, ms in base.items()), flush=True)
        for name in [*names, None]:
            result = run(exe, scene, name, options, args.times)
            if not result:
                continue
            now, seen = result
            changes = {key: now.get(key, 0.0) - base.get(key, 0.0) for key in {**base, **now}}
            total = changes.pop("GPU passes", 0.0)
            passes = ", ".join(f"{key} {ms:+.2f}" for key, ms in changes.items() if abs(ms) >= 0.1)
            print(f"{scene} {name or '(as it is, again)':24} {total:+7.2f} | {apart(picture, seen):28} | {passes}",
                  flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
