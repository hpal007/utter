#!/usr/bin/env python3
"""The licences of everything others wrote that the apps ship, in THIRD-PARTY-LICENSES.txt.

    licenses.py write   collect the texts and write the file (`make licenses`)
    licenses.py check   the file lists exactly what is shipped now (`make check` runs it)

The file is committed and goes into both apps (`bundle.resources` in src-tauri/tauri.conf.json),
so one covers macOS and Windows. It lists:
- the Rust packages in `utter-app` and `utter` on either OS, and Rust's standard library;
- the npm packages in the webviews;
- what tools/fetch_native.py, fetch_aec.py and fetch_helper.py build or fetch (`NATIVE`);
- the npm packages in the web page llama-server carries;
- the Swift packages of native/asr-helper.

`write` needs the network and the Swift packages, which `make asr-helper` fetches. Downloads are
kept in vendor/licenses/. A package without a licence text stops it. Standard library only.
"""

from __future__ import annotations

import base64
import hashlib
import html
import io
import json
import re
import subprocess
import sys
import tarfile
import threading
import tomllib
import urllib.error
import urllib.request
import zipfile
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "THIRD-PARTY-LICENSES.txt"
CACHE = ROOT / "vendor" / "licenses"
SWIFT = ROOT / "native" / "asr-helper"
CHECKOUTS = SWIFT / ".build" / "xcode" / "SourcePackages" / "checkouts"
TARGETS = ("aarch64-apple-darwin", "x86_64-pc-windows-msvc")
SHIPPED = {"utter-app", "utter-cli"}
UA = {"User-Agent": "utter-licences"}
RULE = "=" * 80

SHERPA, AEC, LLAMA = "2.0.3", "2.1", "b12774"
GH = "https://raw.githubusercontent.com/"
LLAMA_RAW = f"{GH}ggml-org/llama.cpp/{LLAMA}/"

# (part, name, version, licence, home, texts). A text is a URL, with `#from <words>` for a licence
# at the end of a source file, starting at the line that has them. A new version of a part means reading its sources for what it carries.
SPEECH = f"sherpa-onnx {SHERPA} and what it is built with (speech recognition)"
ECHO = f"webrtc-audio-processing {AEC} (echo cancelling)"
HELPER = f"llama.cpp {LLAMA} (the llama-server helper)"
NATIVE = [
    (SPEECH, "sherpa-onnx", SHERPA, "Apache-2.0", "https://github.com/k2-fsa/sherpa-onnx",
     [f"{GH}k2-fsa/sherpa-onnx/v{SHERPA}/LICENSE"]),
    (SPEECH, "onnxruntime", "1.28.2", "MIT", "https://github.com/microsoft/onnxruntime",
     [f"{GH}microsoft/onnxruntime/v1.28.2/LICENSE", f"{GH}microsoft/onnxruntime/v1.28.2/ThirdPartyNotices.txt"]),
    (SPEECH, "eigen", "5.0.1", "MPL-2.0", "https://gitlab.com/libeigen/eigen",
     ["https://gitlab.com/libeigen/eigen/-/raw/5.0.1/LICENSE"]),
    (SPEECH, "hclust-cpp", "2026-02-25", "BSD-2-Clause", "https://github.com/csukuangfj/hclust-cpp",
     [f"{GH}csukuangfj/hclust-cpp/2026-02-25/LICENSE"]),
    (SPEECH, "json", "3.12.0", "MIT", "https://github.com/nlohmann/json",
     [f"{GH}nlohmann/json/v3.12.0/LICENSE.MIT"]),
    (SPEECH, "kaldi-decoder", "0.4.0", "Apache-2.0", "https://github.com/k2-fsa/kaldi-decoder",
     [f"{GH}k2-fsa/kaldi-decoder/v0.4.0/LICENSE"]),
    (SPEECH, "kaldi-hmm-gmm", "1.2.1", "Apache-2.0", "https://github.com/csukuangfj/kaldi-hmm-gmm",
     [f"{GH}csukuangfj/kaldi-hmm-gmm/v1.2.1/LICENSE"]),
    (SPEECH, "kaldi-native-fbank", "1.23.1", "Apache-2.0", "https://github.com/csukuangfj/kaldi-native-fbank",
     [f"{GH}csukuangfj/kaldi-native-fbank/v1.23.1/LICENSE"]),
    (SPEECH, "kaldi_native_io", "1.23.2", "Apache-2.0", "https://github.com/csukuangfj/kaldi_native_io",
     [f"{GH}csukuangfj/kaldi_native_io/v1.23.2/LICENSE"]),
    (SPEECH, "kaldifst", "1.9.0", "Apache-2.0", "https://github.com/k2-fsa/kaldifst",
     [f"{GH}k2-fsa/kaldifst/v1.9.0/LICENSE"]),
    (SPEECH, "kissfft", "febd4cae", "BSD-3-Clause", "https://github.com/mborgerding/kissfft",
     [f"{GH}mborgerding/kissfft/febd4caeed32e33ad8b2e0bb5ea77542c40f18ec/COPYING",
      f"{GH}mborgerding/kissfft/febd4caeed32e33ad8b2e0bb5ea77542c40f18ec/LICENSES/BSD-3-Clause"]),
    (SPEECH, "openfst", "1.8.5-2026-07-09", "Apache-2.0", "https://github.com/csukuangfj/openfst",
     [f"{GH}csukuangfj/openfst/v1.8.5-2026-07-09/COPYING"]),
    (SPEECH, "portaudio", "19.7.0", "MIT", "https://github.com/PortAudio/portaudio",
     [f"{GH}PortAudio/portaudio/v19.7.0/LICENSE.txt"]),
    (SPEECH, "simple-sentencepiece", "0.7", "Apache-2.0", "https://github.com/pkufool/simple-sentencepiece",
     [f"{GH}pkufool/simple-sentencepiece/v0.7/LICENSE"]),
    (SPEECH, "utf8proc", "2.12.0", "MIT AND Unicode-DFS-2015", "https://github.com/JuliaStrings/utf8proc",
     [f"{GH}JuliaStrings/utf8proc/v2.12.0/LICENSE.md"]),
    (ECHO, "webrtc-audio-processing", AEC, "BSD-3-Clause",
     "https://gitlab.freedesktop.org/pulseaudio/webrtc-audio-processing",
     ["aec:COPYING", "aec:webrtc/LICENSE", "aec:webrtc/PATENTS", "aec:webrtc/third_party/rnnoise/COPYING",
      "aec:webrtc/third_party/pffft/LICENSE", "aec:webrtc/modules/third_party/fft/LICENSE",
      "aec:webrtc/common_audio/third_party/spl_sqrt_floor/LICENSE",
      "aec:webrtc/common_audio/third_party/ooura/LICENSE"]),
    (ECHO, "abseil-cpp", "20240722.0", "Apache-2.0", "https://github.com/abseil/abseil-cpp",
     [f"{GH}abseil/abseil-cpp/20240722.0/LICENSE"]),
    (HELPER, "llama.cpp", LLAMA, "MIT", "https://github.com/ggml-org/llama.cpp",
     [LLAMA_RAW + "LICENSE", LLAMA_RAW + "ui/apps/chat/LICENSE"]),
    (HELPER, "json (nlohmann)", "in llama.cpp", "MIT", "https://github.com/nlohmann/json",
     [LLAMA_RAW + "licenses/LICENSE-jsonhpp"]),
    (HELPER, "cpp-httplib", "in llama.cpp", "MIT", "https://github.com/yhirose/cpp-httplib",
     [LLAMA_RAW + "vendor/cpp-httplib/LICENSE"]),
    (HELPER, "hash functions", "in llama.cpp", "MIT, BSD-2-Clause and public domain",
     "https://github.com/ggml-org/llama.cpp/tree/" + LLAMA + "/vendor/hash",
     [LLAMA_RAW + f"vendor/hash/{f}" for f in ("rotate-bits/LICENSE.md", "sha256/LICENSE", "xxhash/LICENSE")]),
    (HELPER, "miniaudio", "in llama.cpp", "Unlicense OR MIT-0", "https://github.com/mackron/miniaudio",
     [LLAMA_RAW + "vendor/miniaudio/miniaudio.h#from This software is available as a choice"]),
    (HELPER, "stb_image", "in llama.cpp", "MIT OR Unlicense", "https://github.com/nothings/stb",
     [LLAMA_RAW + "vendor/stb/stb_image.h#from This software is available under 2 licenses"]),
    (HELPER, "subprocess.h", "in llama.cpp", "Unlicense", "https://github.com/sheredom/subprocess.h",
     [LLAMA_RAW + "vendor/sheredom/subprocess.h#from This is free and unencumbered"]),
    (HELPER, "big-integer, decimal.js and nerdamer-prime", "in llama.cpp", "Unlicense and MIT",
     "https://github.com/ggml-org/llama.cpp/tree/" + LLAMA + "/ui/apps/chat/src/lib/vendors",
     [LLAMA_RAW + f"ui/apps/chat/src/lib/vendors/{f}"
      for f in ("big-integer/LICENSE", "decimal.js/LICENCE.md", "nerdamer-prime/LICENSE")]),
    (HELPER, "BoringSSL", "0.20261105.0", "Apache-2.0 and others", "https://boringssl.googlesource.com/boringssl",
     [f"{GH}google/boringssl/0.20261105.0/LICENSE"]),
    (HELPER, "LLVM OpenMP (Windows)", "in llama.cpp", "Apache-2.0 WITH LLVM-exception", "https://openmp.llvm.org",
     [f"{GH}llvm/llvm-project/llvmorg-22.1.0/openmp/LICENSE.TXT"]),
    (HELPER, "Vulkan-Headers (Windows)", "in llama.cpp", "Apache-2.0 OR MIT",
     "https://github.com/KhronosGroup/Vulkan-Headers",
     [f"{GH}KhronosGroup/Vulkan-Headers/vulkan-sdk-1.4.370.0/LICENSE.md", f"{GH}KhronosGroup/Vulkan-Headers/vulkan-sdk-1.4.370.0/LICENSES/MIT.txt"]),
]

# What the page in llama-server runs, by its package.json: the rest there builds or tests it.
PAGE = "The web page in llama-server"
PAGE_ROOTS = """@codemirror/commands @codemirror/lang-markdown @codemirror/language @codemirror/state
@codemirror/view @internationalized/date @lezer/highlight @lucide/svelte @modelcontextprotocol/sdk
@sveltejs/kit @ggml-org/llama-brand bits-ui clsx dexie dompurify fflate highlight.js mode-watcher pdfjs-dist
pele rehype-highlight rehype-katex rehype-stringify remark remark-breaks remark-gfm remark-html remark-math
remark-rehype svelte svelte-sonner tailwind-merge tailwind-variants tailwindcss tw-animate-css unified
unist-util-visit uuid vaul-svelte""".split()
# Packages that only build the page, though a package above names them.
PAGE_TOOLS = {"vite", "typescript", "@sveltejs/vite-plugin-svelte", "@opentelemetry/api"}

# The MIT licence, for a package that names it but carries no copy; its author goes on top.
MIT = """Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
associated documentation files (the "Software"), to deal in the Software without restriction,
including without limitation the rights to use, copy, modify, merge, publish, distribute,
sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT
NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT
OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."""

RUST, WEB, MAC_HELPER = "Rust packages", "npm packages in the windows", "Swift packages (the Mac's Qwen3-ASR helper)"
LICENCE_FILE = re.compile(r"^(un)?(licen[cs]es?|copying|notices?|copyright|acknowledge?ments)(?![a-z]).*", re.I)


@dataclass
class Part:
    """One thing the apps ship, and the texts that come with it."""
    group: str
    name: str
    version: str
    licence: str
    home: str
    texts: list[str] = field(default_factory=list)

    @property
    def line(self) -> str:
        return f"{self.name} {self.version} | {self.licence} | {self.home}"


# ------------------------------------------------------------------ what is shipped

def crates() -> dict[tuple[str, str], dict]:
    """The packages compiled into the two programs on either OS, by name and version."""
    found = {}
    for target in TARGETS:
        out = subprocess.run(["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target],
                             cwd=ROOT, capture_output=True, text=True, encoding="utf-8")
        if out.returncode != 0:
            sys.exit(f"licenses: cargo metadata failed:\n{out.stderr}")
        meta = json.loads(out.stdout)
        packages = {p["id"]: p for p in meta["packages"]}
        nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
        queue = [i for i, p in packages.items() if p["name"] in SHIPPED]
        seen = set(queue)
        while queue:
            for dep in nodes[queue.pop()]["deps"]:
                if dep["pkg"] not in seen and any(k["kind"] is None for k in dep["dep_kinds"]):
                    seen.add(dep["pkg"])
                    queue.append(dep["pkg"])
        for i in seen - set(meta["workspace_members"]):
            found[packages[i]["name"], packages[i]["version"]] = packages[i]
    return found


def npm() -> list[tuple[str, dict]]:
    """The webviews' own npm packages: package.json's dependencies."""
    packages = json.loads((ROOT / "package-lock.json").read_text(encoding="utf-8"))["packages"]
    return [(key.split("node_modules/")[-1], info) for key, info in packages.items() if key and not info.get("dev")]


def pins() -> list[dict]:
    return json.loads((SWIFT / "Package.resolved").read_text(encoding="utf-8"))["pins"]


def pin_version(pin: dict) -> str:
    return pin["state"].get("version") or pin["state"]["revision"][:8]


def rust_version() -> str:
    return tomllib.loads((ROOT / "rust-toolchain.toml").read_text(encoding="utf-8"))["toolchain"]["channel"]


def expected() -> set[tuple[str, str]]:
    """Every name and version the file must list, less the llama-server page's, which its build pins."""
    names = set(crates()) | {("Rust standard library", rust_version())}
    names |= {(name, info["version"]) for name, info in npm()}
    names |= {(n[1], n[2]) for n in NATIVE}
    return names | {(pin["identity"], pin_version(pin)) for pin in pins()}


def fetched_versions() -> list[str]:
    """`NATIVE` against the versions the fetch scripts name."""
    problems = []
    for script, pattern, ours in [("fetch_native.py", r'^VERSION = "(.+)"', SHERPA),
                                  ("fetch_aec.py", r"webrtc-audio-processing-([\d.]+)\.tar", AEC),
                                  ("fetch_helper.py", r'^BUILD = "(.+)"', LLAMA)]:
        found = re.search(pattern, (ROOT / "tools" / script).read_text(encoding="utf-8"), re.M)
        if not found or found.group(1) != ours:
            problems.append(f"tools/{script} fetches {found and found.group(1)}, NATIVE in tools/licenses.py lists {ours}")
    return problems


# ------------------------------------------------------------------ the texts

def fetch(url: str) -> bytes | None:
    """The bytes at `url`, kept in vendor/licenses/; `None` when there is nothing there."""
    kept = CACHE / hashlib.sha256(url.encode()).hexdigest()[:24]
    if kept.is_file():
        return kept.read_bytes()
    for attempt in range(3):
        try:
            with urllib.request.urlopen(urllib.request.Request(url, headers=UA), timeout=60) as response:
                data = response.read()
            break
        except urllib.error.HTTPError as error:
            if error.code == 404:
                return None
            if attempt == 2:
                sys.exit(f"licenses: {url}: {error}")
        except OSError as error:
            if attempt == 2:
                sys.exit(f"licenses: {url}: {error}")
    CACHE.mkdir(parents=True, exist_ok=True)
    partial = kept.with_suffix(f".{threading.get_ident()}.partial")
    partial.write_bytes(data)
    partial.replace(kept)
    return data


def text(data: bytes) -> str:
    lines = data.decode("utf-8-sig", errors="replace").replace("\r\n", "\n").replace("\f", "\n").split("\n")
    return "\n".join(line.rstrip() for line in lines).strip("\n")


def native_text(source: str) -> str:
    if source.startswith("aec:"):
        path = source.removeprefix("aec:")
        archive = ROOT / "vendor" / "webrtc-aec" / f"webrtc-audio-processing-{AEC}.tar.xz"
        with tarfile.open(archive) as tar:
            return text(tar.extractfile(f"webrtc-audio-processing-{AEC}/{path}").read())
    url, _, where = source.partition("#")
    data = fetch(url)
    if data is None:
        sys.exit(f"licenses: nothing at {url}")
    whole = text(data)
    if where:
        start = whole.rindex(where.removeprefix("from "))
        end = whole.find("*/", start)
        return whole[start:end if end >= 0 else None].strip("\n")
    return whole


def chosen(licence: str, files: dict[str, str]) -> list[str]:
    """The texts to give: the MIT one alone where the package may be used under MIT, and any notice."""
    if re.search(r"\bOR\b|/", licence) and not re.search(r"\bAND\b", licence):
        mit = [name for name in files if re.search(r"mit\b", name, re.I)]
        if mit:
            return [files[n] for n in files if n in mit[:1] or re.match(r"notice|copyright", n, re.I)]
    return list(files.values())


def named(texts) -> str:
    """The licence a package's texts give, where nothing else says it."""
    for body in texts:
        if "Apache License" in body:
            return "Apache-2.0"
        if "Permission is hereby granted, free of charge" in " ".join(body.split()):
            return "MIT"
    return "see its text"


def in_folder(folder: Path) -> dict[str, str]:
    """The licence files at the top of `folder`, and in a `LICENSES` folder there."""
    found = {}
    for path in sorted(folder.iterdir()):
        if path.is_file() and LICENCE_FILE.match(path.name) and path.suffix not in {".rs", ".toml", ".json", ".html"}:
            found[path.name] = text(path.read_bytes())
        elif path.is_dir() and path.name.lower() in {"licenses", "license"}:
            found |= {f"{path.name}/{p.name}": text(p.read_bytes()) for p in sorted(path.iterdir()) if p.is_file()}
    return {name: body for name, body in found.items() if body}


def from_repository(package: dict, folder: Path) -> dict[str, str]:
    """The licence of a package published without one, from its repository at the commit published."""
    info = json.loads((folder / ".cargo_vcs_info.json").read_text(encoding="utf-8"))
    repository = re.match(r"https://github\.com/([^/]+/[^/#]+?)(?:\.git)?(?:/|$)", package["repository"] or "")
    if not repository:
        return {}
    base = f"{GH}{repository.group(1)}/{info['git']['sha1']}/"
    for place in dict.fromkeys([info.get("path_in_vcs", ""), ""]):
        for name in ("LICENSE-MIT", "LICENSE-MIT.txt", "LICENSE", "LICENSE.txt", "LICENSE.md", "COPYING"):
            data = fetch(base + (f"{place}/" if place else "") + name)
            if data:
                return {name: text(data)}
    return {}


def crate_part(package: dict) -> Part:
    folder = Path(package["manifest_path"]).parent
    licence = package["license"] or "see its text"
    files = in_folder(folder) or from_repository(package, folder)
    if not files and licence == "MPL-2.0":  # Its sources name the licence and point to its page.
        files = {"MPL": text(fetch("https://www.mozilla.org/media/MPL/2.0/index.txt") or b"")}
    home = f"https://crates.io/crates/{package['name']}/{package['version']}"
    return Part(RUST, package["name"], package["version"], licence, home, chosen(licence, files))


def webview2_loader() -> str:
    """Microsoft's licence for the WebView2 loader linked into the Windows app (webview2-com-sys)."""
    version = "1.0.4443.33"
    url = f"https://api.nuget.org/v3-flatcontainer/microsoft.web.webview2/{version}/microsoft.web.webview2.{version}.nupkg"
    with zipfile.ZipFile(io.BytesIO(fetch(url))) as package:
        return text(package.read("LICENSE.txt"))


def rust_library() -> Part:
    sysroot = subprocess.run(["rustc", "--print", "sysroot"], cwd=ROOT, capture_output=True, text=True, check=True)
    page = Path(sysroot.stdout.strip()) / "share" / "doc" / "rust" / "COPYRIGHT-library.html"
    body = re.sub(r"<(style|script|head)\b.*?</\1>", "", page.read_text(encoding="utf-8"), flags=re.S)
    body = html.unescape(re.sub(r"<[^>]+>", "", body))
    body = re.sub(r"\n\s*\n\s*\n+", "\n\n", text(body.encode()))
    return Part(RUST, "Rust standard library", rust_version(), "MIT OR Apache-2.0", "https://www.rust-lang.org", [body])


def npm_part(group: str, name: str, info: dict) -> Part:
    """An npm package's texts, from its published archive, checked against the lock file."""
    data = fetch(info["resolved"])
    method, _, digest = info["integrity"].split()[0].partition("-")
    if data is None or base64.b64encode(hashlib.new(method, data).digest()).decode() != digest:
        sys.exit(f"licenses: {name} {info['version']} is not the archive its lock file names")
    files = {}
    with tarfile.open(fileobj=io.BytesIO(data)) as tar:
        for member in tar.getmembers():
            path = member.name.split("/", 1)[-1]
            # At any depth: llama-brand's fonts and marks each have their own terms.
            if member.isfile() and re.match(r"(?:%s|OFL\.txt|BRAND-USAGE\.md)$" % LICENCE_FILE.pattern.lstrip("^"),
                                            path.rpartition("/")[2], re.I) and not path.endswith((".js", ".ts", ".json")):
                files[path] = text(tar.extractfile(member).read())
        manifest = json.loads(tar.extractfile(next(
            m for m in tar.getmembers() if m.name.count("/") == 1 and m.name.endswith("/package.json"))).read())
    licence = info.get("license") or manifest.get("license") or named(files.values())
    if not files:
        author = manifest.get("author") or ""
        author = author.get("name", "") if isinstance(author, dict) else author
        if licence != "MIT":
            sys.exit(f"licenses: {name} {info['version']} is under {licence} and carries no text")
        files["package.json"] = f"The MIT License\n\nCopyright (c) {author or f'the {name} authors'}\n\n{MIT}"
    return Part(group, name, info["version"], str(licence), f"https://www.npmjs.com/package/{name}/v/{info['version']}",
                chosen(str(licence), files))


def page_packages() -> list[tuple[str, dict]]:
    """What the page's packages need, found in its lock file as Node finds them."""
    packages = json.loads(fetch(LLAMA_RAW + "ui/apps/chat/package-lock.json"))["packages"]
    queue, seen = [("", name) for name in PAGE_ROOTS], {}
    while queue:
        user, name = queue.pop()
        while True:
            key = f"{user}/node_modules/{name}".lstrip("/")
            if key in packages or not user:
                break
            user = user.rpartition("/node_modules/")[0] if "/node_modules/" in user else ""
        info = packages.get(key)
        if info is None or key in seen or name in PAGE_TOOLS:
            if info is None and name in PAGE_ROOTS:
                sys.exit(f"licenses: llama-server's page no longer uses {name}")
            continue
        seen[key] = info
        queue += [(key, dep) for dep in info.get("dependencies", {})]
    return sorted({(key.split("node_modules/")[-1], info["version"]): (key.split("node_modules/")[-1], info)
                   for key, info in seen.items() if info.get("resolved", "").startswith("http")}.values(),
                  key=lambda p: (p[0], p[1]["version"]))


def swift_part(pin: dict) -> Part:
    name = pin["location"].rstrip("/").removesuffix(".git").rpartition("/")[2]
    folder = CHECKOUTS / name
    head = subprocess.run(["git", "-C", str(folder), "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip()
    if head != pin["state"]["revision"]:
        sys.exit(f"licenses: {name} is not checked out at Package.resolved's commit; run `make asr-helper`")
    texts = []
    # A package also carries the licences of code copied into its sources.
    for path in sorted(folder.rglob("*"), key=lambda p: (len(p.parts), str(p))):
        inside = path.relative_to(folder).parts
        skipped = {".git", "Tests", "tests", "googletest", "doc", "docs", "Examples", "examples"} & set(inside)
        if path.is_file() and not skipped and LICENCE_FILE.match(path.name) and not path.name.endswith("-reference") \
                and path.suffix.lower() in {"", ".txt", ".md", ".mit"}:
            texts.append(text(path.read_bytes()))
    top = [text(p.read_bytes()) for p in sorted(folder.glob("LICENSE*"))]
    return Part(MAC_HELPER, pin["identity"], pin_version(pin), named(top), pin["location"], texts)


# ------------------------------------------------------------------ the file

INTRO = """THIRD-PARTY LICENCES

Utter is made with the work of others, listed here with their licences. It covers the macOS and
the Windows app; some parts are in only one of them. Utter's own licence is in its repository.

Each part is listed as: name and version | licence | where to get it, its source included. The
licence texts follow the list, each once, under the names of the parts it covers. A part offered
under a choice of licences is used under the MIT one where that is among them. The parts under the
Mozilla Public License 2.0 are used unchanged, and their source is at the address listed.

The Windows app also holds Microsoft's Visual C++ runtime (vcruntime140.dll, msvcp140.dll), carried
under the Visual Studio licence's terms for redistributable files. The speech and language models
Utter downloads are not part of it; each has its own licence, on the page it comes from.

Made by tools/licenses.py; do not edit by hand.
"""


def collect() -> list[Part]:
    missing = [d for d in (CHECKOUTS,) if not d.is_dir()]
    if missing:
        sys.exit("licenses: the Swift packages are not here; run `make asr-helper` first")
    packages = crates()
    with ThreadPoolExecutor(8) as pool:
        parts = [rust_library(), *pool.map(crate_part, [packages[k] for k in sorted(packages)])]
        parts += pool.map(lambda p: npm_part(WEB, *p), npm())
        parts += pool.map(lambda n: Part(*n[:5], [native_text(t) for t in n[5]]), NATIVE)
        parts += pool.map(lambda p: npm_part(PAGE, *p), page_packages())
        parts += pool.map(swift_part, pins())
    for part in parts:
        if part.name == "webview2-com-sys":
            part.texts.append(webview2_loader())
    return parts


def write() -> None:
    problems = fetched_versions()
    if problems:
        sys.exit("licenses: " + "\n  ".join(problems))
    parts = collect()
    bare = [p.line for p in parts if not any(p.texts)]
    if bare:
        sys.exit("licenses: no licence text for\n  " + "\n  ".join(bare))
    groups: dict[str, list[Part]] = {}
    texts: dict[str, tuple[str, list[str]]] = {}
    for part in parts:
        groups.setdefault(part.group, []).append(part)
        for body in part.texts:
            # The same words, however they are wrapped, are given once.
            _, users = texts.setdefault(" ".join(body.split()), (body, []))
            if part.name not in users:
                users.append(part.name)
    out = [INTRO]
    for group, members in groups.items():
        out += [RULE, f"{group}", RULE, "", *(p.line for p in members), ""]
    for body, users in texts.values():
        out += [RULE, "The licence of " + ", ".join(users), RULE, "", body, ""]
    OUT.write_text("\n".join(out), encoding="utf-8", newline="\n")
    print(f"licenses: {len(parts)} parts, {len(texts)} texts, {OUT.stat().st_size / 1e6:.1f} MB in {OUT.name}")


def listed() -> set[tuple[str, str]]:
    """The names and versions in the file's lists, the llama-server page's left out."""
    found, group, before = set(), "", ""
    for line in OUT.read_text(encoding="utf-8").splitlines():
        if line == RULE:
            group = before if before != RULE else group
        elif line.startswith("The licence of "):
            break
        elif group and group != PAGE and line.count(" | ") == 2:
            name = line.split(" | ")[0]
            native = next((n for n in NATIVE if name == f"{n[1]} {n[2]}"), None)
            found.add((native[1], native[2]) if native else tuple(name.rsplit(" ", 1)))
        before = line
    return found


def check() -> None:
    problems = fetched_versions()
    have, want = (listed() if OUT.is_file() else set()), expected()
    problems += [f"{n} {v} is shipped but not listed" for n, v in sorted(want - have)]
    problems += [f"{n} {v} is listed but not shipped" for n, v in sorted(have - want)]
    if problems:
        sys.exit(f"licenses: {OUT.name} is out of date, run `make licenses`:\n  " + "\n  ".join(problems[:40]))
    print(f"licenses: {OUT.name} lists the {len(want)} parts shipped")


if __name__ == "__main__":
    {"write": write, "check": check}.get((sys.argv[1:] or [""])[0], lambda: sys.exit(__doc__))()
