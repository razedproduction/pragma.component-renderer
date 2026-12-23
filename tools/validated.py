#!/usr/bin/env python3
"""Runs a command under the Khronos validation layer with synchronization validation, and fails on
any message of it (DECISIONS.md #68).

    python tools/validated.py [--lavapipe] [--log FILE] -- COMMAND...

    python tools/validated.py --lavapipe -- cargo run -p pragma_renderer --example shared_device -- --adapter lavapipe

The command's output is passed on, without the layer's list of settings. It has to show that
synchronization validation was on: a missing layer, or a command that never opened a Vulkan
device, is a failure too. `--lavapipe` lets the loader see Mesa's software driver only.

Needs the layer: `vulkan-validationlayers` on Ubuntu, the Vulkan SDK on Windows.
Standard library only.
"""
import argparse
import os
import pathlib
import re
import subprocess
import sys
import tempfile

SETTINGS = """\
khronos_validation.validate_sync = true
khronos_validation.report_flags = info,warn,error
khronos_validation.debug_action = VK_DBG_LAYER_ACTION_LOG_MSG
khronos_validation.log_filename = stdout
"""
# As pragma.component-rhi's tools/check_validation.py. Older layers print the enabled features as
# one list, newer ones the checks by name.
ACTIVE = re.compile(
    r"Current Enables:[^\n]*\bVK_VALIDATION_FEATURE_ENABLE_SYNCHRONIZATION_VALIDATION(?:_EXT)?\b"
    r"|Current Validation Enabled:\s*\n(?:[ \t]*- [^\n]*\n)*[ \t]*- Synchronization\b"
)
MESSAGE = re.compile(r"Validation (?:Error|Warning)|SYNC-HAZARD|VUID-", re.IGNORECASE)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--lavapipe", action="store_true", help="only Mesa's software driver")
    parser.add_argument("--log", type=pathlib.Path, help="keep the whole output here")
    parser.add_argument("command", nargs=argparse.REMAINDER)
    options = parser.parse_args()
    command = options.command[1:] if options.command[:1] == ["--"] else options.command
    if not command:
        parser.error("no command")
    with tempfile.TemporaryDirectory() as settings:
        (pathlib.Path(settings) / "vk_layer_settings.txt").write_text(SETTINGS, encoding="utf-8")
        env = dict(
            os.environ,
            VK_INSTANCE_LAYERS="VK_LAYER_KHRONOS_validation",
            VK_LAYER_SETTINGS_PATH=settings,
        )
        if options.lavapipe:
            drivers = sorted(pathlib.Path("/usr/share/vulkan/icd.d").glob("lvp*.json"))
            if not drivers:
                sys.exit("validated: lavapipe is not installed (mesa-vulkan-drivers)")
            env["VK_DRIVER_FILES"] = str(drivers[0])
        done = subprocess.run(
            command, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, check=False
        )
    log = done.stdout.decode("utf-8", errors="replace")
    if options.log:
        options.log.parent.mkdir(parents=True, exist_ok=True)
        options.log.write_text(log, encoding="utf-8")
    message = MESSAGE.search(log)
    if done.returncode or message:
        print(log)
    else:
        lines = [line for line in log.splitlines() if not re.match(r"frame +\d+:", line)]
        print("\n".join(lines[-60:]))
    if done.returncode:
        sys.exit(f"validated: exit code {done.returncode}")
    if message:
        sys.exit(f"validated: the validation layer reported `{message.group()}`")
    if not ACTIVE.search(log):
        sys.exit("validated: no sign of synchronization validation")
    print("validated: no message with synchronization validation")


if __name__ == "__main__":
    main()
