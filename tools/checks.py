#!/usr/bin/env python3
"""Repo checks run by `make check`.

    checks.py core   utter-core stays pure: allowed dependencies only, no OS cfg, no unsafe
    checks.py docs   relative links resolve; dependency versions match their pinned docs; the
                     llama.cpp build is the same everywhere it is written; no code, tool or doc
                     cites an ADR number

Standard library only.
"""

from __future__ import annotations

import json
import re
import subprocess
import sys
import tomllib
import urllib.parse
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CORE = ROOT / "crates" / "utter-core"

# utter-core's normal dependencies may only be pure text and data crates (rust.md).
CORE_ALLOWED = {"serde", "serde_json", "thiserror", "regex", "unicode-segmentation",
                "unicode-normalization"}


def fail(problems: list[str], what: str) -> None:
    if problems:
        sys.exit(f"{what}: {len(problems)} problem(s)\n  " + "\n  ".join(problems))


# ------------------------------------------------------------------ core

def core() -> None:
    problems = []
    manifest = tomllib.loads((CORE / "Cargo.toml").read_text(encoding="utf-8"))
    deps = set(manifest.get("dependencies", {}))
    for table in manifest.get("target", {}).values():
        deps |= set(table.get("dependencies", {}))
        problems.append("utter-core has target-specific dependencies")
    problems += [f"dependency `{d}` is not on the allow-list in tools/checks.py" for d in sorted(deps - CORE_ALLOWED)]

    lib = (CORE / "src" / "lib.rs").read_text(encoding="utf-8")
    if "#![forbid(unsafe_code)]" not in lib:
        problems.append("src/lib.rs lacks #![forbid(unsafe_code)]")
    for path in sorted((CORE / "src").rglob("*.rs")):
        text = path.read_text(encoding="utf-8")
        for pattern in ("target_os", "target_family", "cfg(windows)", "cfg(unix)"):
            if pattern in text:
                problems.append(f"{path.relative_to(ROOT)}: uses `{pattern}`; OS code belongs in utter-platform")
    fail(problems, "core-check")
    print(f"core-check: utter-core pure ({len(deps)} dependencies)")


# ------------------------------------------------------------------ docs

DOC_GLOBS = ["*.md", "reference/README.md", "reference/guides/*.md"]
LINK = re.compile(r"\]\(([^)\s]+)\)")
FENCE = re.compile(r"```.*?```", re.S)


def links() -> tuple[list[str], int]:
    vendor_fetched = (ROOT / "reference" / "vendor" / "INDEX.md").exists()
    problems, skipped = [], 0
    for pattern in DOC_GLOBS:
        for md in sorted(ROOT.glob(pattern)):
            for target in LINK.findall(FENCE.sub("", md.read_text(encoding="utf-8"))):
                if re.match(r"[a-z]+:", target) or target.startswith("#"):
                    continue
                path = urllib.parse.unquote(target.split("#", 1)[0])
                resolved = (md.parent / path).resolve()
                inside_vendor = (ROOT / "reference" / "vendor") in resolved.parents
                if inside_vendor and not vendor_fetched:
                    skipped += 1
                    continue
                if not resolved.exists():
                    problems.append(f"{md.relative_to(ROOT)}: broken link {target}")
    return problems, skipped


def version_of(ref: str) -> str:
    """The version a docs ref names: `v0.18.2`, `tauri-v2.12.3`, `global-hotkey-v0.8.0` -> the number."""
    match = re.search(r"(\d+\.\d+\.\d+(?:-[0-9A-Za-z.]+)?)$", ref)
    return match.group(1) if match else ref


def pins() -> list[str]:
    sources = tomllib.loads((ROOT / "reference" / "sources.toml").read_text(encoding="utf-8"))["source"]
    lock_path = ROOT / "Cargo.lock"
    crates: dict[str, set[str]] = {}
    if lock_path.exists():
        for pkg in tomllib.loads(lock_path.read_text(encoding="utf-8")).get("package", []):
            crates.setdefault(pkg["name"], set()).add(pkg["version"])
    npm = {}
    pkg_lock = ROOT / "package-lock.json"
    if pkg_lock.exists():
        for key, info in json.loads(pkg_lock.read_text(encoding="utf-8")).get("packages", {}).items():
            if key.startswith("node_modules/") and key.count("node_modules/") == 1:
                npm[key.removeprefix("node_modules/")] = info.get("version")

    problems = []
    for s in sources:
        want = s.get("version") or version_of(s.get("ref", ""))
        if "crate" in s and s["crate"] in crates and want not in crates[s["crate"]]:
            problems.append(f"Cargo.lock has {s['crate']} {sorted(crates[s['crate']])}, its docs are pinned at "
                            f"{want} ({s['id']} in reference/sources.toml)")
        if "npm" in s and s["npm"] in npm and npm[s["npm"]] != want:
            problems.append(f"package-lock.json has {s['npm']} {npm[s['npm']]}, its docs are pinned at "
                            f"{want} ({s['id']} in reference/sources.toml)")
    return problems


# The files that name the llama-server helper's build as `llama-b<n>`.
HELPER_FILES = ["Makefile", "tools/cross_check.py", "src-tauri/tauri.macos.conf.json",
                "src-tauri/tauri.windows.conf.json", "src-tauri/src/cleanup.rs",
                "crates/utter-engines/tests/cleanup.rs", "reference/guides/llm-cleanup.md",
                ".github/workflows/windows.yml"]


def helper_build() -> list[str]:
    """`tools/fetch_helper.py`'s BUILD against the llama-cpp docs ref and every `llama-b<n>` path."""
    found = re.search(r'^BUILD = "(b\d+)"', (ROOT / "tools" / "fetch_helper.py").read_text(encoding="utf-8"), re.M)
    if not found:
        return ["tools/fetch_helper.py: no BUILD = \"b<n>\" line"]
    build = found.group(1)
    problems = []
    sources = tomllib.loads((ROOT / "reference" / "sources.toml").read_text(encoding="utf-8"))["source"]
    ref = next((s.get("ref") for s in sources if s["id"] == "llama-cpp"), None)
    if ref != build:
        problems.append(f"reference/sources.toml pins llama-cpp's docs at {ref}, tools/fetch_helper.py fetches {build}")
    for name in HELPER_FILES:
        for other in sorted(set(re.findall(r"llama-(b\d+)", (ROOT / name).read_text(encoding="utf-8"))) - {build}):
            problems.append(f"{name}: names llama-{other}, tools/fetch_helper.py fetches {build}")
    return problems


# The native builds the Windows workflow caches: the script that builds each, and the folders
# in `vendor/` it names by that script's REVISION.
WORKFLOW = ".github/workflows/windows.yml"
NATIVE_BUILDS = [("tools/fetch_native.py", r"vendor/sherpa-onnx/[a-z]+-(r\d+)"),
                 ("tools/fetch_aec.py", r"vendor/webrtc-aec/[a-z]+-(r\d+)")]


def workflow_revisions() -> list[str]:
    """Each native build's REVISION against the `vendor/` folders the Windows workflow caches."""
    workflow = (ROOT / WORKFLOW).read_text(encoding="utf-8")
    problems = []
    for script, folder in NATIVE_BUILDS:
        found = re.search(r'^REVISION = "(r\d+)"', (ROOT / script).read_text(encoding="utf-8"), re.M)
        if not found:
            problems.append(f"{script}: no REVISION = \"r<n>\" line")
            continue
        named = set(re.findall(folder, workflow))
        if not named:
            problems.append(f"{WORKFLOW}: caches no folder of {script}")
        for other in sorted(named - {found.group(1)}):
            problems.append(f"{WORKFLOW}: caches a {other} folder, {script} builds {found.group(1)}")
    return problems


# Where a decision-log citation (`ADR-` and a number) must never appear: the code, the tools,
# the guides and the top-level docs. Reasons belong in a short comment beside the code, and
# history in commit messages.
ADR_ROOTS = ["crates", "src", "src-tauri", "tools", "native/webrtc-aec", "reference/guides"]
ADR_FILES = ["Makefile", "Cargo.toml", "vite.config.ts", ".cargo/config.toml", "reference/README.md",
             "reference/sources.toml", *(p.name for p in ROOT.glob("*.md"))]
ADR_SUFFIXES = {".rs", ".ts", ".tsx", ".css", ".html", ".py", ".md", ".toml", ".json", ".command", ".sh",
                ".ps1", ".nsh", ".h", ".cc"}
ADR_SKIP = {"target", "node_modules", "gen", "dist"}
ADR_CITE = re.compile(r"\bADR-\d+\b")


def no_adr_citations() -> tuple[list[str], int]:
    """Every line of the checked files that cites an ADR number, and how many files were read."""
    files = [ROOT / name for name in ADR_FILES if (ROOT / name).is_file()]
    for name in ADR_ROOTS:
        files += [p for p in (ROOT / name).rglob("*") if p.suffix in ADR_SUFFIXES and p.is_file()
                  and not ADR_SKIP & set(p.relative_to(ROOT).parts)]
    files = sorted(set(files))
    problems = []
    for path in files:
        for n, line in enumerate(path.read_text(encoding="utf-8", errors="replace").splitlines(), 1):
            problems += [f"{path.relative_to(ROOT)}:{n}: cites {cite}; say the reason in place instead"
                         for cite in ADR_CITE.findall(line)]
    return problems, len(files)


def docs() -> None:
    problems, skipped = links()
    problems += pins()
    problems += helper_build()
    problems += workflow_revisions()
    adr_problems, read = no_adr_citations()
    problems += adr_problems
    fail(problems, "docs-check")
    note = f" ({skipped} links into reference/vendor not checked: not fetched)" if skipped else ""
    print(f"docs-check: links resolve, pinned docs match the lock files, one llama.cpp build, "
          f"no ADR citations in {read} files{note}")


if __name__ == "__main__":
    {"core": core, "docs": docs}.get((sys.argv[1:] or [""])[0], lambda: sys.exit(__doc__))()
