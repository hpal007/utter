#!/usr/bin/env python3
"""Build the sherpa-onnx static libraries Utter links into vendor/sherpa-onnx/ (speech.md, "Linking").

    fetch_native.py

For this machine's OS, each step skipped when its result is already there:
1. the release's prebuilt static libraries, pinned by SHA-256;
2. the release's source, pinned by SHA-256, with native/sherpa-onnx-v<VERSION>.patch applied;
3. a CMake build of the two libraries the patch changes, sherpa-onnx-core and sherpa-onnx-c-api;
4. vendor/sherpa-onnx/lib-<REVISION>/: the prebuilt libraries with those two replaced, which
   SHERPA_ONNX_LIB_DIR in .cargo/config.toml names.

Rust copies a static library into the sherpa-onnx-sys build, so a changed library is only picked
up when that path changes: a change to the patch or the build's options bumps REVISION here and in .cargo/config.toml.
Needs git (to apply the patch), CMake and a C++ compiler: Xcode's command line tools on the Mac,
Visual Studio 2022's C++ tools on Windows. The first build takes a few minutes.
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
DEST = ROOT / "vendor" / "sherpa-onnx"
VERSION = "2.0.3"
REVISION = "r9"
PATCH = ROOT / "native" / f"sherpa-onnx-v{VERSION}.patch"
LIB_DIR = DEST / f"lib-{REVISION}"
CARGO_CONFIG = ROOT / ".cargo" / "config.toml"
BASE = f"https://github.com/k2-fsa/sherpa-onnx/releases/download/v{VERSION}/"
UA = {"User-Agent": "utter-native-fetch (personal development)"}

# The release's prebuilt archive per OS, with its SHA-256.
ARCHIVES = {
    "macos": (
        f"sherpa-onnx-v{VERSION}-osx-arm64-static-lib.tar.bz2",
        "c86468ad8f79b679550f0865cc1a67747f58b8cc8780623ed7d8367fd4b541a3",
    ),
    "windows": (
        f"sherpa-onnx-v{VERSION}-win-x64-static-MT-Release-lib.tar.bz2",
        "2dfaeacf899e8d21584caab54a55933b481b5dccbb3615e92daecc6f0618e781",
    ),
}
SOURCE = (
    f"https://codeload.github.com/k2-fsa/sherpa-onnx/tar.gz/refs/tags/v{VERSION}",
    f"sherpa-onnx-v{VERSION}-src.tar.gz",
    "40e2ded061e16eda9750a49d1dee78ba308d5c37fc544108d8a660611d3b4c8d",
)
# The libraries the patch changes.
REBUILT = ("sherpa-onnx-core", "sherpa-onnx-c-api")
# As the release builds them, less what Utter never uses.
CMAKE_OPTIONS = [
    "-DCMAKE_BUILD_TYPE=Release",
    "-DBUILD_SHARED_LIBS=OFF",
    "-DSHERPA_ONNX_ENABLE_C_API=ON",
    "-DSHERPA_ONNX_ENABLE_BINARY=OFF",
    "-DSHERPA_ONNX_BUILD_C_API_EXAMPLES=OFF",
    "-DSHERPA_ONNX_ENABLE_PYTHON=OFF",
    "-DSHERPA_ONNX_ENABLE_TESTS=OFF",
    "-DSHERPA_ONNX_ENABLE_CHECK=OFF",
    "-DSHERPA_ONNX_ENABLE_PORTAUDIO=OFF",
    "-DSHERPA_ONNX_ENABLE_JNI=OFF",
    "-DSHERPA_ONNX_ENABLE_WEBSOCKET=OFF",
]
OS_CMAKE_OPTIONS = {
    # File names the compiler keeps for error messages read /build, not the builder's own folder.
    "macos": [
        "-DCMAKE_OSX_ARCHITECTURES=arm64",
        "-DCMAKE_OSX_DEPLOYMENT_TARGET=14.0",
        f"-DCMAKE_C_FLAGS=-ffile-prefix-map={ROOT}=/build",
        f"-DCMAKE_CXX_FLAGS=-ffile-prefix-map={ROOT}=/build",
    ],
    "windows": ["-A", "x64", "-DSHERPA_ONNX_USE_STATIC_CRT=ON"],
}


def host_os() -> str:
    system = platform.system()
    machine = platform.machine().lower()
    if system == "Darwin" and machine in ("arm64", "aarch64"):
        return "macos"
    if system == "Windows" and machine in ("amd64", "x86_64"):
        return "windows"
    sys.exit(f"fetch_native: no pinned sherpa-onnx build for {system} {machine}")


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as f:
        while chunk := f.read(1 << 20):
            digest.update(chunk)
    return digest.hexdigest()


def fetch(url: str, name: str, expected: str) -> Path:
    """The file at `url`, saved as vendor/sherpa-onnx/`name` and checked against `expected`."""
    target = DEST / name
    if target.is_file():
        if sha256(target) == expected:
            return target
        print(f"fetch_native: {name} has another hash; fetching again")
        target.unlink()
    DEST.mkdir(parents=True, exist_ok=True)
    partial = target.with_name(name + ".incomplete")
    print(f"fetch_native: downloading {url}")
    digest = hashlib.sha256()
    request = urllib.request.Request(url, headers=UA)
    with urllib.request.urlopen(request, timeout=60) as response, partial.open("wb") as out:
        while chunk := response.read(1 << 20):
            digest.update(chunk)
            out.write(chunk)
    if digest.hexdigest() != expected:
        partial.unlink()
        sys.exit(f"fetch_native: {name} is not the pinned file (SHA-256 {digest.hexdigest()}); upstream changed")
    partial.replace(target)
    return target


def run(command: list[str], cwd: Path, env: dict[str, str] | None = None) -> None:
    print(f"fetch_native: {' '.join(command)}")
    if subprocess.run(command, cwd=cwd, env=env).returncode != 0:
        sys.exit(f"fetch_native: failed: {' '.join(command)}")


def without_links(member: tarfile.TarInfo, path: str) -> tarfile.TarInfo | None:
    """tarfile's "data" filter, less links: the source's few point outside it, and none is built."""
    if member.issym() or member.islnk():
        return None
    return tarfile.data_filter(member, path)


def extract(archive: Path, into: Path) -> Path:
    """Unpacks `archive` into `into`, emptied first, and returns its single top folder."""
    shutil.rmtree(into, ignore_errors=True)
    into.mkdir(parents=True)
    with tarfile.open(archive) as tar:
        tar.extractall(into, filter=without_links)
    (top,) = into.iterdir()
    return top


def build(source_archive: Path, os_name: str) -> dict[str, Path]:
    """Builds the patched libraries and returns each one's file by name."""
    source = extract(source_archive, DEST / f"src-{REVISION}")
    # Inside Utter's own repository, `git apply` takes paths from its root and skips every
    # file silently; stopping its search at the source folder applies them there.
    env = dict(os.environ, GIT_CEILING_DIRECTORIES=str(source.parent))
    run(["git", "apply", "--verbose", str(PATCH)], source, env)
    decoder = source / "sherpa-onnx" / "csrc" / "online-transducer-greedy-search-nemo-decoder.cc"
    c_api = source / "sherpa-onnx" / "c-api" / "c-api.cc"
    if ("first_token_blank_penalty" not in decoder.read_text(encoding="utf-8")
            or "SherpaOnnxSileroVadProbability" not in c_api.read_text(encoding="utf-8")):
        sys.exit("fetch_native: the patch did not apply")
    build_dir = DEST / f"build-{REVISION}"
    shutil.rmtree(build_dir, ignore_errors=True)
    run(["cmake", "-S", str(source), "-B", str(build_dir), *CMAKE_OPTIONS, *OS_CMAKE_OPTIONS[os_name]], ROOT)
    # A bare --parallel has no limit under Make: it starts every compile at once and runs out of memory.
    jobs = str(os.cpu_count() or 1)
    run(["cmake", "--build", str(build_dir), "--config", "Release", "--target", "sherpa-onnx-c-api", "--parallel", jobs], ROOT)
    built = {}
    for name in REBUILT:
        file = f"lib{name}.a" if os_name == "macos" else f"{name}.lib"
        found = sorted((build_dir / "lib").rglob(file))
        if not found:
            sys.exit(f"fetch_native: the build made no {file}")
        built[name] = found[0]
    return built


def check_cargo_config() -> None:
    wanted = f'value = "vendor/sherpa-onnx/lib-{REVISION}"'
    if wanted not in CARGO_CONFIG.read_text(encoding="utf-8"):
        sys.exit(f"fetch_native: .cargo/config.toml must set SHERPA_ONNX_LIB_DIR to {{ {wanted}, relative = true }}")


def main() -> int:
    check_cargo_config()
    os_name = host_os()
    name, expected = ARCHIVES[os_name]
    stamp = {
        "archive": expected,
        "source": SOURCE[2],
        "patch": sha256(PATCH),
    }
    stamp_file = LIB_DIR / "utter-x.json"
    if stamp_file.is_file():
        if json.loads(stamp_file.read_text(encoding="utf-8")) == stamp:
            print(f"fetch_native: {LIB_DIR.relative_to(ROOT)} present")
            return 0
        sys.exit(
            f"fetch_native: {LIB_DIR.relative_to(ROOT)} was built from other inputs; when the patch "
            "changes, bump REVISION here and in .cargo/config.toml"
        )

    prebuilt = extract(fetch(BASE + name, name, expected), DEST / f"prebuilt-{os_name}") / "lib"
    built = build(fetch(*SOURCE), os_name)
    shutil.rmtree(LIB_DIR, ignore_errors=True)
    shutil.copytree(prebuilt, LIB_DIR)
    for file in built.values():
        shutil.copy2(file, LIB_DIR / file.name)
    stamp_file.write_text(json.dumps(stamp, indent=2) + "\n", encoding="utf-8")
    print(f"fetch_native: {LIB_DIR.relative_to(ROOT)} ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
