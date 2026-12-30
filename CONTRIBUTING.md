# Contributing to Utter

Utter is a personal learning project by one person, open so others can learn from it. Questions, fixes
and reports are welcome.

It is a dictation and meeting app for macOS and Windows, built in Rust and Tauri 2. It runs
in the background with a dictation overlay and a menu bar icon: hold a key, speak, and the
words land in the focused field, optionally cleaned up by a local or cloud model. It also
records calls and writes them up with speakers and a summary. Speech recognition runs on the
computer. A window shows the dictations, the meetings and the settings; the `utter` command does
the same from a terminal, and the settings are kept in `settings.toml`.

macOS is the main platform. The Windows modules build from the same workspace, and CI builds
the Windows installer at every push to `main`, installs it on a Windows runner and runs the gate there;
dictation and meetings on Windows are still tried by hand. Changes there are welcome: say what
you were able to run.

Build steps are in the [README](README.md).

## Reporting a problem

Open an [issue](https://github.com/hpal007/utter/issues) with what you did, what happened, and
what `utter --version` and `utter doctor` print. Leave out anything private: `utter history` and
`utter meeting show` print your own words.

## Sending a change

For anything larger than a fix, open an issue first. Work on a branch of your fork, run
`make check`, and say in the pull request which systems you tried it on.

## Before writing code

1. Read [`reference/README.md`](reference/README.md), then the guide for the area you are
   changing (`reference/guides/`).
2. Run `make docs` once, so `reference/vendor/` holds every library's docs and source at the
   pinned version.
3. Look up every API you call in `reference/vendor/` (`rg`). cpal, rubato, reqwest, keyring
   and Tauri have all changed APIs that older examples still show. If the pinned docs and a
   guide disagree, the pinned docs win; fix the guide in the same change.

## Layout

- `crates/utter-core/`: the app's logic in pure Rust: text handling, prompts
  (`prompts/*.txt`), dictionary, history, meetings, models, shortcuts. `formats/` holds the
  JSON schemas of its exports; `tests/fixtures/` holds cases checked by `tests/fixtures.rs`.
- `crates/utter-platform/`: the OS edges (audio capture, hotkeys, text delivery, focused-field
  context, permissions, calendar, power), one module per job with a `macos` and a `windows`
  implementation.
- `crates/utter-engines/`: everything that loads a model, runs a helper process or makes an
  HTTP request: speech recognition, echo cancelling, voice activity, speaker diarization, the
  local cleanup helper (`llama-server`) and cloud providers.
- `crates/utter-common/`: what the app and `utter` share: settings and `settings.toml`,
  the speech model to suggest, the app's folders, the socket protocol.
- `crates/utter-cli/`: the `utter` command.
- `src-tauri/`: the Tauri app that ties the crates together.
- `src/`: the webviews, in plain TypeScript: `circle/` (what shows while Utter
  records), `banner/` (its messages and questions), `overlay/` (what every page shares), `main/` (the
  window and the debug window, which talk to the app through the socket's own requests) and
  `note/` (the day note's pop-up).
- `native/`: the patch applied to sherpa-onnx, the C++ shim over WebRTC's echo canceller
  (`webrtc-aec/`), and the Swift helper that runs Qwen3-ASR on the Mac (`asr-helper/`).
- `tools/`: `check.py` (the gate), `checks.py` (core purity and docs checks),
  `fetch_native.py`, `fetch_aec.py` and `fetch_helper.py` (the native builds and the
  `llama-server` helper in `vendor/`), `fetch_docs.py` (pinned docs), `cross_check.py`
  (clippy for the other OS), `licenses.py` (`THIRD-PARTY-LICENSES.txt`, which both apps ship),
  `bench.py` (replays saved dictations and meetings to compare runs), `windows_smoke.ps1` (the Windows
  installer walked through in CI).

## Build and check

```bash
npm ci         # once
make check     # the gate before every commit
make dev       # the app with live reload
make app       # a signed "Utter Dev" bundle, for anything that needs permissions
```

On Windows, `py -3 tools/check.py` runs the gate and `npm run tauri dev` the app. The gate runs
`cargo fmt --check`, clippy with warnings as errors, the tests (fixtures included), the
`utter-core` purity check, the webviews' type check and tests, and the docs check: relative
links resolve, every dependency's locked version matches its pinned docs, the `llama-server`
build is named the same everywhere. Last, it checks that
`THIRD-PARTY-LICENSES.txt` lists what is shipped.

On Linux, which cannot build the app: `cargo test -p utter-core -p utter-common -p utter-cli`,
`python3 tools/cross_check.py macos` (type-checks and lints the macOS modules) and
`python3 tools/check.py docs`.

## Rules

- **`utter-core` is pure Rust:** no OS calls, no Tauri, no network, no audio devices.
  `tools/checks.py core` enforces it.
- **OS code lives behind traits** in `utter-platform`, one `#[cfg(target_os)]` module per OS.
- **A prompt reaches the model byte for byte** as its file in `crates/utter-core/prompts/`
  has it; a change to one is reviewed in its snapshots. Exports match their schemas in
  `crates/utter-core/formats/` exactly, and a format change bumps its version.
- **Only the models the user picks run.** No hidden defaults or silent fallbacks: Utter may
  say which speech model suits the computer, but never picks or changes one on its own. A model
  problem is fixed in the model, not by a second model and filters around it.
- **Absent beats ragged:** a half-working path is removed, not patched.
- Every `unsafe` block has a `// SAFETY:` comment; OS handles are wrapped in types that release
  them on `Drop`.
- No allocation, locking, logging or I/O inside audio callbacks.
- **Dependencies are pinned** at their newest stable release in `Cargo.toml` and
  `package.json`, with the lock files committed. A version change updates
  `reference/sources.toml` and `reference/guides/stack.md` in the same commit
  (`make docs-pin docs`), and rewrites `THIRD-PARTY-LICENSES.txt` (`make licenses`, on a Mac).

## Comments, names and history

- A comment says what the thing it sits on does and, when that is not obvious, why: briefly,
  in place. Every file starts with a line or two on what it is for.
- Names explain themselves; rename an internal name rather than lean on a comment to explain
  it. Names users or saved files see (settings keys, protocol messages, CLI commands, file
  names) do not change.
- Commit messages carry the history. Code and docs describe the present.
- Plain English in comments, docs and UI text.
