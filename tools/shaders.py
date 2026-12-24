#!/usr/bin/env python3
"""Compiles the Slang shaders of the renderer and of extensions to SPIR-V (docs/shaders.md).

    python tools/shaders.py fetch             download the pinned slangc into target/slang
    python tools/shaders.py build [DIR...]    compile, write SPIR-V, manifest and package.rs
    python tools/shaders.py check [DIR...]    compile again and compare with the committed files
    python tools/shaders.py verify [DIR...]   compare hashes only: needs no compiler

DIR is a directory with a `shaders.toml`; without one, every such directory of this repository.
`slangc` is --slangc, else $PRAGMA_SLANGC, else target/slang (see `fetch`). Its version must be
the pinned one, so that everybody gets the same bytes.

A package's modules are the `.slang` files below DIR: `game/water.slang` is `game::water`, imported
with `import game.water;`. A file with a `[shader("...")]` attribute, or one that includes a file
listed under `includes`, is a root and is compiled with all its entry points to
`compiled/game.water.spv`. `shaders.toml`:

    # Crates to import modules from: their `shaders` directories, found through cargo.
    crates = ["pragma_renderer_core"]
    # Files that roots take in with `#include`: with entry points, but no roots themselves.
    includes = ["game::entries"]
    # More variants of a root, each a fixed set of definitions (booleans and integers).
    [[variant]]
    root = "game::water"
    defs = { SAMPLES = 4 }

Standard library only.
"""
import argparse
import concurrent.futures
import hashlib
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import urllib.request
import zipfile

VERSION = "2026.24.2"
ARCHIVES = {
    "linux": ("tar.gz", "3f44ec49175057f46ec4391d632c0ee32088e44c84b621694f744684cf39bafc"),
    "windows": ("zip", "fb138ece3d9d67ecd34006a19cd08e60e089e3bbe2fab6949f6ae7f09bada757"),
}
# As `ARGUMENTS` in crates/pragma_renderer_core/src/slangc.rs.
ARGUMENTS = [
    "-target", "spirv", "-profile", "spirv_1_5", "-fvk-use-entrypoint-name",
    "-warnings-as-errors", "all",
]
TIMEOUT = 60
WINDOWS = sys.platform == "win32"
ROOT = pathlib.Path(__file__).resolve().parent.parent
SDK = ROOT / "target" / "slang"
IDENTIFIER = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
ENTRY = re.compile(r'^\s*\[shader\("(\w+)"\)\]', re.MULTILINE)
INCLUDE = re.compile(r'^\s*#include\s+"([^"]+)\.slang"', re.MULTILINE)


class Failure(Exception):
    """A message for the user."""


def fetch():
    platform = "windows" if WINDOWS else "linux"
    suffix, digest = ARCHIVES[platform]
    SDK.mkdir(parents=True, exist_ok=True)
    archive = SDK / f"slang-{VERSION}.{suffix}"
    if not archive.exists() or hashlib.sha256(archive.read_bytes()).hexdigest() != digest:
        url = (
            f"https://github.com/shader-slang/slang/releases/download/v{VERSION}/"
            f"slang-{VERSION}-{platform}-x86_64.{suffix}"
        )
        print(f"download {url}")
        urllib.request.urlretrieve(url, archive)
    if hashlib.sha256(archive.read_bytes()).hexdigest() != digest:
        archive.unlink()
        raise Failure("the Slang archive does not have the pinned SHA-256")
    if WINDOWS:
        with zipfile.ZipFile(archive) as package:
            package.extractall(SDK)
    else:
        with tarfile.open(archive) as package:
            package.extractall(SDK, filter="data")
    print(find_compiler(None))


def find_compiler(option):
    path = option or os.environ.get("PRAGMA_SLANGC")
    if not path:
        path = SDK / "bin" / ("slangc.exe" if WINDOWS else "slangc")
    path = pathlib.Path(path).resolve()
    try:
        run = subprocess.run([path, "-v"], capture_output=True, text=True, timeout=TIMEOUT)
    except (FileNotFoundError, PermissionError):
        raise Failure(f"no Slang compiler at {path}: run `python tools/shaders.py fetch`, or give "
                      "--slangc or PRAGMA_SLANGC") from None
    found = (run.stdout + run.stderr).strip()
    if found != VERSION:
        raise Failure(f"{path} is version {found!r}, not {VERSION}")
    return path


def fnv(text):
    """64-bit FNV-1a, as `source_hash` in shader.rs."""
    value = 0xCBF29CE484222325
    for byte in text:
        value = ((value ^ byte) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return value


def read(path):
    """A source file's bytes with LF, whatever the checkout did."""
    return path.read_bytes().replace(b"\r\n", b"\n")


def modules_of(directory):
    """Module name -> file."""
    modules = {}
    for path in sorted(directory.rglob("*.slang")):
        parts = path.relative_to(directory).with_suffix("").parts
        if not all(IDENTIFIER.fullmatch(part) for part in parts):
            raise Failure(f"{path}: every part of a module's path must be an identifier")
        modules["::".join(parts)] = path
    return modules


def dependency_directories(directory, crates):
    if not crates:
        return []
    run = subprocess.run(
        ["cargo", "metadata", "--format-version", "1"],
        cwd=directory, capture_output=True, text=True,
    )
    if run.returncode != 0:
        raise Failure(f"{directory}: cargo metadata failed:\n{run.stderr}")
    packages = {p["name"]: p["manifest_path"] for p in json.loads(run.stdout)["packages"]}
    found = []
    for name in crates:
        if name not in packages:
            raise Failure(f"{directory}: no dependency `{name}` to import shaders from")
        shaders = pathlib.Path(packages[name]).parent / "shaders"
        if not shaders.is_dir():
            raise Failure(f"{directory}: `{name}` has no shaders")
        found.append(shaders)
    return found


class Package:
    def __init__(self, directory):
        self.directory = pathlib.Path(directory).resolve()
        config_path = self.directory / "shaders.toml"
        if not config_path.is_file():
            raise Failure(f"{self.directory} has no shaders.toml")
        config = tomllib.loads(config_path.read_text(encoding="utf-8"))
        unknown = set(config) - {"crates", "includes", "variant"}
        if unknown:
            raise Failure(f"{config_path}: unknown keys {sorted(unknown)}")
        self.modules = modules_of(self.directory)
        self.imports = dict(self.modules)
        self.include = [self.directory]
        includes = config.get("includes", [])
        entries = set(includes)
        for shaders in dependency_directories(self.directory, config.get("crates", [])):
            self.include.append(shaders)
            entries.update(tomllib.loads(
                (shaders / "shaders.toml").read_text(encoding="utf-8")).get("includes", []))
            for name, path in modules_of(shaders).items():
                if name in self.imports:
                    raise Failure(f"{self.directory}: `{name}` is in two packages")
                self.imports[name] = path
        if missing := set(includes) - set(self.modules):
            raise Failure(f"{config_path}: no such files to include: {sorted(missing)}")

        def is_root(path):
            text = read(path).decode("utf-8")
            taken = {name.replace("/", "::") for name in INCLUDE.findall(text)}
            return bool(ENTRY.search(text)) or not taken.isdisjoint(entries)

        self.roots = [
            name for name, path in self.modules.items() if name not in includes and is_root(path)
        ]
        # A root that is only listed with definitions still gets its plain variant.
        self.variants = [(root, ()) for root in self.roots]
        for variant in config.get("variant", []):
            root, defs = variant.get("root"), variant.get("defs", {})
            if set(variant) - {"root", "defs"} or root not in self.roots or not defs:
                raise Failure(f"{config_path}: a variant needs an existing root and defs: {variant}")
            for name, value in defs.items():
                if not IDENTIFIER.fullmatch(name) or not isinstance(value, int):
                    raise Failure(f"{config_path}: `{name}` must be a boolean or an integer")
            key = (root, tuple(sorted(defs.items())))
            if key in self.variants:
                raise Failure(f"{config_path}: {root} {defs} is listed twice")
            self.variants.append(key)

    def compile(self, compiler, out):
        """Compiles every variant into `out`; returns their manifest entries."""
        workers = min(8, os.cpu_count() or 1)
        with concurrent.futures.ThreadPoolExecutor(workers) as pool:
            return list(pool.map(lambda v: self.compile_one(compiler, out, *v), self.variants))

    def compile_one(self, compiler, out, root, defs):
        name = root.replace("::", ".")
        for key, value in defs:
            name += f"-{key}_{int(value)}".replace("_-", "_m")
        spirv, deps = out / f"{name}.spv", out / f"{name}.d"
        command = [compiler, "/".join(root.split("::")) + ".slang"]
        for directory in self.include:
            command += ["-I", directory]
        command += [f"-D{key}={int(value)}" for key, value in defs]
        command += [*ARGUMENTS, "-o", spirv, "-depfile", deps]
        run = subprocess.run(
            command, cwd=self.directory, capture_output=True, text=True, timeout=TIMEOUT
        )
        if run.returncode != 0 or not spirv.is_file():
            raise Failure(f"{root}: slangc failed\n{run.stdout}{run.stderr}")
        text = deps.read_text(encoding="utf-8")
        deps.unlink()
        used = sorted(n for n, path in self.imports.items() if in_depfile(path, text))
        if root not in used:
            raise Failure(f"{root}: cannot read slangc's dependencies: {text}")
        binary = spirv.read_bytes()
        if DRAW_PARAMETERS in capabilities(binary):
            raise Failure(f"{root}: use SV_VulkanVertexID and SV_VulkanInstanceID instead of "
                          "SV_VertexID and SV_InstanceID, which need an optional device feature")
        return {
            "root": root,
            "defs": {key: value for key, value in defs},
            "modules": used,
            "entry_points": entry_points(binary),
            "file": f"compiled/{spirv.name}",
            "sha256": hashlib.sha256(binary).hexdigest(),
        }

    def describe(self, variants):
        """The manifest and package.rs for `variants`."""
        used = sorted({name for v in variants for name in v["modules"]} | set(self.modules))
        manifest = {
            "compiler": {"name": "slangc", "version": VERSION},
            "arguments": ARGUMENTS,
            # Sources with LF line ends; those of other crates have no path.
            "modules": [
                {
                    "name": name,
                    **({"path": self.modules[name].relative_to(self.directory).as_posix()}
                       if name in self.modules else {}),
                    "sha256": hashlib.sha256(read(self.imports[name])).hexdigest(),
                }
                for name in used
            ],
            "variants": variants,
        }
        lines = [
            "// @generated by tools/shaders.py from the Slang sources. Do not edit.",
            "ShaderPackage::new(",
            "    &[",
        ]
        for name, path in self.modules.items():
            relative = path.relative_to(self.directory).as_posix()
            lines.append(f'        ("{name}", include_str!("{relative}")),')
        lines += ["    ],", "    &["]
        for v in variants:
            defs = ", ".join(
                f'("{k}", ShaderPackage::{"flag" if isinstance(x, bool) else "int"}'
                f'({str(x).lower()}))'
                for k, x in v["defs"].items()
            )
            lines += [
                "        ShaderPackage::variant(",
                f'            "{v["root"]}",',
                f"            &[{defs}],",
                "            &[",
            ]
            for name in v["modules"]:
                digits = f"{fnv(read(self.imports[name])):016x}"
                grouped = "_".join(digits[i:i + 4] for i in range(0, 16, 4))
                lines.append(f'                ("{name}", 0x{grouped}),')
            lines += [
                "            ],",
                f'            include_bytes!("{v["file"]}"),',
                "        ),",
            ]
        lines += ["    ],", ")", ""]
        return json.dumps(manifest, indent=2) + "\n", "\n".join(lines)

    def build(self, compiler):
        out = self.directory / "compiled"
        with tempfile.TemporaryDirectory() as temporary:
            temporary = pathlib.Path(temporary)
            variants = self.compile(compiler, temporary)
            manifest, package = self.describe(variants)
            # Everything compiled: replace the outputs, and drop those of removed roots.
            out.mkdir(exist_ok=True)
            for old in out.glob("*.spv"):
                old.unlink()
            for new in temporary.glob("*.spv"):
                shutil.copyfile(new, out / new.name)
        (self.directory / "manifest.json").write_text(manifest, encoding="utf-8", newline="\n")
        (self.directory / "package.rs").write_text(package, encoding="utf-8", newline="\n")
        print(f"{self.name()}: {len(variants)} modules compiled")

    def name(self):
        try:
            return self.directory.relative_to(ROOT).as_posix()
        except ValueError:
            return str(self.directory)

    def committed(self):
        try:
            return json.loads((self.directory / "manifest.json").read_text(encoding="utf-8"))
        except (OSError, ValueError) as error:
            raise Failure(f"{self.name()}: no manifest: {error}") from None

    def verify(self):
        """Whether the committed files belong together, without the compiler."""
        manifest = self.committed()
        try:
            variants = manifest["variants"]
            keys = [(v["root"], tuple(sorted(v["defs"].items()))) for v in variants]
            binaries = {v["file"]: v["sha256"] for v in variants}
            expected = self.describe(variants)
        except (KeyError, TypeError) as error:
            raise Failure(f"{self.name()}: invalid manifest or unknown module: {error}") from None
        if keys != self.variants:
            raise Failure(f"{self.name()}: the manifest lists other roots or variants")
        for file, name in zip(expected, ("manifest.json", "package.rs")):
            if read(self.directory / name).decode("utf-8") != file:
                raise Failure(f"{self.name()}: {name} does not match the sources")
        present = {f"compiled/{p.name}" for p in (self.directory / "compiled").glob("*")}
        if present != set(binaries):
            raise Failure(f"{self.name()}: other files in compiled/: "
                          f"{sorted(present ^ set(binaries))}")
        for file, digest in binaries.items():
            if hashlib.sha256((self.directory / file).read_bytes()).hexdigest() != digest:
                raise Failure(f"{self.name()}: {file} is not the one in the manifest")
        print(f"{self.name()}: {len(variants)} modules match the manifest")

    def check(self, compiler, validator):
        self.verify()
        with tempfile.TemporaryDirectory() as temporary:
            temporary = pathlib.Path(temporary)
            if self.compile(compiler, temporary) != self.committed()["variants"]:
                raise Failure(f"{self.name()}: slangc gives other SPIR-V than the committed one")
        if validator:
            for path in sorted((self.directory / "compiled").glob("*.spv")):
                subprocess.run([validator, "--target-env", "vulkan1.2", path], check=True)
        print(f"{self.name()}: compiled again to the same bytes"
              + ("; spirv-val accepts them" if validator else ""))


def in_depfile(path, text):
    """Whether a Makefile dependency list names `path`."""
    text = text.replace("\\:", ":").replace("\\\\", "\\").replace("\\ ", " ").replace("\\", "/")
    return re.search(re.escape(path.as_posix()) + r"(\s|$)", text) is not None


STAGES = {0: "vertex", 4: "fragment", 5: "compute"}


# The SPIR-V capability for gl_BaseVertex and gl_BaseInstance.
DRAW_PARAMETERS = 4427


def instructions(binary, opcode):
    """The operands, as bytes, of every instruction `opcode`."""
    words = [int.from_bytes(binary[i:i + 4], "little") for i in range(0, len(binary), 4)]
    at = 5
    while at < len(words):
        count = max(words[at] >> 16, 1)
        if words[at] & 0xFFFF == opcode:
            yield binary[(at + 1) * 4:(at + count) * 4]
        at += count


def capabilities(binary):
    return {int.from_bytes(operands[:4], "little") for operands in instructions(binary, 17)}


def entry_points(binary):
    """`stage name` of each OpEntryPoint."""
    found = []
    for operands in instructions(binary, 15):
        stage = int.from_bytes(operands[:4], "little")
        name = operands[8:].split(b"\0", 1)[0].decode("utf-8")
        found.append(f"{STAGES.get(stage, stage)} {name}")
    return found


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("command", choices=["fetch", "build", "check", "verify"])
    parser.add_argument("directories", nargs="*", type=pathlib.Path)
    parser.add_argument("--slangc", help="the compiler to use")
    parser.add_argument("--spirv-val", action="store_true",
                        help="check: also run spirv-val, which must be on the PATH")
    options = parser.parse_args()
    if options.command == "fetch":
        return fetch()
    directories = options.directories or sorted(
        path.parent
        for place in ("crates", "samples")
        for path in ROOT.glob(f"{place}/**/shaders.toml")
        if "target" not in path.relative_to(ROOT).parts)
    packages = [Package(directory) for directory in directories]
    if options.command == "verify":
        for package in packages:
            package.verify()
        return None
    compiler = find_compiler(options.slangc)
    validator = shutil.which("spirv-val") if options.spirv_val else None
    if options.spirv_val and not validator:
        raise Failure("spirv-val is not on the PATH")
    for package in packages:
        if options.command == "build":
            package.build(compiler)
        else:
            package.check(compiler, validator)
    return None


if __name__ == "__main__":
    try:
        main()
    except Failure as failure:
        sys.exit(f"error: {failure}")
