#!/usr/bin/env python3
"""Fetch the pinned llama.cpp `llama-server` helper into vendor/llama-<BUILD>/<os>/ (llm-cleanup.md).

    fetch_helper.py

The release archive for this machine's OS is checked against its SHA-256 and reduced to the
files the helper needs, which the app bundle ships (tauri.<os>.conf.json); on Windows the Visual
C++ runtime its DLLs import goes beside them. Skipped when the folder is already there for this
build. On the Mac it also makes the Qwen3-ASR helper's folder when missing, empty: tauri-build
refuses to build the app without it, and only `make asr-helper` (full Xcode) fills it. Standard
library only.
"""

from __future__ import annotations

import hashlib
import io
import os
import platform
import shutil
import subprocess
import sys
import tarfile
import urllib.request
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BUILD = "b12774"
DEST = ROOT / "vendor" / f"llama-{BUILD}"
ASR_HELPER = ROOT / "vendor" / "asr-helper" / "macos"
BASE = f"https://github.com/ggml-org/llama.cpp/releases/download/{BUILD}/"
UA = {"User-Agent": "utter-native-fetch (personal development)"}

# The release archive per OS, with its SHA-256 (gh api repos/ggml-org/llama.cpp/releases/tags/b12774).
ARCHIVES = {
    "macos": (
        f"llama-{BUILD}-bin-macos-arm64.tar.gz",
        "70311c4751ed3221e63f47769327dd088d7400f76dcfb81c66ec843db165814d",
    ),
    # Vulkan: any GPU (NVIDIA, AMD, Intel) without a CUDA install (llm-cleanup.md, "Decisions").
    "windows": (
        f"llama-{BUILD}-bin-win-vulkan-x64.zip",
        "d29a16265d26ef7598209caaf1a544cbfa6abe2858c24b0ce4ae6bff87a76f22",
    ),
}
# What the helper needs. The Mac's list was measured with otool; every one is a symlink
# upstream, so the target's bytes are copied. On Windows
# every DLL beside `llama-server.exe` until its closure is measured with dumpbin (unverified).
MAC_FILES = [
    "llama-server",
    "libllama-server-impl.dylib",
    "libllama-common.1.dylib",
    "libllama.1.dylib",
    "libmtmd.1.dylib",
    "libggml.1.dylib",
    "libggml-base.1.dylib",
    "libggml-cpu.1.dylib",
    "libggml-blas.1.dylib",
    "libggml-metal.1.dylib",
    "libggml-rpc.1.dylib",
]


def host_os() -> str:
    system = platform.system()
    machine = platform.machine().lower()
    if system == "Darwin" and machine in ("arm64", "aarch64"):
        return "macos"
    if system == "Windows" and machine in ("amd64", "x86_64"):
        return "windows"
    sys.exit(f"fetch_helper: no pinned llama-server for {system} {machine}")


def download(name: str, expected: str) -> bytes:
    print(f"fetch_helper: downloading {BASE}{name}")
    request = urllib.request.Request(BASE + name, headers=UA)
    with urllib.request.urlopen(request, timeout=120) as response:
        data = response.read()
    digest = hashlib.sha256(data).hexdigest()
    if digest != expected:
        sys.exit(f"fetch_helper: {name} is not the pinned file (SHA-256 {digest}); upstream changed")
    return data


def mac_files(data: bytes, into: Path) -> None:
    with tarfile.open(fileobj=io.BytesIO(data)) as tar:
        members = {Path(m.name).name: m for m in tar.getmembers()}
        for name in MAC_FILES:
            member = members.get(name)
            # Follows each symlink within the archive to the bytes it names.
            while member is not None and member.issym():
                member = members.get(Path(member.linkname).name)
            source = tar.extractfile(member) if member is not None else None
            if source is None:
                sys.exit(f"fetch_helper: {name} is not in the archive")
            target = into / name
            target.write_bytes(source.read())
            target.chmod(0o755)


def windows_files(data: bytes, into: Path) -> None:
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        names = [n for n in archive.namelist() if Path(n).name == "llama-server.exe" or n.lower().endswith(".dll")]
        if not any(Path(n).name == "llama-server.exe" for n in names):
            sys.exit("fetch_helper: llama-server.exe is not in the archive")
        for name in names:
            (into / Path(name).name).write_bytes(archive.read(name))
    vc_runtime(into)


def vc_runtime(into: Path) -> None:
    """The Visual C++ runtime the helper's DLLs import (`VCRUNTIME140.dll`, `msvcp140.dll`), beside
    them, as Microsoft allows an app to carry it, so a PC without the Redistributable runs the
    helper: the x64 CRT folder of this machine's newest Visual Studio, found with vswhere."""
    vswhere = Path(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)")) / "Microsoft Visual Studio/Installer/vswhere.exe"
    found = subprocess.run(
        [str(vswhere), "-latest", "-products", "*", "-property", "installationPath"],
        capture_output=True, text=True,
    ) if vswhere.is_file() else None
    installed = Path(found.stdout.strip()) if found and found.returncode == 0 and found.stdout.strip() else None
    folders = sorted(installed.glob("VC/Redist/MSVC/*/x64/Microsoft.VC*.CRT")) if installed else []
    if not folders:
        sys.exit("fetch_helper: no Visual C++ runtime under Visual Studio's VC/Redist/MSVC to carry beside the helper")
    for dll in folders[-1].glob("*.dll"):
        shutil.copy2(dll, into / dll.name)
    print(f"fetch_helper: the Visual C++ runtime from {folders[-1]}")


def asr_folder() -> None:
    """Makes the Qwen3-ASR helper's folder, empty, when missing, and says when it is not built."""
    ASR_HELPER.mkdir(parents=True, exist_ok=True)
    if not (ASR_HELPER / "utter-asr-helper").is_file():
        print("fetch_helper: the Qwen3-ASR helper is not built, and nothing here needs it; `make asr-helper` "
              "(full Xcode) builds it, and `make app` runs that itself")


def main() -> int:
    os_name = host_os()
    if os_name == "macos":
        asr_folder()
    into = DEST / os_name
    stamp = into / ".complete"
    name, expected = ARCHIVES[os_name]
    # The stamp holds the archive's hash, so a folder from another archive is fetched again.
    if stamp.is_file() and stamp.read_text(encoding="utf-8").strip() == expected:
        print(f"fetch_helper: {into.relative_to(ROOT)} present")
        return 0
    data = download(name, expected)
    shutil.rmtree(into, ignore_errors=True)
    into.mkdir(parents=True)
    (mac_files if os_name == "macos" else windows_files)(data, into)
    stamp.write_text(expected + "\n", encoding="utf-8")
    print(f"fetch_helper: {into.relative_to(ROOT)} ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
