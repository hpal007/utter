# Cleanup and other text models

**Purpose:** how Utter runs every text job after recognition (cleanup, the
Cursor Context line, a meeting's title and summary): the `llama-server` helper, cloud and self-hosted
OpenAI-compatible providers, API keys, and prompts that reach the model byte for byte as the prompt files have
them. Speech is in [speech.md](speech.md); bundling and signing the sidecar in [packaging.md](packaging.md). Facts were
checked against the vendored source or the GitHub release API on 2026-10-12; anything not checked says **unverified**.

## Pinned versions

| Part | Version | Local source |
|---|---|---|
| llama.cpp `llama-server` | `b12774`, v1.1.0 (commit 1715275) | [tools/server/README.md](../vendor/speech/llama-cpp/tools/server/README.md) |
| `reqwest` | 0.13.6 | [reqwest](../vendor/storage/reqwest/), [CHANGELOG](../vendor/storage/reqwest/CHANGELOG.md) |
| `keyring` | 4.2.0 | [keyring-rs](../vendor/storage/keyring-rs/) |
| `tauri-plugin-shell` | 2.5.0 (vendored from `v2`) | [plugins/shell](../vendor/tauri/tauri-plugins/plugins/shell/src/) |
| Prompts | `prompts/*.txt` in `utter-core` | [crates/utter-core/prompts](../../crates/utter-core/prompts/) |

## The helper and the requests

```text
llama-server -m <model.gguf> --alias <model id> --host 127.0.0.1 --port 0
  -c 4096 (8192 meetings) -ngl 99 -np 1 --no-webui
  --jinja --chat-template-kwargs {"enable_thinking":false} --temp 0
  [--spec-type draft-mtp --spec-draft-model <drafter.gguf>]   (meetings, and cleanup on Gemma)
  [--spec-type ngram-simple --spec-ngram-simple-size-n 3 --spec-ngram-simple-size-m 16]   (cleanup with no drafter)
  [--swa-full]   (cleanup on Gemma)
```

- Instances: cleanup (`cleanup_model`: a model `models.json` in `hpal007/utter-dictation-cleanup-GGUF` lists
  (no model is named in the code), today the Utter fine-tune on Qwen3-1.7B, Q6_K 1.42 GB, and on Gemma 4 E2B, Q6_K 3.26 GB + 98 MB MTP drafter
  from `ggml-org/gemma-4-E2B-it-GGUF`; or a GGUF file of one's own; S1-mini
  `superwhisper/s1-mini-GGUF` Q4_K_M 484 MB has its prompt contract in code but is not offered) and meetings (Gemma 4 E4B
  `ggml-org/gemma-4-E4B-it-GGUF` Q4_0 4.59 GB + 60 MB MTP drafter). Fine-tunes never
  write summaries.
- Routing: a meeting write-up has no fallback; cleanup's ladder ends in the raw transcript and nothing goes to the
  cloud without a key.
- Lifecycle: started with `--port 0`, so it binds a free port itself, and found by asking the OS which port its pid
  listens on (`utter_engines::helper::port`), so no other process can answer for it; ready on `/health` 200 polled every 100 ms, give
  up at 30 s / 90 s; cleanup starts at launch and when a change makes it the first choice, else on hotkey-down,
  and a ready one writes one token at launch and every hotkey-down so it is warm by key up;
  meetings start for a summary; idle stop none for cleanup's first choice, 600 s for a second choice, 60 s
  for meetings; reload a model rebuilt in place; SIGTERM, 1 s, SIGKILL, pid file reaped at launch only if its
  executable is ours.
- Requests: `temperature: 0`; helper `max_tokens` = 1.3 × estimated tokens + 32, input ceiling 1,000 tokens;
  cloud `reasoning_effort` / `include_reasoning` / `<think>` stripping per listed model, bearer only with a key, no
  `max_tokens`. `finish_reason == "length"` or an empty reply fails the attempt.
- A 429 cooldown (daily quota, `retry-after`, `x-ratelimit-reset-tokens`, else 60 s; Groq durations like `1h30m`) is
  not built. Timeouts: cleanup 12 s + 0.15 s a word, ≤ 90 s; 20 s Cursor Context; 120 s meetings;
  10 s key check on `GET <base>/models`. No HTTP retry; a network-failed dictation retries up to three times later.

## What Utter does

- The on-device path sends the model's training system prompt (`utter_core::models::cleanup_model`) and the bare
  transcript (S1: its control line), not the composed prompt. Which prompt is the entry's `prompt`: `utter`, v3.1's
  1,929-character rulebook, `utter-v4`, its 103-character first line alone, `utter-v4-rules`, the
  2,639-byte rulebook the v4-rules models were trained under, or `utter-v6-rules`, the same rulebook with a clearer
  paragraph rule and a bracket rule, 3,204 bytes, for the v5 Gemma model. A fine-tune treats its prompt as a trigger, so
  each model gets the prompt it was trained on; v5 Gemma is the measured exception (trained under `utter-v4-rules`, it
  splits long dictations better under `utter-v6-rules`). A file of one's own gets v3.1's. The style prompt, script rule
  and `Prompts/*.txt` are for general models (cloud), not this path.
- The downloaded models: `utter_core::models::cleanup_catalog` reads `models.json`;
  `utter_engines::cleanup_model` fetches it at launch into `models/cleanup-models.json` and downloads an entry's file at
  its commit with `models::download_file`, then its drafter. `cleanup_model = "utter-dictation-cleanup"` runs the
  recommended entry, an entry's id runs that one, and History labels it `local:<id>`; a path runs that file under
  `file:<path>`. An id an entry `replaces` is renamed in Settings at launch.
- A model not published: added in Settings → Models (Add model…): a `.gguf` file picked, hashed and copied into the
  models folder, with its name, runtime, prompt and optional drafter, kept in settings.toml as `[[cleanup_models]]`
  (`AddedModel`; not a key `utter config` takes). Listed after the published ones (`Catalog::with_added`); it is only
  ever a copy (pull brings in a copy, never downloads) and never recommended. Edit changes all but its file; Delete
  takes it out of Utter, its file too or kept. Reload fetches `models.json` again and brings in copies, as launch does.
- Runtimes (`runtime` in an entry): `qwen` guesses ahead from the transcript; `gemma` with its drafter and
  `--swa-full`; `lfm3` with `--swa-full` and `--repeat-penalty 1.0`, no guessing ahead.
- A copy already on this computer: `cleanup_model::copy_among` hashes, once, each GGUF file at an entry's size
  in the models folder, another Utter's and the file `cleanup_model` names, remembering the SHA-256 in
  `models/checked-copies.txt` by path, size and modified time; a match in the models folder is renamed (also at
  launch), one elsewhere is copied in (a clone on APFS), and its drafter from beside it when it is there.
- Helper: `tools/fetch_helper.py` → `vendor/llama-b12774/<os>/` → bundle resources `helpers/llama/`, signed by `make app`;
  `utter_engines::helper` owns the process; `utter_engines::cleanup` sends one request; `src-tauri/src/cleanup.rs` wires
  the prewarm (at launch, on a change of Settings and on key down, with its one-token warm-up), the budget, the checks, the second choice the person names under "If it can't"
  (`utter_core::models::engine_policy`; only the one the person names, and only when the first cannot clean) and the words-as-heard end.
- A cloud model's prompt is the built-in one (`cleanup_request::system_prompt`, byte-identical to the prompt files),
  with the script Hindi words is set to.
- `UTTER_CLEANUP_MODEL=<gguf> cargo test -p utter-engines --test cleanup -- --nocapture` runs the helper end to end;
  `UTTER_CLEANUP_PROMPT=utter-v4` sends v4's prompt.
- Cloud: `utter_core::providers` (the presets and address rules), `utter_core::style::cleanup_request`
  (composed prompt, `cleanupUserMessage`), `utter_core::models::cloud_model` (per-model knobs, `<think>` stripping),
  `utter_engines::cleanup::clean_cloud` and `list_models`, `utter_platform::secrets` (the key, filed under the
  provider's address). `src-tauri/src/cleanup.rs` chooses the path from Settings.
- Clean-ahead: `src-tauri/src/clean_ahead.rs` cleans a dictation's pieces of 12+ words on its
  own thread while it is spoken, through the same `Cleanup::run`; `utter_core::dictation::clean_ahead` and
  `dictation_pieces` decide the pieces, find them at key up and join them. On the helper, a piece still in flight at
  key up is waited for.

## Decisions

- **Same helper build and flags on both OSes** (`b12774`), so both give the same output. **Windows uses the Vulkan
  build** (discrete and integrated GPUs, no CUDA install), CPU build as the alternative. Fetched and hashed in a build
  step (`tools/fetch_helper.py`), never at run time.
- **Utter owns the `llama-server` process**, spawned from Rust, not from the webview or the shell plugin: the plugin
  neither kills Rust-spawned children nor survives a crash (pitfalls).
- **Windows: a Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`**, handle held for the app's life, so the kernel kills
  the helper when the app dies (the Job Object pages are **not vendored**). Normal quit uses `TerminateProcess`.
  **macOS:** SIGTERM, then SIGKILL, on quit, plus the pid-file reap checking `libc::proc_pidpath`. Both: a generation
  counter kills a launch that finishes after a stop.
- **Proposed, not built:** a random per-launch key via `--api-key-file` (not `--api-key`, which
  shows in the process list), `Authorization: Bearer`, and `--cors-origins localhost`.
- **No constrained output**: a schema changes what the model writes, so it is a prompt change.
- **One `reqwest::Client` per destination** (cloud, loopback helper) with per-request timeouts and **no retry policy**:
  the cleanup ladder is the retry and must stay visible in History; reqwest has no response cache, so "no cache" holds.
- **Keys in the OS store via `keyring`**, never in `settings.toml`.
- **No Apple model on Windows**: the default meeting write-up runs at the person's
  cloud provider, on both OSes; without one they say so and run nothing.

## llama-server at b12774 (v1.1.0)

| Flag | At b12774 |
|---|---|
| `--host` / `--port` | default `127.0.0.1` / `9931` (8080 before v0.7.0); several hosts comma-separated; a host ending `.sock` binds a UNIX socket |
| `-c, --ctx-size` | default 0 = from the model |
| `-ngl, --gpu-layers` | a number, `auto` or `all`; default `auto` |
| `-np, --parallel` | default −1 = auto; `-np 1` serialises requests, one dictation at a time per helper |
| `--no-webui` | Web UI is on by default |
| `--jinja` | **on by default**; passing it documents intent |
| `--chat-template-kwargs` | JSON object; `-rea, --reasoning off` is another way; Utter passes the kwargs |
| `--temp` | default 0.80 |
| `-fit, --fit` | **on by default**: adjusts unset arguments to fit memory |
| `--sleep-idle-seconds` | unloads the model; Utter stops the process instead |
| `--api-key` / `--api-key-file` | none by default; `/health` stays public |
| `--cors-origins` | default `*`: reflects any `Origin` with credentials; `localhost` allows same-origin only |
| `--allow-unauthenticated-tools` | off: server tools and MCP need an API key on a non-loopback address (v1.0.0) |
| `--media-allow-private-urls` | off: media URLs to local or private addresses are refused (v1.0.0) |

`/health` (also `/v1/health`) is 503 `Loading model` while loading, 200 `{"status":"ok"}` when ready. At this build
`/v1/chat/completions` also takes `chat_template_kwargs`, `reasoning_effort` (`none` disables thinking) and
`response_format` (`json_object` / `json_schema`); `/completion` takes `grammar`, `json_schema`, `cache_prompt` (default
`true`). Every reply carries `timings` and `usage`: log them into History's timings. Errors are OpenAI-shaped.

| Asset (`gh api repos/ggml-org/llama.cpp/releases/tags/b12774`) | Size | SHA-256 | For |
|---|---|---|---|
| `llama-b12774-bin-macos-arm64.tar.gz` | 16.9 MB | `70311c4751ed3221e63f47769327dd088d7400f76dcfb81c66ec843db165814d` | macOS (Metal); the same 11 files ship, by otool (sonames `.1.dylib` since v1.0.0) |
| `llama-b12774-bin-win-cpu-x64.zip` | 25.3 MB | `44b70b20f3374eec3d16a002beceefef33cc3565678caeb3eea5f6cacba61836` | Windows x64, any machine |
| `llama-b12774-bin-win-vulkan-x64.zip` | 39.2 MB | `d29a16265d26ef7598209caaf1a544cbfa6abe2858c24b0ce4ae6bff87a76f22` | Windows x64 with a GPU (NVIDIA, AMD, Intel) |
| `llama-b12774-bin-win-cuda-12.4-x64.zip` + `cudart-llama-bin-win-cuda-12.4-x64.zip` | 358 + 391 MB | `7c2f8e99…f8f3` / `8c79a9b2…d1e6` | NVIDIA only |
| `llama-b12774-bin-win-cuda-13.5-x64.zip` + `cudart-llama-bin-win-cuda-13.5-x64.zip` | 227 + 426 MB | `28ebbb62…638f` / `c2bf4cc2…9cba` | NVIDIA only |
| `llama-b12774-bin-win-cpu-arm64.zip` | 13.4 MB | `0ba8524390eee562ce196a5a901ea26cc4af1ea539b932fef0e91f4a5f7c8b3c` | Windows on ARM |
| `llama-b12774-bin-macos-x64.tar.gz` | 12.6 MB | `0368e3db…e862` | Intel Macs, not a target |
| `-win-vulkan-arm64`, `-win-cuda-13.5-arm64`, `-win-opencl-adreno-arm64`, `-win-sycl-x64`, `-win-rocm-10.0-x64`, `-win-openvino-2026.4.1-x64` | | | Not for Utter now |

Which DLLs each Windows zip needs beside `llama-server.exe`, whether the CPU build picks its instruction set at run
time, and what Vulkan does with `-ngl 99` and no usable device are **unverified**: list the closure with
`dumpbin /dependents` (on macOS, `otool -L`).

Spawning, where the shape is the trap (each argument separate, never a shell string):

```rust
cmd.args(["--jinja", "--chat-template-kwargs", r#"{"enable_thinking":false}"#, "--temp", "0" /* … */]);
for (key, _) in std::env::vars_os() {                 // LLAMA_ARG_* and LLAMA_API_KEY reconfigure
    if key.to_string_lossy().starts_with("LLAMA_") { cmd.env_remove(key); } // the helper; flag-vs-env
}                                                     // precedence is unverified
cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
#[cfg(windows)] { use std::os::windows::process::CommandExt; cmd.creation_flags(0x0800_0000); } // CREATE_NO_WINDOW
```

## Cloud providers

**`reqwest` 0.13** ([CHANGELOG](../vendor/storage/reqwest/CHANGELOG.md) v0.13.0, [lib.rs](../vendor/storage/reqwest/src/lib.rs)):

- `rustls` is the default TLS, with aws-lc (not ring) as crypto provider; `rustls-no-provider` to choose another.
- Feature `rustls-tls` is renamed `rustls`; the roots features are gone; `rustls-platform-verifier` (OS trust store) is default.
- `query` and `form` are features, off by default. Used here: `json`, `stream`, `multipart`; `system-proxy` is on by default.
- TLS builder methods renamed (`tls_backend_rustls()` over `use_rustls_tls()`, old names kept).
- No total timeout by default: set `RequestBuilder::timeout` per request from the budgets above; `connect_timeout(10 s)`
  on the cloud client; `.no_proxy()` on the helper client so loopback never goes through a system proxy.
- A `Client` retries "known to be safe" protocol NACKs with a 20% budget ([retry.rs](../vendor/storage/reqwest/src/retry.rs)); add nothing on top.

**`keyring` 4.2.0** ([lib.rs](../vendor/storage/keyring-rs/src/lib.rs), [v1.rs](../vendor/storage/keyring-rs/src/v1.rs)):

- A thin wrapper: the API is in `keyring-core`; each store is its own crate (`apple-native-keyring-store`,
  `windows-native-keyring-store`, `zbus-secret-service-keyring-store`).
- Needs feature `v1` (default per README) or `cli`, else `compile_error!`. `v1` picks Keychain on macOS, Credential
  Manager on Windows.
- `Entry::new(service, user)?`, `set_password`, `get_password` (a missing entry is an `Err`), `delete_credential`,
  `Entry::store_status()`. The exact "no entry" variant is not vendored (**unverified**): read it from `cargo doc`.

## Prompts: byte-identical to the files

The files in `crates/utter-core/prompts/` reach the code through `utter-core`'s `build.rs`, filled with a plain
`{{name}}` replace ([testing.md](testing.md#the-prompts-formats-and-fixtures)). What else must match:

- Composition in code (`utter_core::style`): `prompts::cleanup::medium_leaving_out` drops lines **starting with**
  `- Fix punctuation` in a coding app (split and join on `\n`); vocabulary appends `"\n\n"` + filled `vocabulary.txt` (terms trimmed, empties dropped, joined `", "`); `speakerIntent`
  appends `"\n"` + `1. option` lines; `cleanupUserMessage` and `contextLine` are templates.
- **The fine-tunes' wire contract is not in `prompts/`**: S1's system string (230 characters), its control line
  `[Styling: semi-formal] [Structure: auto] [Context: <kind of app>]\n<transcript>` (Structure `prose` or `lists` when
  forced), and the Utter models' `UTTER_SYSTEM_PROMPT` (1,929 characters **including its trailing newline**) live in
  `utter_core::models::cleanup_model`; tests check each length and SHA-256.
- The fixtures that cover them: [style-prompt.json](../../crates/utter-core/tests/fixtures/style-prompt.json), `prompt-echo.json`,
  `cleanup-timeout.json` and `structured-output.json` ([fixtures README](../../crates/utter-core/tests/fixtures/README.md)).

## Pitfalls

- Thinking left on → a Qwen3 model returns an empty reply; keep `--chat-template-kwargs {"enable_thinking":false}`.
- `--fit on` is the default and may change unset arguments → set `-c` and `-ngl` explicitly.
- `LLAMA_ARG_*` variables silently reconfigure the helper → strip `LLAMA_*` from the child's environment.
- Default CORS `*` reflects any origin with credentials; loopback alone is not access control → see the proposed key and CORS flags above.
- Shell plugin: `RunEvent::Exit` kills only JS-spawned children; its Job Object (`set_process_group(true)`) has no kill-on-close and "leaves the processes in the job running"; nothing runs on a crash ([lib.rs](../vendor/tauri/tauri-plugins/plugins/shell/src/lib.rs), [process/mod.rs](../vendor/tauri/tauri-plugins/plugins/shell/src/process/mod.rs), [job_object.rs](../vendor/tauri/tauri-plugins/plugins/shell/src/process/job_object.rs)) → own the process.
- Shell plugin `spawn()` pipes output into a capacity-1 channel; an undrained receiver stalls the helper → null the output.
- `sidecar()` resolves the binary next to the executable (`.exe` added) and needs `externalBin` with `-$TARGET_TRIPLE` ([sidecar.mdx](../vendor/tauri/tauri-docs/src/content/docs/develop/sidecar.mdx)); its DLLs/dylibs are not covered → [packaging.md](packaging.md).
- A crash leaves the helper running on macOS → reap at next launch, checking the pid's executable (pids are reused).
- `finish_reason: "length"` is a failed cleanup, not a short one.
- `cache_prompt` (default on) does not guarantee bit-identical logits across batch sizes → send `false` to `/completion` for a reproducible evaluation (`/v1/chat/completions` acceptance **unverified**).
- reqwest 0.12 feature names (`rustls-tls`) fail to resolve in 0.13.
- aws-lc (rustls's default provider) needs NASM on Windows x64 unless `prebuilt-nasm` is on ([aws-lc-sys](https://crates.io/crates/aws-lc-sys) 0.46 README) → Utter uses `native-tls`.
- keyring without `v1`/`cli` does not compile; v3 snippets pick stores through features that no longer exist and v3 fell back to an in-memory mock (from memory, **unverified**) → check feature names before copying a `Cargo.toml`.
- A Keychain item is tied to the creating code signature; a differently signed rebuild may prompt again (**unverified** for this crate) → sign dev builds with a stable identity ([packaging.md](packaging.md)).
- Prompt bytes: a CRLF checkout, a trimmed trailing newline in `UTTER_SYSTEM_PROMPT`, or a hand copy changes what the model sees → `.gitattributes` `-text`, hash tests; a changed byte still answers fluently, so nothing else shows it.
- The fixtures follow Swift's string rules: its whitespace trim also trims U+200B, which Rust's `str::trim()` keeps (use `utter_core`'s `unicode_text` helpers); Swift `count` is graphemes, Rust `chars().count()` scalars (the token estimate counts scalars, matching `chars()`) → the fixtures catch it.
- No Apple model on Windows → write-ups need an explicit engine.

## Open questions to measure

1. Cleanup latency on a 16 GB Windows machine, the Qwen cleanup model: cold start, 50- and 200-word dictations, CPU and Vulkan builds (the budget came from Mac numbers).
2. Does the Vulkan build run on integrated GPUs, and what does it do without a usable device?
3. The DLL closure of each Windows zip, and its signing in the installer.
4. Memory with the cleanup helper beside Nemotron and a call app on 16 GB. Measured on 18 GB (2026-10-18): the Qwen cleanup
   helper holds about 1.9 GB, 0.53 GB its own and 1.35 GB the model file mapped read-only, and uses about 0.3 % of one
   core idle; it is kept running while it is the first choice.
5. Keychain behaviour across rebuilds.
6. Whether to add `--api-key-file` and `--cors-origins localhost`.

## Read more

- llama.cpp: [server README](../vendor/speech/llama-cpp/tools/server/README.md), [grammars](../vendor/speech/llama-cpp/grammars/README.md),
  [speculative decoding](../vendor/speech/llama-cpp/docs/speculative.md), [function calling](../vendor/speech/llama-cpp/docs/function-calling.md)
- Tauri: [sidecar guide](../vendor/tauri/tauri-docs/src/content/docs/develop/sidecar.mdx), [shell plugin source](../vendor/tauri/tauri-plugins/plugins/shell/src/);
  reqwest [client builder](../vendor/storage/reqwest/src/async_impl/client.rs); keyring [README](../vendor/storage/keyring-rs/README.md)
- Neighbours: [speech.md](speech.md), [tauri.md](tauri.md), [packaging.md](packaging.md), [testing.md](testing.md)
