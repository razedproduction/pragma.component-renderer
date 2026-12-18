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
        subprocess.run(
            [
                "cargo", "test", "--target-dir", str(target),
                "-p", "pragma_renderer_core", "--test", "alloc",
                "--", "--ignored", "--nocapture",
            ],
            cwd=probe,
            check=True,
        )


if __name__ == "__main__":
    main()
