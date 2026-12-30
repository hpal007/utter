# The stack and its versions

**Purpose:** what Utter is built from, at which version, and why each part
was chosen. Every dependency is pinned at its newest stable release when it is pinned. The docs
for each one are fetched at exactly that version (`make docs`). When a
version here changes, the matching `ref` in [`../sources.toml`](../sources.toml)
changes in the same commit (see [the reference index](../README.md#updating-a-pin)).

## Shape

```
utter/
  crates/utter-core/      pure Rust: text rules, prompts, file formats. No OS, no Tauri, no I/O beyond std.
  crates/utter-platform/  the OS edges behind traits: audio capture, hotkeys, text delivery,
                          focused-field context, front app, permissions. #[cfg(target_os)] modules.
  crates/utter-engines/   speech (sherpa-onnx), echo cancelling, the llama-server helper, cloud providers.
  crates/utter-common/    what the app and `utter` share: settings and settings.toml, folders, the socket.
  crates/utter-cli/       the `utter` command.
  src-tauri/              the Tauri app (`utter-app`): the overlay, state, the socket server, the work `utter` asks for.
  src/                    the webviews (overlay, window, debug window, note pop-up): plain TypeScript, no framework.
```

[rust.md](rust.md#workspace-layout) gives the
rules for each crate.

## Toolchain

| Tool | Version | Notes |
|---|---|---|
| Rust | 1.100.1 stable (2026-11-25) | Edition 2024, pinned in `rust-toolchain.toml`; see [rust.md](rust.md#toolchain) |
| Targets | `aarch64-apple-darwin`, `x86_64-pc-windows-msvc` | Windows on ARM (`aarch64-pc-windows-msvc`) later |
| Node | what is installed (`node --version`) | Only for the webview build |
| Windows build machine | MSVC Build Tools, WebView2 runtime | Windows builds happen on a Windows machine, not cross-compiled |
| llama.cpp `llama-server` | `b12774` (v1.1.0) | Fetched by `tools/fetch_helper.py` |

## Rust crates

| Crate | Version | For |
|---|---|---|
| **App shell** | | |
| `tauri` / `tauri-build` | 2.13.1 / 2.8.1 | The app: the overlay window, IPC, bundling (features `macos-private-api`, `tray-icon` for the menu bar icon, and `protocol-asset` so the window plays a dictation's recording) |
| `tauri-plugin-single-instance` | 2.5.5 | One running copy; a second launch opens the window |
| `tauri-plugin-dialog` | 2.9.0 | The file picker for adding a cleanup model (`added_models.rs`). Moves with Tauri: both link gtk on Linux, and Cargo allows one version |
| `tauri-nspanel` | 2.1.1 (crates.io) | The overlay as a non-activating panel on macOS |
| `tauri-specta` / `specta` / `specta-typescript` | =2.0.0-rc.30 / =2.0.0-rc.29 / 0.0.16 | TypeScript types generated from Rust commands and events. The 1.x line is for Tauri 1; pin the rc exactly (`=`), as Handy does |
| **Audio** | | |
| `cpal` | 0.18.2 | Microphone on both OSes |
| `wasapi` | 0.28.0 | Windows per-process loopback, a meeting's far side; pinned `=0.28.0`; 0.25.0 fixed RUSTSEC-2026-0332 |
| `objc2-core-audio` (+ `-types`) | 0.3.2 | macOS process taps |
| `rubato` | 5.1.0 | Resampling to 16 kHz |
| `realfft` | 3.5.1 | The diarizer's log-mel front end; already in the tree through rubato |
| `hound` | 3.5.1 | WAV |
| webrtc-audio-processing (freedesktop source) | 2.1 | AEC3 echo cancelling for meetings, built by `tools/fetch_aec.py` with meson 1.12.1 and ninja 1.13.2 and called through a C shim; the Rust crate is not used: it needs bindgen, libclang and objcopy, and takes float frames where the canceller runs on 16-bit ones |
| `cc` | 1.14.0 | Compiles the AEC3 shim in `utter-engines`' build script; pinned `=1.14.0` |
| **Speech and models** | | |
| `sherpa-onnx` | 2.0.3 | Nemotron streaming, Cohere Transcribe, Silero VAD, diarization, through ONNX Runtime |
| `ort` | 2.0.0-rc.15 | Nemotron 3 Diarization's two graphs. `default-features = false` with `alternative-backend`: no download, no link of its own; `ort::set_api` is given the API of the ONNX Runtime 1.28.2 our sherpa-onnx build already links |
| `reqwest` | 0.13.5 | HTTP: cloud providers, the local helper, downloads. 0.13 defaults to rustls on aws-lc; Utter uses `native-tls`, so a Windows build needs no NASM or C toolchain for TLS; `query`/`form` are opt-in features |
| **OS edges** | | |
| `handy-keys` | 0.3.6 | Hotkeys including modifier-only holds (Right Option / Right Alt) |
| `windows` | 0.101.0 | Win32 and COM. Dependencies pull in 0.58 (handy-keys) and 0.62 (Tauri, cpal, wasapi) too; types from one version do not pass to another, so convert at the boundary |
| `objc2`, `objc2-foundation`, `objc2-app-kit`, `objc2-core-graphics`, `objc2-core-foundation`, `objc2-av-foundation` | 0.6.5 / 0.3.2 | AppKit, event taps, permissions; Core Foundation types for Accessibility, whose functions are declared directly (`objc2-application-services` not used) |
| **Storage and general** | | |
| `rusqlite` (`bundled`) | 0.44.0 | History and meetings in SQLite; pinned `=0.44.0`, its bundled SQLite (3.55.0) so Windows needs no system copy |
| `keyring` | 4.2.0 | API keys in Keychain / Credential Manager; `keyring-core` 1.1.0. v4 split the stores into separate crates; see [llm-cleanup.md](llm-cleanup.md) |
| `sha2` | 0.11.3 | Checking downloads |
| `serde` / `serde_json` | 1.0.230 / 1.0.157 | Every file format and fixture |
| `thiserror` | 2.0.21 | Errors; `anyhow` is not used |
| `tracing` / `tracing-subscriber` | 0.1.45 / 0.3.24 | Logging |
| `regex` | 1.13.2 | Text rules in `utter-core` (no look-around: rewrite those patterns by hand) |
| `unicode-segmentation` / `unicode-normalization` | 1.14.0 / 0.1.26 | Grapheme clusters and canonical equivalence in the text rules |
| `insta` | 1.49.0 | Snapshot tests |
| **Settings file and `utter`** | | |
| `toml` / `toml_edit` | =1.2.3 / =0.25.21 | `settings.toml`: read field by field with `toml`, written with `toml_edit` so comments and order stay. Pinned with `=`, so a newer version comes only with a commit |
| `interprocess` | =2.4.11 | The socket between `utter` and the app, blocking, no `tokio` |
| `widestring` | 1.2.1 | Windows only: the SDDL string interprocess's security descriptor takes |
| `dirs` | 7.0.0 | The config folder by Tauri's own rule, for `utter` without Tauri; docs from the published crate (its repo is on Codeberg) |
| `clap` (`derive`, `wrap_help`) | =4.6.10 | `utter`'s arguments and help, in `utter-cli` only |
| `unicode-width` | 0.2.3 | The columns a character takes, for `utter`'s plain output, in `utter-cli` only |

Not used, on purpose ([tauri.md](tauri.md)): `shell` (`externalBin` still ships
`llama-server`, but the app starts it with `std::process` inside a
kill-on-close job object on Windows and a pid file on macOS, so a
crash cannot leave it running; [llm-cleanup.md](llm-cleanup.md)),
`positioner` (it places by the window's monitor, not the cursor's),
`clipboard-manager` (clipboard work stays in Rust), `notification` (Utter
draws its own banner, which needs no permission), `fs`, `process`, `os`. `rdev` is turned down for
hotkeys ([os-integration.md](os-integration.md)).

## Webview packages (npm)

| Package | Version |
|---|---|
| `@tauri-apps/api` / `@tauri-apps/cli` | 2.13.0 / 2.13.1 |
| `vite` | 8.4.3 |
| `typescript` | 7.0.2 (the native compiler) |
| `vitest` | 5.1.2 |
| `@types/node` | 26.6.12, the line of the Node installed (only for `vite.config.ts` and `vitest.config.ts`, through `tsconfig.node.json`) |

No `overrides`: indirect packages follow the lock file, at the newest release when it was last updated.

## Models (downloaded at run time, never bundled)

| Model | Use | Card |
|---|---|---|
| Nemotron Speech Streaming EN 0.6B (sherpa-onnx int8 export) | Live dictation and meetings, English | [card](../vendor/speech/model-cards/nemotron-speech-streaming-en-0.6b.md) |
| Nemotron 3.5 ASR Streaming 0.6B | Live dictation and meetings, multilingual, Hindi and Hinglish among them | [card](../vendor/speech/model-cards/nemotron-3.5-asr-streaming-0.6b.md) |
| TinyASR-Utter | Dictation and meetings, Hindi and English mixed; the one Utter suggests | [card](https://huggingface.co/hpal007/tinyasr-utter) |
| Cohere Transcribe 2.0 Nano | Dictation and meetings, English | [speech.md](speech.md#cohere-transcribe) |
| Silero VAD | Speech/silence | [card](../vendor/audio/silero-vad/README.md) |
| Nemotron 3 Diarization (Streaming Sortformer) | The far side's speakers | [card](../vendor/speech/model-cards/nemotron-3-diarization.md) |
| The cleanup GGUF (a fine-tune for this job) | Cleanup through `llama-server` | [llm-cleanup.md](llm-cleanup.md) |

[speech.md](speech.md) says which of these have a working ONNX export.

## Why this stack, and what was turned down

- **Rust + Tauri.** One core for both OSes; the OS edges are small
  `#[cfg]` modules over `windows-rs` and `objc2`. Tauri's webview keeps the
  app small next to Electron. Handy proves the whole shape (hotkey, overlay,
  paste, ONNX models) ships on both OSes.
- **sherpa-onnx over hand-written ONNX code.** It already runs Nemotron
  streaming, Cohere Transcribe, Silero and diarization, has an official Rust crate and
  Tauri examples, and ships ONNX Runtime for each OS.
- **The webview is plain TypeScript**: it draws only the overlay and the
  window's pages, which need no framework.
- **Turned down:** a Rust core with SwiftUI and WinUI front ends (two UIs to
  build); .NET + Avalonia (low-level Mac work is hard to reach); Electron
  (heavy, and still needs native addons for audio and hooks).

## Read more

- [Reference index](../README.md): every source, where it is, what it is for.
- [Fetched sources and sizes](../vendor/INDEX.md) (after `make docs`).
