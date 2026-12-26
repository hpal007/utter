#!/usr/bin/env python3
"""Build WebRTC's audio processing module (AEC3) for meetings into vendor/webrtc-aec/.

    fetch_aec.py

For this machine's OS, skipped when its result is already there:
1. webrtc-audio-processing's release source, meson and ninja wheels, each pinned by SHA-256;
2. a Python virtual environment holding exactly those meson and ninja, installed from the files;
3. a meson build of the module as static libraries, optimised, with abseil-cpp built from meson's
   own pinned wrap rather than any copy on the system;
4. vendor/webrtc-aec/<os>-<REVISION>/: its headers and static libraries, which
   crates/utter-engines/build.rs compiles native/webrtc-aec/utter_aec.cc against and links;
   the shim also reads AEC3's own header from the source, kept in vendor/webrtc-aec/src-<REVISION>/.

The first run needs the network (abseil comes through meson's wrap) and about two minutes;
later runs need nothing. Needs a C++ compiler: Xcode's command line tools on the Mac, Visual
Studio 2022's C++ tools on Windows (meson finds them itself with --vsenv).
"""

from __future__ import annotations

import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import tarfile
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEST = ROOT / "vendor" / "webrtc-aec"
REVISION = "r1"
UA = {"User-Agent": "utter-native-fetch (personal development)"}

SOURCE = (
    "https://freedesktop.org/software/pulseaudio/webrtc-audio-processing/webrtc-audio-processing-2.1.tar.xz",
    "webrtc-audio-processing-2.1.tar.xz",
    "ae9302824b2038d394f10213cab05312c564a038434269f11dbf68f511f9f9fe",
)
PYPI = "https://files.pythonhosted.org/packages/"
MESON = (
    PYPI + "57/99/36cd25f9598eef70db97577440a70a360af505f6f01c2338a18d1556079c/meson-1.12.1-py3-none-any.whl",
    "meson-1.12.1-py3-none-any.whl",
    "930bc7542cbd9f57009e182fd014eba48cf1a0180a7b9006d2d32d8f168d8b02",
)
NINJA = {
    "macos": (
        PYPI + "b5/b8/90a9518f2264637084d6199bc20c2f3fb97fefc4c474d277720150c3bd6d/"
        "ninja-1.13.2-py3-none-macosx_10_9_universal2.whl",
        "ninja-1.13.2-py3-none-macosx_10_9_universal2.whl",
        "fd82e26c0706ad4ab88e5fdd26f3fab0a987a90f810160f6c322e752c6af298b",
    ),
    "windows": (
        PYPI + "3f/dd/3766b5f4d32e8a9b97d195496b0b01fbbe2e1a41669dab0cd6492a6ce199/ninja-1.13.2-py3-none-win_amd64.whl",
        "ninja-1.13.2-py3-none-win_amd64.whl",
        "1293f4078278b70d0ee4b6cc8f3a9e030656c9b2f59909970343c4fe76070118",
    ),
}
# Optimised, static, abseil from meson's wrap.
MESON_OPTIONS = ["--buildtype=release", "--default-library=static", "--force-fallback-for=abseil-cpp"]
OS_MESON_OPTIONS = {
    "macos": ["-Dc_args=-mmacosx-version-min=14.0", "-Dcpp_args=-mmacosx-version-min=14.0"],
    # The static C runtime, as sherpa-onnx's Windows libraries are built (fetch_native.py); C++20,
    # as MSVC takes the module's designated initializers only there (clang takes them in C++17).
    "windows": ["--vsenv", "-Db_vscrt=mt", "-Dcpp_std=c++20"],
}


def host_os() -> str:
    system = platform.system()
    machine = platform.machine().lower()
    if system == "Darwin" and machine in ("arm64", "aarch64"):
        return "macos"
    if system == "Windows" and machine in ("amd64", "x86_64"):
        return "windows"
    sys.exit(f"fetch_aec: no pinned AEC3 build for {system} {machine}")


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as f:
        while chunk := f.read(1 << 20):
            digest.update(chunk)
    return digest.hexdigest()


def fetch(url: str, name: str, expected: str) -> Path:
    """The file at `url`, saved as vendor/webrtc-aec/`name` and checked against `expected`."""
    target = DEST / name
    if target.is_file():
        if sha256(target) == expected:
            return target
        print(f"fetch_aec: {name} has another hash; fetching again")
        target.unlink()
    DEST.mkdir(parents=True, exist_ok=True)
    partial = target.with_name(name + ".incomplete")
    print(f"fetch_aec: downloading {url}")
    digest = hashlib.sha256()
    request = urllib.request.Request(url, headers=UA)
    with urllib.request.urlopen(request, timeout=60) as response, partial.open("wb") as out:
        while chunk := response.read(1 << 20):
            digest.update(chunk)
            out.write(chunk)
    if digest.hexdigest() != expected:
        partial.unlink()
        sys.exit(f"fetch_aec: {name} is not the pinned file (SHA-256 {digest.hexdigest()}); upstream changed")
    partial.replace(target)
    return target


def run(command: list[str], cwd: Path, env: dict[str, str] | None = None) -> None:
    print(f"fetch_aec: {' '.join(command)}")
    if subprocess.run(command, cwd=cwd, env=env).returncode != 0:
        sys.exit(f"fetch_aec: failed: {' '.join(command)}")


def build_tools(os_name: str, wheels: list[Path]) -> tuple[Path, dict[str, str]]:
    """A virtual environment with the pinned meson and ninja; returns its meson and an environment
    whose PATH finds its ninja first."""
    venv = DEST / f"tools-{REVISION}"
    shutil.rmtree(venv, ignore_errors=True)
    run([sys.executable, "-m", "venv", str(venv)], ROOT)
    bin_dir = venv / ("Scripts" if os_name == "windows" else "bin")
    python = bin_dir / ("python.exe" if os_name == "windows" else "python")
    run([str(python), "-m", "pip", "install", "--quiet", "--no-index", "--no-deps", *map(str, wheels)], ROOT)
    env = dict(os.environ, PATH=str(bin_dir) + os.pathsep + os.environ.get("PATH", ""))
    return bin_dir / ("meson.exe" if os_name == "windows" else "meson"), env


def extract(archive: Path, into: Path) -> Path:
    """Unpacks `archive` into `into`, emptied first, and returns its single top folder."""
    shutil.rmtree(into, ignore_errors=True)
    into.mkdir(parents=True)
    with tarfile.open(archive) as tar:
        tar.extractall(into, filter="data")
    (top,) = into.iterdir()
    return top


def static_libraries(folder: Path) -> list[Path]:
    """The static libraries meson left in `folder` and below: `lib*.a` on every OS (meson's naming)."""
    return sorted(p for p in folder.rglob("*") if p.is_file() and p.suffix in (".a", ".lib"))


def main() -> int:
    os_name = host_os()
    out = DEST / f"{os_name}-{REVISION}"
    stamp = {
        "source": SOURCE[2],
        "meson": MESON[2],
        "ninja": NINJA[os_name][2],
        "options": MESON_OPTIONS + OS_MESON_OPTIONS[os_name],
    }
    stamp_file = out / "utter-x.json"
    source_dir = DEST / f"src-{REVISION}"
    if stamp_file.is_file():
        if json.loads(stamp_file.read_text(encoding="utf-8")) == stamp:
            if not source_dir.is_dir():
                extract(fetch(*SOURCE), source_dir)
                print(f"fetch_aec: {source_dir.relative_to(ROOT)} restored")
            print(f"fetch_aec: {out.relative_to(ROOT)} present")
            return 0
        sys.exit(f"fetch_aec: {out.relative_to(ROOT)} was built from other inputs; bump REVISION here and in "
                 "crates/utter-engines/build.rs")

    source_archive = fetch(*SOURCE)
    wheels = [fetch(*MESON), fetch(*NINJA[os_name])]
    meson, env = build_tools(os_name, wheels)
    source = extract(source_archive, source_dir)
    build_dir = DEST / f"build-{REVISION}"
    install = DEST / f"install-{REVISION}"
    shutil.rmtree(build_dir, ignore_errors=True)
    shutil.rmtree(install, ignore_errors=True)
    run([str(meson), "setup", str(build_dir), str(source), f"--prefix={install}", "--libdir=lib",
         *MESON_OPTIONS, *OS_MESON_OPTIONS[os_name]], ROOT, env)
    run([str(meson), "install", "-C", str(build_dir)], ROOT, env)

    webrtc = static_libraries(install / "lib")
    abseil = static_libraries(build_dir / "subprojects")
    if not any("webrtc-audio-processing-2" in p.name for p in webrtc) or not abseil:
        sys.exit("fetch_aec: the build made no webrtc-audio-processing-2 or abseil library")
    shutil.rmtree(out, ignore_errors=True)
    shutil.copytree(install / "include", out / "include")
    (out / "lib").mkdir(parents=True)
    for library in webrtc + abseil:
        if "webrtc-audio-processing-2" in library.name or library.name.startswith(("libabsl_", "absl_")):
            shutil.copy2(library, out / "lib" / library.name)
    stamp_file.write_text(json.dumps(stamp, indent=2) + "\n", encoding="utf-8")
    print(f"fetch_aec: {out.relative_to(ROOT)} ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
