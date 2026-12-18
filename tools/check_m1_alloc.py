#!/usr/bin/env python3
"""Run the strict, process-wide M1 allocation gate against a local RHI checkout.

Usage: python tools/check_m1_alloc.py ../pragma.component-rhi
The renderer's tracked lockfile and dependency declarations stay untouched.
"""

import argparse
import json
from pathlib import Path
import shutil
import subprocess
import tempfile


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rhi", type=Path, help="root of the pragma.component-rhi checkout")
    args = parser.parse_args()
    rhi = (args.rhi / "crates" / "pragma_rhi").resolve()
    if not (rhi / "Cargo.toml").is_file():
        parser.error(f"missing RHI manifest in {rhi}")

    root = Path(__file__).resolve().parents[1]
    target = root / "target"
    target.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=target, prefix="m1-alloc-") as directory:
        probe = Path(directory)
        shutil.copytree(root / "crates", probe / "crates")
        shutil.copyfile(root / "Cargo.lock", probe / "Cargo.lock")
        manifest = (root / "Cargo.toml").read_text(encoding="utf-8")
        path = json.dumps(rhi.as_posix(), ensure_ascii=False)
        manifest += f"\n[patch.crates-io]\npragma_rhi = {{ path = {path} }}\n"
        (probe / "Cargo.toml").write_text(manifest, encoding="utf-8")
        # A patch alone can leave Cargo using the older published lock entry.
        # Resolve only the RHI in the disposable workspace, then verify its source.
        subprocess.run(["cargo", "update", "-p", "pragma_rhi"], cwd=probe, check=True)
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--locked", "--format-version", "1"], cwd=probe
        ))
        packages = [p for p in metadata["packages"] if p["name"] == "pragma_rhi"]
        if len(packages) != 1 or not Path(packages[0]["manifest_path"]).samefile(rhi / "Cargo.toml"):
            raise SystemExit("Cargo did not resolve the requested local pragma_rhi checkout")
        print(f"Testing pragma_rhi {packages[0]['version']} from {rhi}", flush=True)
        result = subprocess.run(
            [
                "cargo", "test", "--locked", "--target-dir", str(target),
                "-p", "pragma_renderer_core", "--test", "alloc",
                "--", "--include-ignored", "--exact", "fixed_shape_clear", "--nocapture",
            ],
            cwd=probe,
            stdout=subprocess.PIPE,
            text=True,
        )
        print(result.stdout, end="")
        result.check_returncode()
        if "test result: ok. 1 passed;" not in result.stdout:
            raise SystemExit("The fixed_shape_clear allocation test did not run")


if __name__ == "__main__":
    main()
