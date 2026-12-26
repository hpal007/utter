#!/usr/bin/env python3
"""Fetch the upstream docs listed in reference/sources.toml into reference/vendor/.

    fetch_docs.py pin            resolve every git ref to a commit -> sources.lock.json
    fetch_docs.py fetch [id...]  fetch the locked commits (all, or the ids given)
    fetch_docs.py list           print the sources and what is fetched
    fetch_docs.py index          rewrite the sources table in reference/README.md

Standard library only, Python 3.11.4 or later (the tar extraction filter). Git sources are
blobless, shallow, sparse checkouts of the locked commit; `.git` is removed afterwards. A source
already fetched at its locked commit is skipped. Crate sources are the published `.crate` from
crates.io, for repos the fetch cannot reach.
"""

from __future__ import annotations

import concurrent.futures as cf
import io
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tomllib
import urllib.error
import urllib.request
from datetime import date
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REF = ROOT / "reference"
SOURCES = REF / "sources.toml"
LOCK = REF / "sources.lock.json"
VENDOR = REF / "vendor"
STAMP = ".utter-x-source.json"
UA = {"User-Agent": "utter-docs-fetch (personal development)"}
APPLE_JSON = "https://developer.apple.com/tutorials/data/documentation/{}.json"
APPLE_PAGE = "https://developer.apple.com/documentation/{}"


def load_sources() -> list[dict]:
    with SOURCES.open("rb") as f:
        sources = tomllib.load(f)["source"]
    ids = [s["id"] for s in sources]
    dupes = {i for i in ids if ids.count(i) > 1}
    if dupes:
        sys.exit(f"duplicate ids in sources.toml: {sorted(dupes)}")
    return sources


def load_lock() -> dict:
    return json.loads(LOCK.read_text(encoding="utf-8")) if LOCK.exists() else {}


def dest(src: dict) -> Path:
    return VENDOR / src["group"] / src["id"]


def remove(path: Path) -> None:
    """Deletes a folder if it is there, read-only files too (Windows' git packs are read-only)."""
    def writable_again(func, name, _error) -> None:
        os.chmod(name, stat.S_IWRITE)
        func(name)

    if not path.exists():
        return
    if sys.version_info >= (3, 12):
        shutil.rmtree(path, onexc=writable_again)
    else:
        shutil.rmtree(path, onerror=writable_again)


def git(*args: str, cwd: Path | None = None) -> str:
    out = subprocess.run(["git", *args], cwd=cwd, capture_output=True, text=True, encoding="utf-8",
                         errors="replace")
    if out.returncode != 0:
        raise RuntimeError(f"git {' '.join(args)}: {out.stderr.strip()}")
    return out.stdout


# ------------------------------------------------------------------ pin

def resolve(src: dict) -> str:
    ref = src["ref"]
    if re.fullmatch(r"[0-9a-f]{40}", ref):
        return ref
    url = f"https://github.com/{src['repo']}.git"
    lines = git("ls-remote", url, ref, f"{ref}^{{}}", f"refs/tags/{ref}", f"refs/heads/{ref}").splitlines()
    refs = dict(reversed(line.split("\t")) for line in lines if line)
    for name in (f"refs/tags/{ref}^{{}}", f"refs/tags/{ref}", f"refs/heads/{ref}"):
        if name in refs:
            return refs[name]
    raise RuntimeError(f"{src['id']}: ref {ref!r} not found in {src['repo']}")


def pin() -> None:
    sources = [s for s in load_sources() if s.get("kind", "git") == "git"]
    lock = load_lock()
    with cf.ThreadPoolExecutor(8) as pool:
        results = {s["id"]: pool.submit(resolve, s) for s in sources}
    failed = []
    for s in sources:
        try:
            commit = results[s["id"]].result()
        except RuntimeError as e:
            failed.append(str(e))
            continue
        old = lock.get(s["id"], {})
        changed = old.get("commit") != commit or old.get("ref") != s["ref"]
        lock[s["id"]] = {
            "repo": s["repo"], "ref": s["ref"], "commit": commit,
            "pinned": str(date.today()) if changed else old.get("pinned", str(date.today())),
        }
        print(f"{'pinned ' if changed else 'same   '} {s['id']:36} {s['ref']:24} {commit[:12]}")
    known = {s["id"] for s in sources}
    lock = {k: v for k, v in sorted(lock.items()) if k in known}
    LOCK.write_text(json.dumps(lock, indent=2) + "\n", encoding="utf-8")
    if failed:
        sys.exit("\n".join(failed))


# ------------------------------------------------------------------ fetch: git

def fetch_git(src: dict, lock: dict) -> str:
    entry = lock.get(src["id"])
    if not entry or entry.get("ref") != src["ref"]:
        raise RuntimeError(f"{src['id']}: not pinned at ref {src['ref']!r}; run `make docs-pin`")
    out = dest(src)
    stamp = out / STAMP
    if stamp.exists() and json.loads(stamp.read_text(encoding="utf-8")).get("commit") == entry["commit"] \
            and json.loads(stamp.read_text(encoding="utf-8")).get("paths") == src["paths"]:
        return f"up to date   {src['id']}"
    tmp = out.with_name(out.name + ".partial")
    remove(tmp)
    tmp.mkdir(parents=True)
    git("init", "-q", cwd=tmp)
    git("remote", "add", "origin", f"https://github.com/{src['repo']}.git", cwd=tmp)
    git("config", "core.sparseCheckout", "true", cwd=tmp)
    (tmp / ".git" / "info" / "sparse-checkout").write_text("\n".join(src["paths"]) + "\n", encoding="utf-8")
    git("fetch", "-q", "--depth", "1", "--filter=blob:none", "origin", entry["commit"], cwd=tmp)
    git("checkout", "-q", "FETCH_HEAD", cwd=tmp)
    remove(tmp / ".git")
    (tmp / STAMP).write_text(json.dumps({
        "id": src["id"], "repo": src["repo"], "ref": src["ref"], "commit": entry["commit"],
        "paths": src["paths"], "license": src.get("license"), "fetched": str(date.today()),
    }, indent=2) + "\n", encoding="utf-8")
    remove(out)
    tmp.rename(out)
    return f"fetched      {src['id']} @ {entry['commit'][:12]}"


# ------------------------------------------------------------------ fetch: url

def http_get(url: str) -> bytes:
    with urllib.request.urlopen(urllib.request.Request(url, headers=UA), timeout=60) as r:
        return r.read()


def fetch_url(src: dict) -> str:
    out = dest(src)
    out.mkdir(parents=True, exist_ok=True)
    missing = []
    for f in src["files"]:
        try:
            body = http_get(f["url"])
        except urllib.error.URLError as e:
            missing.append(f"{f['out']} ({e})")
            continue
        (out / f["out"]).write_bytes(f"<!-- source: {f['url']} -->\n\n".encode() + body)
    (out / STAMP).write_text(json.dumps({"id": src["id"], "fetched": str(date.today()), "missing": missing}, indent=2) + "\n", encoding="utf-8")
    return f"fetched      {src['id']} ({len(src['files']) - len(missing)} files)" + (f"; MISSING {missing}" if missing else "")


# ------------------------------------------------------------------ fetch: crate

def fetch_crate(src: dict) -> str:
    """The crate's published source from crates.io, for crates whose repo is not on GitHub."""
    out = dest(src)
    stamp = out / STAMP
    if stamp.exists() and json.loads(stamp.read_text(encoding="utf-8")).get("version") == src["version"]:
        return f"up to date   {src['id']}"
    url = f"https://static.crates.io/crates/{src['crate']}/{src['crate']}-{src['version']}.crate"
    tmp = out.with_name(out.name + ".partial")
    remove(tmp)
    tmp.mkdir(parents=True)
    with tarfile.open(fileobj=io.BytesIO(http_get(url)), mode="r:gz") as archive:
        archive.extractall(tmp, filter="data")
    (inner,) = tmp.iterdir()
    for item in inner.iterdir():
        item.rename(tmp / item.name)
    inner.rmdir()
    (tmp / STAMP).write_text(json.dumps({
        "id": src["id"], "crate": src["crate"], "version": src["version"], "url": url,
        "license": src.get("license"), "fetched": str(date.today()),
    }, indent=2) + "\n", encoding="utf-8")
    remove(out)
    tmp.rename(out)
    return f"fetched      {src['id']} {src['version']}"


# ------------------------------------------------------------------ fetch: apple

class AppleRenderer:
    """Renders one page of Apple's documentation JSON (DocC RenderNode) as Markdown."""

    def __init__(self, node: dict):
        self.node = node
        self.refs = node.get("references", {})

    def ref_title(self, ident: str) -> str:
        r = self.refs.get(ident, {})
        return r.get("title") or ident.rsplit("/", 1)[-1]

    def ref_link(self, ident: str) -> str:
        r = self.refs.get(ident, {})
        title = r.get("title") or ident.rsplit("/", 1)[-1]
        url = r.get("url")
        return f"[`{title}`](https://developer.apple.com{url})" if url and url.startswith("/") else f"`{title}`"

    def inline(self, items: list | None) -> str:
        out = []
        for it in items or []:
            k = it.get("type")
            if k == "text":
                out.append(it["text"])
            elif k == "codeVoice":
                out.append(f"`{it['code']}`")
            elif k == "reference":
                out.append(self.ref_link(it["identifier"]))
            elif k in ("emphasis", "newTerm"):
                out.append(f"*{self.inline(it.get('inlineContent'))}*")
            elif k in ("strong", "inlineHead"):
                out.append(f"**{self.inline(it.get('inlineContent'))}**")
            elif k == "link":
                out.append(f"[{it.get('title', it['destination'])}]({it['destination']})")
            elif "inlineContent" in it:
                out.append(self.inline(it["inlineContent"]))
        return "".join(out)

    def blocks(self, items: list | None, depth: int = 0) -> str:
        out = []
        for b in items or []:
            k = b.get("type")
            if k == "heading":
                out.append("#" * min(b.get("level", 2) + 1, 6) + " " + b["text"])
            elif k == "paragraph":
                out.append(self.inline(b.get("inlineContent")))
            elif k == "codeListing":
                out.append(f"```{b.get('syntax') or ''}\n" + "\n".join(b.get("code", [])) + "\n```")
            elif k in ("unorderedList", "orderedList"):
                lines = []
                for i, item in enumerate(b.get("items", []), 1):
                    mark = f"{i}." if k == "orderedList" else "-"
                    body = self.blocks(item.get("content"), depth + 1).strip().replace("\n", "\n   ")
                    lines.append(f"{mark} {body}")
                out.append("\n".join(lines))
            elif k == "aside":
                body = self.blocks(b.get("content"), depth + 1).strip().replace("\n", "\n> ")
                out.append(f"> **{b.get('name') or b.get('style', 'Note').title()}:** {body}")
            elif k == "termList":
                for item in b.get("items", []):
                    term = self.inline(item.get("term", {}).get("inlineContent"))
                    out.append(f"- **{term}**: " + self.blocks(item.get("definition", {}).get("content"), depth + 1).strip())
            elif k == "table":
                rows = [[self.blocks(cell, depth + 1).strip().replace("\n", " ") for cell in row] for row in b.get("rows", [])]
                if rows:
                    out.append("| " + " | ".join(rows[0]) + " |\n|" + "---|" * len(rows[0]))
                    out.extend("| " + " | ".join(r) + " |" for r in rows[1:])
            elif k == "links":
                out.append("\n".join(f"- {self.ref_link(i)}" for i in b.get("items", [])))
            elif "content" in b:
                out.append(self.blocks(b["content"], depth + 1))
        return "\n\n".join(x for x in out if x)

    def topic_list(self, sections: list | None, heading: str) -> str:
        out = []
        for sec in sections or []:
            out.append(f"### {sec.get('title') or heading}")
            for ident in sec.get("identifiers", []):
                r = self.refs.get(ident, {})
                abstract = self.inline(r.get("abstract"))
                out.append(f"- {self.ref_link(ident)}" + (f": {abstract}" if abstract else ""))
        return f"## {heading}\n\n" + "\n".join(out) if out else ""

    def render(self, path: str) -> str:
        n, meta = self.node, self.node.get("metadata", {})
        parts = [f"<!-- source: {APPLE_PAGE.format(path)} -->", f"# {meta.get('title', path)}"]
        kind = meta.get("symbolKind") or meta.get("role")
        plats = ", ".join(
            f"{p['name']} {p.get('introducedAt', '')}{' (deprecated)' if p.get('deprecated') else ''}".strip()
            for p in meta.get("platforms", []))
        if kind or plats:
            parts.append(f"*{kind or ''}{' · ' if kind and plats else ''}{plats}*")
        if n.get("abstract"):
            parts.append(self.inline(n["abstract"]))
        for sec in n.get("primaryContentSections", []):
            k = sec.get("kind")
            if k == "declarations":
                for d in sec.get("declarations", []):
                    langs = ",".join(d.get("languages", []))
                    parts.append(f"```{'swift' if 'swift' in langs else 'objc'}\n" + "".join(t.get("text", "") for t in d.get("tokens", [])) + "\n```")
            elif k == "parameters":
                parts.append("## Parameters\n\n" + "\n".join(
                    f"- `{p['name']}`: " + self.blocks(p.get("content")).strip() for p in sec.get("parameters", [])))
            elif k in ("content", "properties", "restBody", "restParameters"):
                if sec.get("title"):
                    parts.append(f"## {sec['title']}")
                parts.append(self.blocks(sec.get("content") or sec.get("items")))
        parts.append(self.topic_list(n.get("topicSections"), "Topics"))
        parts.append(self.topic_list(n.get("relationshipsSections"), "Relationships"))
        parts.append(self.topic_list(n.get("seeAlsoSections"), "See also"))
        return "\n\n".join(p for p in parts if p).strip() + "\n"


def apple_slug(path: str) -> str:
    return re.sub(r"[^a-z0-9._-]+", "_", path.lower().replace("/", "__")).strip("_") + ".md"


def fetch_apple(src: dict) -> str:
    out = dest(src)
    out.mkdir(parents=True, exist_ok=True)
    missing = []
    for path in src["pages"]:
        try:
            node = json.loads(http_get(APPLE_JSON.format(path)))
        except (urllib.error.URLError, json.JSONDecodeError) as e:
            missing.append(f"{path} ({e})")
            continue
        (out / apple_slug(path)).write_text(AppleRenderer(node).render(path), encoding="utf-8")
    (out / STAMP).write_text(json.dumps({"id": src["id"], "fetched": str(date.today()), "missing": missing}, indent=2) + "\n", encoding="utf-8")
    return f"fetched      {src['id']} ({len(src['pages']) - len(missing)} pages)" + (f"; MISSING {missing}" if missing else "")


# ------------------------------------------------------------------ main

def fetch(ids: list[str]) -> None:
    sources = load_sources()
    unknown = set(ids) - {s["id"] for s in sources}
    if unknown:
        sys.exit(f"unknown ids: {sorted(unknown)}")
    chosen = [s for s in sources if not ids or s["id"] in ids]
    lock = load_lock()
    VENDOR.mkdir(parents=True, exist_ok=True)

    def one(s: dict) -> str:
        kind = s.get("kind", "git")
        if kind == "crate":
            return fetch_crate(s)
        return fetch_git(s, lock) if kind == "git" else fetch_url(s) if kind == "url" else fetch_apple(s)

    failed = []
    with cf.ThreadPoolExecutor(6) as pool:
        futures = {pool.submit(one, s): s["id"] for s in chosen}
        for fut in cf.as_completed(futures):
            try:
                print(fut.result(), flush=True)
            except Exception as e:  # noqa: BLE001 - report every source, fail at the end
                failed.append(f"FAILED       {futures[fut]}: {e}")
                print(failed[-1], flush=True)
    write_index(sources)
    if failed:
        sys.exit(f"{len(failed)} source(s) failed")


def tree_size(p: Path) -> tuple[int, int]:
    files = [f for f in p.rglob("*") if f.is_file()]
    return len(files), sum(f.stat().st_size for f in files)


def write_index(sources: list[dict]) -> None:
    lines = ["# reference/vendor", "", "Generated by `tools/fetch_docs.py`. Do not edit; see `reference/README.md`.", "",
             "| id | group | version | files | size |", "|---|---|---|---|---|"]
    for s in sources:
        p = dest(s)
        if not p.exists():
            lines.append(f"| {s['id']} | {s['group']} | not fetched | | |")
            continue
        n, size = tree_size(p)
        stamp = json.loads((p / STAMP).read_text(encoding="utf-8")) if (p / STAMP).exists() else {}
        ver = f"{stamp['ref']} ({stamp['commit'][:12]})" if "commit" in stamp else stamp.get("version") or stamp.get("fetched", "")
        lines.append(f"| [{s['id']}]({s['group']}/{s['id']}/) | {s['group']} | {ver} | {n} | {size / 1e6:.1f} MB |")
    (VENDOR / "INDEX.md").write_text("\n".join(lines) + "\n", encoding="utf-8")


GROUPS = {
    "rust": "Rust, the language", "tauri": "Tauri, the app shell", "audio": "Audio",
    "speech": "Speech, models and the cleanup helper", "windows": "Windows APIs", "macos": "macOS APIs",
    "input": "Hotkeys, keystrokes, clipboard, front app", "storage": "Storage, networking, tests",
    "frontend": "The webview", "reference-apps": "Reference apps",
}
INDEX_START, INDEX_END = "<!-- sources:start -->", "<!-- sources:end -->"


def online_links(src: dict, lock: dict) -> str:
    kind = src.get("kind", "git")
    if kind == "git":
        commit = lock.get(src["id"], {}).get("commit", src["ref"])
        return f"[github](https://github.com/{src['repo']}/tree/{commit})"
    if kind == "crate":
        return f"[crates.io](https://crates.io/crates/{src['crate']}/{src['version']})"
    if kind == "url":
        return " · ".join(f"[{f['out'].removesuffix('.md')}]({f['url'].replace('/raw/main/README.md', '')})" for f in src["files"])
    return " · ".join(f"[{p.rsplit('/', 1)[-1]}]({APPLE_PAGE.format(p)})" for p in src["pages"])


def write_readme_index() -> None:
    """Rewrites the sources table in reference/README.md from sources.toml and the lock."""
    sources, lock = load_sources(), load_lock()
    unknown = {s["group"] for s in sources} - GROUPS.keys()
    if unknown:
        sys.exit(f"add a title for group(s) {sorted(unknown)} in GROUPS")
    out = [INDEX_START, "", "Generated by `make docs-index` from `sources.toml`; edit that, not this table.", ""]
    for group, title in GROUPS.items():
        out += [f"### {title}", "", "| Source | Version | Online | Local copy | For |", "|---|---|---|---|---|"]
        for s in (s for s in sources if s["group"] == group):
            kind = s.get("kind", "git")
            ver = f"`{s['ref']}`" if kind == "git" else f"`{s['version']}`" if kind == "crate" else "latest"
            out.append(f"| {s['id']} | {ver} | {online_links(s, lock)} | [vendor/{group}/{s['id']}](vendor/{group}/{s['id']}/) | {s['why']} |")
        out.append("")
    out.append(INDEX_END)
    readme = REF / "README.md"
    text = readme.read_text(encoding="utf-8")
    start, end = text.index(INDEX_START), text.index(INDEX_END) + len(INDEX_END)
    readme.write_text(text[:start] + "\n".join(out) + text[end:], encoding="utf-8")
    print(f"wrote {readme.relative_to(ROOT)}")


def list_sources() -> None:
    lock = load_lock()
    for s in load_sources():
        p = dest(s)
        state = "fetched" if (p / STAMP).exists() else "-"
        ver = lock.get(s["id"], {}).get("commit", "")[:12] or s.get("kind", "")
        print(f"{s['group']:15} {s['id']:36} {s.get('ref', ''):24} {ver:12} {state}")


if __name__ == "__main__":
    if sys.version_info < (3, 11, 4):
        sys.exit("fetch_docs.py needs Python 3.11.4 or later (tarfile's extraction filter)")
    cmd, *rest = sys.argv[1:] or ["list"]
    {"pin": lambda: pin(), "fetch": lambda: fetch(rest), "list": lambda: list_sources(),
     "index": lambda: write_readme_index()}.get(
        cmd, lambda: sys.exit(__doc__))()
