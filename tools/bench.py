#!/usr/bin/env python3
"""Replay saved dictations and meetings through this checkout's speech pipeline and compare.

    bench.py dictations <data dir> <model dir> [--limit N] [--language auto|en] [--out DIR]
    bench.py meeting <data dir> <meeting id> <model dir> [--minutes N] [--out DIR]
    bench.py compare <run before> <run after> [--pairs N]
    bench.py edits <data dir> [--since DATE]

<data dir> is an app data folder or a copy of one: `history.sqlite` (or any `*.sqlite`),
`history-audio/`, `meetings/`, and `dictionary.json` when there is one. Nothing in it is written.
The audio and the text stay on this computer: the reports go to `--out` (default
~/utter-bench/runs/), never into the repo.

- dictations: each dictation's recording through `replay` (the app's 20 ms pieces and silent
  tail), against the raw words History kept. Says how many changed and how, how often the
  dictionary's words come out, and the time left after the key comes up.
- meeting: each turn of a recorded meeting through `turns` (the after-call read, up to its
  `--minutes`). Counts the dictionary's words, the invitees' names, stray words in other
  languages, and lines of yours that repeat the far side within 1.5 s (leaked echo). The record's
  own text is not the baseline: it went through the later stages (read again as English, written
  in Roman letters), which the replay does not run.
- compare: two meeting runs, before and after a change, turn by turn: how many changed, the
  counts side by side, and blind A/B pairs to judge (the key in a separate file).
- edits: what History's correction watch measured: words the person replaced or added per 100
  delivered, by app, before and since `--since`. Deletions are left out: a send or a cut read
  looks like one. Terminals are listed but left out of the total: the read of a terminal is its
  redrawn screen, so most of its "edits" are not the person's.

Without a reference transcript these compare two versions of Utter, not Utter against the truth:
a changed word may be better or worse, which the A/B pairs are for. Where `<id>.ref.txt` (a
dictation) or `<meeting id>.ref.jsonl` (`{"i": turn, "text": ...}` lines) sits in the data
folder, the word error rate against it is printed too. Standard library only.
"""

from __future__ import annotations

import argparse
import datetime
import json
import random
import re
import sqlite3
import subprocess
import sys
import tempfile
import unicodedata
from difflib import SequenceMatcher
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RUNS = Path.home() / "utter-bench" / "runs"
ECHO_WINDOW_S = 1.5
ECHO_MIN_WORDS = 3


def words(text: str) -> list[str]:
    """Lowercased words without punctuation, in any script."""
    text = unicodedata.normalize("NFC", text or "").lower()
    return [w for w in re.findall(r"[\w']+", text) if w.strip("'")]


def errors(reference: list[str], output: list[str]) -> int:
    """Word-level edit distance."""
    previous = list(range(len(output) + 1))
    for i, r in enumerate(reference, 1):
        row = [i] + [0] * len(output)
        for j, o in enumerate(output, 1):
            row[j] = min(previous[j - 1] + (r != o), previous[j] + 1, row[j - 1] + 1)
        previous = row
    return previous[-1]


def database(data: Path) -> Path:
    named = data / "history.sqlite"
    if named.is_file():
        return named
    found = sorted(data.glob("*.sqlite"))
    if not found:
        sys.exit(f"no History database in {data}")
    return found[0]


def connect(path: Path) -> sqlite3.Connection:
    return sqlite3.connect(f"file:{path}?mode=ro", uri=True)


def dictionary_terms(data: Path) -> list[str]:
    """The written forms in `dictionary.json`, however its entries are shaped."""
    path = data / "dictionary.json"
    if not path.is_file():
        return []
    terms: set[str] = set()

    def walk(value: object) -> None:
        if isinstance(value, dict):
            for key in ("word", "written", "write", "term"):
                if isinstance(value.get(key), str):
                    terms.add(value[key])
            for inner in value.values():
                walk(inner)
        elif isinstance(value, list):
            for inner in value:
                walk(inner)

    walk(json.loads(path.read_text()))
    return sorted(t for t in terms if t.strip())


def hits(terms: list[str], text: str) -> int:
    said = " " + " ".join(words(text)) + " "
    return sum(said.count(" " + " ".join(words(t)) + " ") for t in terms if words(t))


def cargo_example(name: str, *args: str, env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
    """An example of utter-engines; `env` adds variables (the Words as `HOTWORDS`)."""
    import os

    command = ["cargo", "run", "--quiet", "--release", "-p", "utter-engines", "--example", name, "--", *args]
    return subprocess.run(command, cwd=ROOT, capture_output=True, text=True, check=False, env={**os.environ, **(env or {})})


def model_args(model: Path) -> list[str]:
    whole = {"tinyasr-utter": "tinyasr", "cohere-nano": "whole"}
    chunk = whole.get(model.name, "1120")
    return [str(model), chunk, "4"]


def out_dir(given: str | None, label: str) -> Path:
    stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    folder = Path(given) if given else RUNS / f"{stamp}-{label}"
    folder.mkdir(parents=True, exist_ok=True)
    return folder


def dictations(args: argparse.Namespace) -> None:
    data = Path(args.data).expanduser()
    rows = connect(database(data)).execute(
        "select id, raw_transcript, audio_file from dictations "
        "where audio_file is not null and raw_transcript is not null order by recorded_ms desc"
    ).fetchall()
    audio = data / "history-audio"
    rows = [(i, raw, audio / Path(f).name) for i, raw, f in rows if (audio / Path(f).name).is_file()]
    rows = rows[: args.limit]
    if not rows:
        sys.exit("no dictation has both its recording and its words")
    terms = dictionary_terms(data)
    with tempfile.TemporaryDirectory() as staging:
        staged = []
        for ident, _, wav in rows:
            link = Path(staging) / f"{ident}.wav"
            link.symlink_to(wav)
            staged.append(str(link))
        result = cargo_example(
            "replay", *model_args(Path(args.model).expanduser()), *staged,
            env={"LANGUAGE": args.language, "HOTWORDS": ",".join(terms)},
        )
    if result.returncode != 0:
        sys.exit(result.stderr[-2000:])
    new: dict[str, str] = {}
    ends: dict[str, float] = {}
    current = None
    for line in result.stdout.splitlines():
        if line and not line.startswith(" ") and not line.startswith("\n"):
            current = line.strip()
        elif current and line.startswith("  got: "):
            new[current] = line[len("  got: "):]
        elif current and line.startswith("  end: "):
            ends[current] = float(line.split()[1])
    folder = out_dir(args.out, "dictations")
    changed = total = differ = old_hits = new_hits = scored = ref_errors = ref_words = 0
    lines = []
    for ident, raw, _ in rows:
        got = new.get(ident, "")
        a, b = words(raw), words(got)
        total += len(a)
        d = errors(a, b)
        differ += d
        changed += d > 0
        old_hits += hits(terms, raw)
        new_hits += hits(terms, got)
        reference = data / f"{ident}.ref.txt"
        if reference.is_file():
            r = words(reference.read_text())
            scored += 1
            ref_errors += errors(r, b)
            ref_words += len(r)
        if d:
            lines.append(f"- `{ident}`\n  - before: {raw}\n  - now: {got}")
    end = sorted(ends.values())
    summary = [
        f"# Dictations replayed: {len(rows)}",
        "",
        f"- Model: `{args.model}`, language `{args.language}`",
        f"- Changed: {changed} of {len(rows)} ({changed / len(rows):.0%}); "
        f"{100 * differ / max(total, 1):.1f} words different per 100 before",
        f"- Dictionary words heard ({len(terms)} terms): before {old_hits}, now {new_hits}",
        f"- Time left after the key comes up: median {end[len(end) // 2] if end else 0:.0f} ms, "
        f"longest {end[-1] if end else 0:.0f} ms",
    ]
    if scored:
        summary.append(f"- Against {scored} references: word error rate {100 * ref_errors / max(ref_words, 1):.1f}%")
    (folder / "dictations.md").write_text("\n".join(summary + ["", "## Changed", "", *lines]) + "\n")
    print("\n".join(summary))
    print(f"\nreport: {folder / 'dictations.md'}")


def echo_lines(turns: list[dict], key: str) -> int:
    """Your lines whose words repeat the far side's within the window: echo that leaked in."""
    theirs = [t for t in turns if t["track"] != "you"]
    count = 0
    for mine in (t for t in turns if t["track"] == "you"):
        mw = words(mine.get(key) or "")
        if len(mw) < ECHO_MIN_WORDS:
            continue
        for other in theirs:
            if other["end"] < mine["start"] - ECHO_WINDOW_S or other["start"] > mine["end"] + ECHO_WINDOW_S:
                continue
            match = SequenceMatcher(None, mw, words(other.get(key) or "")).find_longest_match()
            if match.size >= ECHO_MIN_WORDS:
                count += 1
                break
    return count


def meeting(args: argparse.Namespace) -> None:
    data = Path(args.data).expanduser()
    found = sorted((data / "meetings").glob(f"*{args.id}*.meeting.json"))
    if not found:
        sys.exit(f"no meeting {args.id} in {data / 'meetings'}")
    record_path = found[0]
    record = json.loads(record_path.read_text())
    limit = [str(args.minutes)] if args.minutes else []
    result = cargo_example("turns", *model_args(Path(args.model).expanduser()), str(record_path), *limit,
                           env={"HOTWORDS": ",".join(dictionary_terms(data))})
    if result.returncode != 0:
        sys.exit(result.stderr[-2000:])
    turns = [json.loads(line) for line in result.stdout.splitlines() if line.startswith("{")]
    terms = dictionary_terms(data)
    invited = [i.get("name", "") for i in record.get("invited", []) if isinstance(i, dict)]
    names = [part for name in invited for part in name.split() if len(part) > 2]
    folder = out_dir(args.out, f"meeting-{args.id}")
    counts = measure(turns, terms, names)
    run = {"id": args.id, "title": record.get("title", ""), "model": args.model, "minutes": args.minutes,
           "terms": terms, "names": names, "counts": counts}
    (folder / "run.json").write_text(json.dumps(run, ensure_ascii=False, indent=1))
    (folder / "turns.jsonl").write_text("".join(json.dumps(t, ensure_ascii=False) + "\n" for t in turns))
    reference = data / "meetings" / f"{args.id}.ref.jsonl"
    lines = [f"# Meeting {args.id}: {record.get('title', '')}", "", *describe(counts)]
    if reference.is_file():
        refs = {r["i"]: r["text"] for r in map(json.loads, reference.read_text().splitlines()) if r}
        scored = [t for t in turns if t["i"] in refs]
        ref_words = sum(len(words(refs[t["i"]])) for t in scored)
        e = sum(errors(words(refs[t["i"]]), words(t["new"])) for t in scored)
        lines.append(f"- Against {len(scored)} reference turns: word error rate {100 * e / max(ref_words, 1):.1f}%")
    (folder / "summary.md").write_text("\n".join(lines) + "\n")
    print("\n".join(lines))
    print(f"\nrun: {folder}")


STRAY = re.compile(r"[^\x00-\x7f\u0900-\u097f\u2018-\u201d\u20b9]")
SPANISH = {"está", "entonces", "vamos", "nivel", "pero", "muy", "también", "bueno", "sí"}


def measure(turns: list[dict], terms: list[str], names: list[str]) -> dict:
    text = [t["new"] for t in turns]
    return {
        "turns": len(turns),
        "words": sum(len(words(x)) for x in text),
        "seconds": round(sum(t["ms"] for t in turns) / 1000),
        "dictionary": sum(hits(terms, x) for x in text),
        "names": sum(hits(names, x) for x in text),
        "strays": sum(1 for x in text if STRAY.search(x) or SPANISH & set(words(x))),
        "echo": echo_lines(turns, "new"),
    }


def describe(c: dict) -> list[str]:
    return [
        f"- {c['turns']} turns, {c['words']} words, read in {c['seconds']} s",
        f"- Dictionary words heard: {c['dictionary']}; invitees' names heard: {c['names']}",
        f"- Turns with stray letters or Spanish words: {c['strays']}",
        f"- Your lines repeating the far side within {ECHO_WINDOW_S} s: {c['echo']}",
    ]


def compare(args: argparse.Namespace) -> None:
    before, after = Path(args.before).expanduser(), Path(args.after).expanduser()
    load = lambda run: {t["i"]: t for t in map(json.loads, (run / "turns.jsonl").read_text().splitlines())}
    a, b = load(before), load(after)
    ra, rb = (json.loads((r / "run.json").read_text()) for r in (before, after))
    shared = sorted(set(a) & set(b))
    changed = [i for i in shared if words(a[i]["new"]) != words(b[i]["new"])]
    differ = sum(errors(words(a[i]["new"]), words(b[i]["new"])) for i in shared)
    total = sum(len(words(a[i]["new"])) for i in shared)
    lines = [f"# {ra['id']}: before `{before.name}`, after `{after.name}`", "",
             f"- {len(shared)} turns; {len(changed)} changed, {100 * differ / max(total, 1):.1f} words different per 100", "",
             "| | before | after |", "|---|---|---|"]
    for key in ("words", "seconds", "dictionary", "names", "strays", "echo"):
        lines.append(f"| {key} | {ra['counts'][key]} | {rb['counts'][key]} |")
    pick = [i for i in changed if a[i]["end"] - a[i]["start"] >= 1.0]
    random.Random(str(after)).shuffle(pick)
    pick = sorted(pick[: args.pairs])
    pairs, key_lines = [], []
    for n, i in enumerate(pick, 1):
        flip = random.Random(f"{after}-{i}").random() < 0.5
        first, second = (b[i]["new"], a[i]["new"]) if flip else (a[i]["new"], b[i]["new"])
        t = a[i]
        at = f"{int(t['start'] // 60)}:{int(t['start'] % 60):02d}"
        pairs.append(f"{n}. **{at}** ({t['track']}, {t['end'] - t['start']:.1f} s)\n   - A: {first}\n   - B: {second}\n   - closer: ")
        key_lines.append(f"{n}\tturn {i}\tA={'after' if flip else 'before'}")
    (after / "compare.md").write_text("\n".join(lines) + "\n")
    (after / "pairs.md").write_text(f"# Which is closer to what was said? Meeting {ra['id']}\n\nWrite A, B or same after each.\n\n" + "\n".join(pairs) + "\n")
    (after / "pairs-key.tsv").write_text("\n".join(key_lines) + "\n")
    print("\n".join(lines))
    print(f"\npairs: {after / 'pairs.md'}")


TERMINALS = {"Terminal", "Ghostty", "iTerm2", "iTerm", "Warp", "WezTerm", "kitty", "Alacritty", "Windows Terminal"}


def edits(args: argparse.Namespace) -> None:
    data = Path(args.data).expanduser()
    query = "select edit_vector, coalesce(app, '?'), recorded_ms from dictations where edit_vector is not null"
    rows = connect(database(data)).execute(query).fetchall()
    since = int(datetime.datetime.fromisoformat(args.since).timestamp() * 1000) if args.since else None
    groups = {"before": {}, "since": {}} if since else {"all": {}}
    for vector, app, recorded in rows:
        counts = {k: int(v) for k, v in re.findall(r"([msdi])(\d+)", vector)}
        delivered = counts.get("m", 0) + counts.get("s", 0) + counts.get("d", 0)
        if delivered == 0:
            continue
        group = groups["all"] if not since else groups["since" if recorded >= since else "before"]
        entry = group.setdefault(app.strip("\u200e"), [0, 0, 0])
        entry[0] += 1
        entry[1] += counts.get("s", 0) + counts.get("i", 0)
        entry[2] += delivered
    for name, by_app in groups.items():
        kept = {app: v for app, v in by_app.items() if app not in TERMINALS}
        total = [sum(v[i] for v in kept.values()) for i in range(3)]
        label = {"all": "", "before": f"before {args.since}: ", "since": f"since {args.since}: "}[name]
        print(f"{label}{total[0]} dictations watched: {100 * total[1] / max(total[2], 1):.1f} words replaced or added per 100 delivered (terminals left out)")
        for app, (n, fixed, delivered) in sorted(by_app.items(), key=lambda kv: -kv[1][0]):
            note = "  (a terminal redraws its screen: not a reliable count)" if app in TERMINALS else ""
            print(f"  {app}: {n} dictations, {100 * fixed / max(delivered, 1):.1f} per 100{note}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    d = sub.add_parser("dictations")
    d.add_argument("data")
    d.add_argument("model")
    d.add_argument("--limit", type=int, default=100)
    d.add_argument("--language", default="auto")
    d.add_argument("--out")
    d.set_defaults(run=dictations)
    m = sub.add_parser("meeting")
    m.add_argument("data")
    m.add_argument("id")
    m.add_argument("model")
    m.add_argument("--minutes", type=float, default=0, help="only the turns of the first minutes")
    m.add_argument("--out")
    m.set_defaults(run=meeting)
    c = sub.add_parser("compare")
    c.add_argument("before")
    c.add_argument("after")
    c.add_argument("--pairs", type=int, default=40)
    c.set_defaults(run=compare)
    e = sub.add_parser("edits")
    e.add_argument("data")
    e.add_argument("--since", help="a date or time (2026-11-03T21:30); counts before and since it apart")
    e.set_defaults(run=edits)
    args = parser.parse_args()
    args.run(args)


if __name__ == "__main__":
    main()
