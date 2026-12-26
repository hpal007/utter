# Testing Utter

**Purpose:** how Utter is tested: the JSON fixtures driving `utter-core`, prompt snapshots, exports against their
schemas, audio golden files behind a feature, the app crate's tests, webview tests, and the by-hand pass on
Windows.

| Layer | Where | In `make check` |
|---|---|---|
| Fixture cases | `crates/utter-core/tests/fixtures.rs` | yes |
| Unit tests without a fixture | `#[cfg(test)]` in each crate ([book ch. 11](../vendor/rust/rust-book/src/ch11-00-testing.md)) | yes |
| Prompt snapshots | `crates/utter-core/tests/prompts.rs`, insta | yes |
| Formats | `crates/utter-core/tests/export.rs`, `dictionary_export.rs` | yes |
| Platform and engine logic against fakes | each crate, behind traits ([rust.md](rust.md#workspace-layout)) | yes |
| Audio golden files | `crates/utter-engines/tests/golden.rs`, feature `golden` | no, by hand |
| The app crate | `#[cfg(test)]` in `src-tauri/src/`, and `src-tauri/tests/config_dir.rs` | yes |
| Webviews | `src/**/*.test.ts`, vitest ([frontend.md](frontend.md)) | yes |
| The app on Windows | by hand | no |

## The prompts, formats and fixtures

`crates/utter-core/` holds three folders of data its code and tests read: `prompts/*.txt` (what cleanup
and meeting write-ups send a model), `formats/*.schema.json` (the export files) and `tests/fixtures/*.json`
(cases for its logic). They are edited like any other source.

- **Byte for byte.** `.gitattributes` marks the three folders `-text`, so a CRLF checkout cannot change a byte.
- **Prompts render exactly as written.** `utter-core`'s `build.rs` turns each `prompts/*.txt` into one constant
  (`cleanup-medium.txt` becomes `CLEANUP_MEDIUM`), dropping its one trailing newline; a file without exactly one, or
  with a `\r`, fails the build. Placeholders (`{{terms}}`, `{{text}}`, `{{title}}`) are filled with a plain string
  replace, never a template engine, which might escape, trim or treat `{{` specially.
- **Exports match the schemas exactly**: the same fields, every key present, in the schema's order ([Formats](#formats)).
- **Every fixture function has a check**, listed in `CHECKS` (one list per module under `tests/checks/`); a function
  without one fails the runner ([the fixture runner](#the-fixture-runner)).

Kept out of the fixtures and tested in Rust instead: settings persistence, decoding, the dictionary file,
constants (the bias budget's 40 terms), prompt wording.

## The fixture runner

Files ([README](../../crates/utter-core/tests/fixtures/README.md)): one per type; `about` describes it; every other key is a
function holding a list of `{name, input, expected}`. `input` is the one argument or an object of named arguments;
`expected` is any JSON value (`null` for none). Results compare as canonical sorted-key JSON, so key order never
matters. Two functions are not plain comparisons: in `style-prompt.json`, `baseSystemPrompt`'s `expected` lists prompt
files to join (a name or `{file, leaveOut}`) and `vocabulary`'s is the value that fills `{{terms}}`.

One test reads every file in `crates/utter-core/tests/fixtures/` through a registry of
`(file, function, fn(&Value) -> Value)` (`CHECKS`). It:

1. Runs every case of every registered function and **collects all failures** (file, function, case, expected, got)
   before failing.
2. Fails when a file's function has no check, or `CHECKS` names a function the files no longer have.
3. Prints `fixtures: T functions, C cases`.
4. Allows a custom check for the two `style-prompt.json` functions, which read the prompt files.

Numbers compare by value, because a fixture may write `0` where serde_json writes `0.0`, and `Value`'s `==` differs:

```rust
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q)),
        (Value::Object(x), Value::Object(y)) =>
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w))),
        _ => a == b,
    }
}
```

A new case goes in the file for its type, a new type in a new file. Mac-only logic (`secure-input-state.json`) has
its cases there too.

## Prompt rendering

Byte identity comes from the files and a plain `{{name}}` fill; fixtures prove assembly, snapshots catch any
change.

- `style-prompt.json` (`baseSystemPrompt`, `vocabulary`) and `script-policy.json` must pass first.
- **insta 1.49** ([lib docs](../vendor/storage/insta/insta/src/lib.rs), [README](../vendor/storage/insta/README.md)):
  `assert_snapshot!`, named per case, in `crates/utter-core/tests/snapshots/`, for every prompt the app can send: each
  `baseSystemPrompt` case joined, vocabulary with terms, meeting user message, the downloaded models' system strings.
- Review with `cargo insta review` ([cargo-insta](../vendor/storage/insta/cargo-insta/README.md)). A change is reviewed
  in the commit that changes a prompt file or the code that fills it; at any other time it is a bug.
- `make check` runs with `INSTA_UPDATE=no` (`auto` means `no` only when CI is detected).
- A snapshot records what the Rust code renders; the fixtures, not the snapshots, prove it matches the prompt files.

## Formats

Schemas in `crates/utter-core/formats/` ([README](../../crates/utter-core/formats/README.md)):
[`dataset-record.schema.json`](../../crates/utter-core/formats/dataset-record.schema.json) (`$id` version 1) and
[`dictionary-export.schema.json`](../../crates/utter-core/formats/dictionary-export.schema.json) (version 2).

- A JSON Schema subset checker (`type`, `enum`, `pattern`, `minLength`, `minimum`, `properties`, `required`,
  `additionalProperties: false`, `items`) is `crates/utter-core/tests/support/schema_check.rs`, shared by `utter-core`'s
  `tests/export.rs` and the app's History test through `#[path]`; it reports every problem.
- **Export rows** (`crates/utter-core/tests/export.rs`): pass the schema; every key on every line, nulls included; keys
  in the schema's order (checked in the text); `manifest.csv`'s header in that order; CSV quoting per RFC 4180; the
  README's column table is the schema's words. The writer's checks are in `src-tauri/src/dataset.rs`; a whole History
  round trip, its export validated against the schema, in `src-tauri/src/history.rs`.
- **Dictionary file** (`crates/utter-core/tests/dictionary_export.rs`): an export passes; `required` is exactly what is
  always written; the least allowed file imports; a version 1 file imports; what the schema refuses, the importer refuses.

## Audio golden files

WAV in, transcript out; models are hundreds of MB and the audio is personal, so neither is in the repo.

- `cargo test -p utter-engines --features golden`; models from `UTTER_MODELS`, audio from `UTTER_GOLDEN`; skip with a
  message when unset.
- Public set: the packages' `test_wavs/` ([Nemotron 3.5 export README](../vendor/speech/sherpa-onnx/scripts/nemo/nemotron-3.5-asr-streaming-0.6b/README.md)).
  Personal set: your own clips, kept outside the repo.
  `UTTER_GOLDEN/live-noise/*.wav`: stretches of a meeting's half where nobody spoke, cut on 1.12 s boundaries of the
  recording; the live view must write no line from them.
  `UTTER_GOLDEN/script/english/*.wav` and `script/hindi/*.wav`: meeting turns (each with 0.2 s either side, as a piece
  is read) of English said with an Indian accent and of Hindi; read as stages 4 and 5 read them with Nemotron 3.5, the
  English ones end with no Devanagari and the Hindi ones keep Detect's read.
- `name.wav` (16 kHz mono 16-bit) + `name.txt` (hand-corrected) + optional `name.json` (language, script, notes).
- Assert WER at or below a per-clip threshold, not exact text (CPU ONNX and the Neural Engine differ, so can machines).
  Print clip, WER, real-time factor, model id.
- Pin the model by package name and SHA-256 in the test. Without the assertion, the same harness measures a model's
  real-time factor.

## Meeting write-up golden set

Transcript in, write-up out: whether the meeting prompts still give English notes from Hinglish calls. The model
is a summary model you run, so this is not in `make check`.

- `crates/utter-engines/tests/meeting_notes.rs` with `--features golden`: each meeting in
  `tests/fixtures/hinglish-meetings.json` goes through `summary::write_up` as stage 7 sends it, to the
  OpenAI-compatible URL in `UTTER_SUMMARY_URL`. It skips with a message when the URL is unset.
- Run Gemma 4 E4B as the app does: `vendor/llama-b12774/macos/llama-server` with `helper_launch::arguments`
  (`-c 8192`, `--temp 0`, its drafter) on a port of your own. Don't use the app's helper. For a cloud model, set
  `UTTER_SUMMARY_MODEL` and `UTTER_SUMMARY_KEY`.
- The meetings are synthetic: Hindi in Devanagari and English words written in Devanagari, as Nemotron 3.5 in Detect
  writes them. They also have notes typed in Roman Hinglish, names, lakh and crore, owners, short calls that end in
  goodbyes, one call long enough to be merged, and two in English to catch regressions.
- Each case lists facts as alternatives, found in the title and summary, the action items, or a filled-in note. It
  fails on any Devanagari written, a word it must avoid ("farewell", "in hindi"), no summary, or under 90 % of
  facts found over all cases.
- `UTTER_NOTES_OUT` writes every write-up and its checks as JSON, to read by hand: a wrong owner or number passes
  the word checks. `UTTER_NOTES_FIXTURE` runs your own calls (same shape, kept outside the repo).

## The app crate's tests

Most of `src-tauri`'s logic is in plain functions, tested beside them. `src-tauri/tests/config_dir.rs` checks that the app
and `utter` agree on the folders, through a mock app from `tauri::test` (the `test` feature in dev-dependencies,
**unstable**; [test/mod.rs](../vendor/tauri/tauri/crates/tauri/src/test/mod.rs)). `bindings_are_current` in `lib.rs` fails when
`src/bindings.ts` is not what the commands and events export ([tauri.md](tauri.md#typed-bindings-tauri-specta)).

## Webview tests

vitest 5.1.2 ([stack.md](stack.md); docs not vendored), with no DOM and no mocked backend: what a page makes of Utter's
answers is in a module of its own with a test beside it (`meetings.ts` and `meetings.test.ts`). How a page looks is
checked by eye ([frontend.md](frontend.md#dev-server)).

## make check

The gate before every commit (`tools/check.py`; on Windows `py -3 tools/check.py`):

| Step | Does |
|---|---|
| `vendor` | sherpa-onnx, WebRTC AEC3 and the `llama-server` helper built or fetched into `vendor/` (`tools/fetch_native.py`, `fetch_aec.py`, `fetch_helper.py`). On the Mac the Qwen3-ASR helper is not built: the step makes its folder, which tauri-build needs, and says when it is empty (`make asr-helper` fills it) |
| `fmt`, `clippy` | `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings` |
| `test` | `INSTA_UPDATE=no cargo test --workspace` |
| `core` | `utter-core`'s normal deps (`cargo tree -p utter-core -e normal --depth 1`) within an allow-list; no `#[cfg(target_os` and no `unsafe` (`#![forbid(unsafe_code)]`); prompt constants build from `crates/utter-core/prompts/` |
| `web` | `npm run typecheck` and `npm test` (`tsc --noEmit`, `vitest run`) |
| `docs` | relative links in the Markdown files resolve; each `Cargo.lock` version with a source in `reference/sources.toml` matches its `ref`; one llama.cpp build in `tools/fetch_helper.py`, its docs pin and every `llama-b<n>` path |

Not in it: `--features golden`, `cargo test -- --ignored` (real microphone or window), the Windows hand checks.

## Windows by hand

On a fresh build; note the build and any failures.

- **Build and start:** `make check` passes; the installer installs and starts ([packaging.md](packaging.md)); one copy; `utter status` answers; SmartScreen or antivirus warnings noted.
- **Hold to talk** in Notepad, Word, Chrome/Edge, Teams, WhatsApp desktop, VS Code, Windows Terminal: text lands, overlay never takes focus, clipboard restored.
- **Refusals:** a password field; an app run as administrator. Each says why.
- **Microphones:** built-in, USB headset, Bluetooth (call profile), default changed mid-session, unplugged mid-dictation, off in Settings ▸ Privacy ▸ Microphone: works or says what is wrong.
- **Keyboard:** Hindi (Indic) input method; a non-US layout; the hold key types nothing and opens no menu; the right script arrives.
- **Speech:** one English and one Hinglish clip live; real-time factor and key-up-to-text from the log.
- **Displays:** 125% and 150% scaling, two monitors: the overlay sits where it should.
- **Lifecycle:** sleep and wake; quit while dictating; `llama-server` gone after quit (Task Manager).
- **Paths:** a user name with spaces or non-ASCII: models, logs, History load.
- **Data:** an export from Windows passes the schema check.
- **Meetings:** Teams, browser Meet, WhatsApp: both halves, no echo on "You", speakers split.

The macOS build gets a smoke check: builds, starts, one dictation lands with Accessibility and Input Monitoring granted.

## Pitfalls

- `serde_json::Value` `==` treats `0` and `0.0` as different → compare numbers by value (`same`).
- serde_json's default `Map` sorts keys and hides an export order bug → `preserve_order` or check the text.
- CRLF on Windows changes snapshots, fixtures and prompts → the prompts, formats and fixtures folders and `*.snap` are `-text` in `.gitattributes` (whether insta normalises line endings is unverified).
- Paths from the current directory break in editors → build them from `env!("CARGO_MANIFEST_DIR")`.
- Reading the clock or local time zone in a tested function → take times as arguments; fixtures pass `"now": 64.5` and UTC ISO dates.
- A golden run with `UTTER_MODELS` unset passes by skipping → read the output, not only the exit code.
- `tauri::test` is unstable → keep command tests few and thin.
- `#[cfg(target_os = "windows")]` tests do not run on the Mac → a green Mac run says nothing about them.

## Read more

[Fixtures README](../../crates/utter-core/tests/fixtures/README.md), [Formats README](../../crates/utter-core/formats/README.md).
[Test organization](../vendor/rust/rust-book/src/ch11-03-test-organization.md),
[Tokio testing](../vendor/rust/tokio-docs/content/tokio/topics/testing.md), [Tauri tests](../vendor/tauri/tauri-docs/src/content/docs/develop/Tests/index.mdx);
[rust.md](rust.md), [stack.md](stack.md).
