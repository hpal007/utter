#!/usr/bin/env python3
"""The gate before every commit, the same on the Mac and Windows (testing.md, "make check").

    check.py            run every step, stop at the first failure
    check.py STEP...    run only those steps

Steps: vendor (sherpa-onnx with our patch, WebRTC AEC3, the llama-server helper), fmt, clippy,
test, core, web, docs, licenses. Needs cargo, npm and Python 3.11+ on PATH; `npm ci` must have run
once. The Qwen3-ASR helper is not built here: it needs the full Xcode, and no step runs it
(`make asr-helper`).
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PY = sys.executable
NPM = shutil.which("npm") or "npm"  # npm.cmd on Windows

STEPS: dict[str, list[list[str]]] = {
    "vendor": [[PY, "-I", "tools/fetch_native.py"], [PY, "-I", "tools/fetch_aec.py"], [PY, "-I", "tools/fetch_helper.py"]],
    "fmt": [["cargo", "fmt", "--all", "--", "--check"]],
    "clippy": [["cargo", "clippy", "--locked", "--workspace", "--all-targets", "--all-features", "--", "-D", "warnings"]],
    "test": [["cargo", "test", "--locked", "--workspace"]],
    "core": [[PY, "-I", "tools/checks.py", "core"]],
    "web": [[NPM, "run", "typecheck"], [NPM, "test"]],
    "docs": [[PY, "-I", "tools/checks.py", "docs"]],
    "licenses": [[PY, "-I", "tools/licenses.py", "check"]],
}


def main(chosen: list[str]) -> int:
    unknown = [s for s in chosen if s not in STEPS]
    if unknown:
        print(f"unknown step(s) {unknown}; steps: {', '.join(STEPS)}", file=sys.stderr)
        return 2
    env = dict(os.environ, INSTA_UPDATE="no")  # snapshots never rewrite themselves in a check
    for name in chosen or list(STEPS):
        started = time.monotonic()
        for command in STEPS[name]:
            if subprocess.run(command, cwd=ROOT, env=env).returncode != 0:
                print(f"\ncheck: FAILED at `{name}`: {' '.join(command)}", file=sys.stderr)
                return 1
        print(f"check: {name} ok ({time.monotonic() - started:.1f} s)")
    print("check: all passed")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
