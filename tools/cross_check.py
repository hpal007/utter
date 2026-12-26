#!/usr/bin/env python3
"""Lint the whole workspace for the Mac or Windows from another OS, such as Linux.

    cross_check.py macos      cargo clippy --target aarch64-apple-darwin
    cross_check.py windows    cargo clippy --target x86_64-pc-windows-msvc

A check compiles Rust but links nothing, so the C parts are stood in for: stand-in C tools
write empty objects and archives, DOCS_RS=1 makes sherpa-onnx-sys skip its libraries, and empty
files fill the llama-server helper folders tauri-build looks for. It type-checks and lints every
`#[cfg(target_os)]` module; it is not a build, and runs nothing. The real check stays `make check`
on the Mac and `py -3 tools/check.py` on Windows. Standard library only; Unix only.
Windows also needs LLVM's resource compiler, `llvm-rc`, for the app's icon: on the PATH, or from
Homebrew's `llvm`, which leaves it off the PATH.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGETS = {"macos": "aarch64-apple-darwin", "windows": "x86_64-pc-windows-msvc"}
HELPERS = {"macos": "vendor/llama-b12774/macos", "windows": "vendor/llama-b12774/windows"}

# Writes an empty file wherever a compiler (`-o x`, `/Fox`) or archiver (`/OUT:x`, `ar rcs x`)
# would write its output.
STAND_IN = """#!/bin/sh
out=""
prev=""
for a in "$@"; do
  case "$a" in
    /Fo*|-Fo*) out="${a#???}" ;;
    /OUT:*|-OUT:*|/out:*|-out:*) out="${a#*:}" ;;
  esac
  [ "$prev" = "-o" ] && out="$a"
  prev="$a"
done
case "$(basename "$0")" in
  ar) [ -z "$out" ] && out="$2" ;;
esac
case " $* " in *" -E "*|*" /E "*) exit 0 ;; esac
[ -n "$out" ] && : > "$out"
exit 0
"""


def resource_compiler() -> Path | None:
    """The folder `llvm-rc` is in: the PATH's, else that of the newest Homebrew LLVM."""
    if found := shutil.which("llvm-rc"):
        return Path(found).parent
    kegs = sorted(Path("/opt/homebrew/opt").glob("llvm*/bin/llvm-rc"))
    return kegs[-1].parent if kegs else None


def main(which: str) -> int:
    if which not in TARGETS:
        print(__doc__, file=sys.stderr)
        return 2
    target = TARGETS[which]
    search = os.environ["PATH"]
    if which == "windows":
        rc = resource_compiler()
        if rc is None:
            print("cross_check: no llvm-rc, which builds the app's icon: `brew install llvm`", file=sys.stderr)
            return 1
        search = f"{search}{os.pathsep}{rc}"
    helpers = ROOT / HELPERS[which]
    if not any(helpers.glob("*")):
        helpers.mkdir(parents=True, exist_ok=True)
        (helpers / "stand-in-for-cross-check").touch()
    if which == "macos":  # the Qwen3-ASR helper's folder, which may be empty
        (ROOT / "vendor/asr-helper/macos").mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tools:
        for name in ("cc", "ar", "clang-cl", "lib.exe"):
            path = Path(tools) / name
            path.write_text(STAND_IN, encoding="utf-8")
            path.chmod(0o755)
        key = target.replace("-", "_")
        archiver = "lib.exe" if which == "windows" else "ar"
        compiler = "clang-cl" if which == "windows" else "cc"
        env = dict(
            os.environ,
            DOCS_RS="1",
            PATH=search,
            **{f"CC_{key}": f"{tools}/{compiler}", f"CXX_{key}": f"{tools}/{compiler}",
               f"AR_{key}": f"{tools}/{archiver}"},
        )
        command = ["cargo", "clippy", "--locked", "--workspace", "--all-targets", "--target", target,
                   "--target-dir", f"target/cross-{which}", "--", "-D", "warnings"]
        return subprocess.run(command, cwd=ROOT, env=env).returncode


if __name__ == "__main__":
    sys.exit(main((sys.argv[1:] or [""])[0]))
