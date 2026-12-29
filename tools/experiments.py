#!/usr/bin/env python3
"""Compiles the shaders of the experiments of `frame_budget --try` (docs/speed.md).

    python tools/experiments.py [NAME...]    all without a name

`crates/pragma_renderer/examples/experiments/NAME.patch` is a change of the shaders below `crates`, applied to a
copy: the renderer's own shaders stay as they are. What comes out differently, of the variants that the measured
scenes use, is written to `experiments/NAME/` without the names in it, which only say more to a reader.

Needs `slangc` as `tools/shaders.py` does, and `patch`. Standard library only. Goes away with the experiments.
"""
import pathlib
import shutil
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
import shaders  # noqa: E402

HERE = shaders.ROOT / "crates" / "pragma_renderer" / "examples" / "experiments"
PACKAGES = ["pragma_renderer_core", "pragma_renderer_3d", "pragma_renderer_post"]
LIT = [(), ("SHADOWS",), ("SHADOWS", "SURROUNDINGS")]


def wanted(root, defs):
    if root in ("pragma::lit", "pragma::lit_maps"):
        return tuple(name for name, _ in defs) in LIT
    return root in ("pragma::ambient_occlusion", "pragma::temporal", "pragma::impostor", "pragma::impostor_depth")


def stripped(binary):
    """Without OpSource and the names, as `spirv-opt --strip-debug`."""
    words = [binary[i:i + 4] for i in range(0, len(binary), 4)]
    out, at = words[:5], 5
    while at < len(words):
        head = int.from_bytes(words[at], "little")
        count = head >> 16
        if head & 0xFFFF not in (3, 4, 5, 6, 7, 8, 317):
            out += words[at:at + count]
        at += count
    return b"".join(out)


def build(name, compiler):
    out = HERE / name
    shutil.rmtree(out, ignore_errors=True)
    with tempfile.TemporaryDirectory() as temporary:
        copy = pathlib.Path(temporary)
        for package in PACKAGES:
            place = pathlib.Path("crates") / package / "shaders"
            shutil.copytree(shaders.ROOT / place, copy / place, ignore=shutil.ignore_patterns("compiled"))
        patch = (HERE / f"{name}.patch").read_bytes().replace(b"\r\n", b"\n")
        subprocess.run(["patch", "-p1", "-s", "--no-backup-if-mismatch"], cwd=copy, input=patch, check=True)
        compiled = copy / "compiled"
        compiled.mkdir()
        found = []
        for package in PACKAGES[1:]:
            place = shaders.ROOT / "crates" / package / "shaders"
            shader = shaders.Package(place)

            def moved(path):
                return copy / path.relative_to(shaders.ROOT)

            shader.directory = moved(shader.directory)
            shader.include = [moved(path) for path in shader.include]
            shader.imports = {key: moved(path) for key, path in shader.imports.items()}
            shader.variants = [v for v in shader.variants if wanted(*v)]
            for made in shader.compile(compiler, compiled):
                file = made["file"].split("/")[1]
                binary = (compiled / file).read_bytes()
                if binary != (place / "compiled" / file).read_bytes():
                    out.mkdir(exist_ok=True)
                    (out / file).write_bytes(stripped(binary))
                    found.append(file)
    print(f"{name}: {len(found)} shaders, {sum((out / f).stat().st_size for f in found) // 1024} KiB")


def main():
    # A probe leaves code behind a `return`.
    shaders.ARGUMENTS = [a for a in shaders.ARGUMENTS if a not in ("-warnings-as-errors", "all")]
    compiler = shaders.find_compiler(None)
    for name in sys.argv[1:] or sorted(p.stem for p in HERE.glob("*.patch")):
        build(name, compiler)


if __name__ == "__main__":
    try:
        main()
    except shaders.Failure as failure:
        sys.exit(f"error: {failure}")
