# Writing Rust in Utter

**Purpose:** the working rules for Rust here: toolchain, edition 2024, workspace, errors, unsafe and FFI, async, audio
threads, logging, lints. Versions are in [stack.md](stack.md); the vendored books are the explanation.

## Toolchain

Prerequisites: [Tauri's page](../vendor/tauri/tauri-docs/src/content/docs/start/prerequisites.mdx).

**On the Mac** (Xcode or the Command Line Tools, then rustup; `make app` and `make asr-helper` need the full Xcode):

```sh
xcode-select -p                      # prints the developer folder when the tools are installed
curl --proto '=https' --tlsv1.2 https://sh.rustup.rs -sSf | sh   # read the script first
source "$HOME/.cargo/env"            # or open a new terminal
rustup toolchain install 1.100.1 --profile default
rustup target add aarch64-apple-darwin x86_64-pc-windows-msvc
rustup component add rust-src        # for editor tooling; rustfmt, clippy, rust-docs come with the default profile
cargo --version && rustc --version
```

`aarch64-apple-darwin` is a no-op on Apple silicon (listed so the step reads the same on Intel). The Windows target lets
`cargo check --target x86_64-pc-windows-msvc` type-check Windows modules; it cannot link, and crates with native build
scripts (sherpa-onnx, webrtc-audio-processing `bundled`) may fail even to check. Windows builds happen on a Windows
machine ([stack.md](stack.md#toolchain)).

**On Windows:**

1. **Microsoft C++ Build Tools**: run the installer and tick "Desktop development with C++".
2. **WebView2**: present on Windows 10 1803+ and Windows 11; otherwise the Evergreen Bootstrapper.
3. **VBSCRIPT** optional feature: only for MSI installers ([packaging.md](packaging.md)).
4. **Rust**: `winget install --id Rustlang.Rustup`, choose the MSVC host (`x86_64-pc-windows-msvc`), then:

   ```powershell
   rustup default stable-msvc
   rustup toolchain install 1.100.1 --profile default
   rustup component add rust-src
   ```

5. **Node LTS** for the webview ([frontend.md](frontend.md)).
6. Native tools some crates need (meson, ninja, pkg-config, clang for `webrtc-audio-processing` `bundled`; sherpa-onnx
   downloads its libraries on first build): [audio.md](audio.md), [speech.md](speech.md).

Restart the terminal after installing. Pin the compiler with `rust-toolchain.toml` at the root; bump it in its own
commit with `make check` passing on both OSes:

```toml
[toolchain]
channel = "1.100.1"
components = ["rustfmt", "clippy", "rust-src"]
targets = ["aarch64-apple-darwin", "x86_64-pc-windows-msvc"]
```

Local docs: `rustup doc --std` / `--book`; `cargo doc --open` for every dependency at `Cargo.lock`'s versions
(`-p <crate> --no-deps` for one); `cargo doc --target x86_64-pc-windows-msvc` shows items the Mac hides behind `#[cfg]`.
Tauri's API reference is its doc comments under [`../vendor/tauri/tauri/crates/tauri/src/`](../vendor/tauri/tauri/crates/tauri/src/).

## Edition 2024

Every crate is `edition = "2024"` ([edition guide](../vendor/rust/rust-edition-guide/src/rust-2024/index.md)). What bites here:

- [`unsafe extern "C" { ... }`](../vendor/rust/rust-edition-guide/src/rust-2024/unsafe-extern.md) for every FFI block; items may be `safe fn`.
- [`unsafe_op_in_unsafe_fn`](../vendor/rust/rust-edition-guide/src/rust-2024/unsafe-op-in-unsafe-fn.md) warns (an error under `-D warnings`): each unsafe op inside an `unsafe fn` needs its own block and `// SAFETY:`.
- [`#[unsafe(no_mangle)]`](../vendor/rust/rust-edition-guide/src/rust-2024/unsafe-attributes.md), `export_name`, `link_section`: only if a callback is exported by name.
- [`std::env::set_var` / `remove_var` are `unsafe`](../vendor/rust/rust-edition-guide/src/rust-2024/newly-unsafe-functions.md): never after threads start; pass configuration explicitly.
- [References to `static mut` are denied](../vendor/rust/rust-edition-guide/src/rust-2024/static-mut-references.md): `OnceLock`, `Mutex` or atomics.
- [Return-position `impl Trait` captures all in-scope lifetimes](../vendor/rust/rust-edition-guide/src/rust-2024/rpit-lifetime-capture.md): narrow with `+ use<..>`.
- [`gen` is reserved](../vendor/rust/rust-edition-guide/src/rust-2024/gen-keyword.md): `r#gen` only when an external API forces it.
- [`if let` temporaries drop before `else`](../vendor/rust/rust-edition-guide/src/rust-2024/temporary-if-let-scope.md) (a scrutinee's lock is released); [tail-expression temporaries drop before locals](../vendor/rust/rust-edition-guide/src/rust-2024/temporary-tail-expr-scope.md).
- [`let` chains](../vendor/rust/rust-edition-guide/src/rust-2024/let-chains.md) in `if` and `while`; [`Future`/`IntoFuture` in the prelude](../vendor/rust/rust-edition-guide/src/rust-2024/prelude.md) may make our own `poll` ambiguous.
- [`resolver = "3"`](../vendor/rust/rust-edition-guide/src/rust-2024/cargo-resolver.md) is implied by the edition, but a virtual workspace must set it itself.
- [`style_edition = "2024"`](../vendor/rust/rust-edition-guide/src/rust-2024/rustfmt-style-edition.md) in `rustfmt.toml`. The never-type fallback is no longer edition-specific as of Rust 1.100, the pinned toolchain, which also stabilises `!` (`Infallible` is now an alias of it).

## Workspace layout

```
utter/
  Cargo.toml  rust-toolchain.toml  rustfmt.toml  clippy.toml (only if a lint needs configuring)
  crates/utter-core/      pure logic; its prompts/, formats/ and tests/fixtures/
  crates/utter-platform/  OS edges, #[cfg(target_os)] modules
  crates/utter-engines/   speech, AEC, llama-server helper, cloud HTTP
  crates/utter-common/    settings, folders and the socket, shared by the app and `utter`
  crates/utter-cli/       the `utter` command
  src-tauri/              the Tauri app crate, `utter-app`
  src/                    the webviews (overlay, window, debug window, note pop-up)
```

Root `Cargo.toml` ([workspaces](../vendor/rust/cargo-book/doc/book/src/reference/workspaces.md),
[lints](../vendor/rust/cargo-book/doc/book/src/reference/manifest.md#the-lints-section)):

```toml
[workspace]
members = ["crates/*", "src-tauri"]
resolver = "3"

[workspace.package]
edition = "2024"
rust-version = "1.100"
publish = false

[workspace.dependencies]
utter-core = { path = "crates/utter-core" }
# ...every crate and version, once, here (the file itself is the list)

[workspace.lints.rust]
unsafe_op_in_unsafe_fn = "deny"
missing_debug_implementations = "warn"

[workspace.lints.clippy]
all = { level = "warn", priority = -1 }
undocumented_unsafe_blocks = "deny"
unwrap_used = "warn"
dbg_macro = "deny"
print_stdout = "warn"
```

Members say `edition.workspace = true`, `[lints] workspace = true`, `serde = { workspace = true }`. Clippy's lint list
is not vendored: check the names with `cargo clippy -- -W help`.

- **`utter-core`**: `std`, `serde`, `serde_json`, `thiserror`, pure
  text crates (regex, Unicode segmentation and normalisation, `similar`). No `tokio`, `tauri`, `reqwest`,
  `windows`/`objc2` or `#[cfg(target_os)]`; builds on any host; the gate's `core` step (`tools/checks.py core`) enforces it ([testing.md](testing.md#make-check)).
  HTTP is values here: it builds request bodies and parses responses; `utter-engines` sends them.
- **`utter-platform`**: one trait per job, implementations in `#[cfg(target_os = "windows")]` / `"macos"` modules
  ([conditional compilation](../vendor/rust/rust-reference/src/conditional-compilation.md)); OS crates as
  `[target.'cfg(windows)'.dependencies]` ([specifying dependencies](../vendor/rust/cargo-book/doc/book/src/reference/specifying-dependencies.md)).
  `#[cfg]` on whole modules only; an OS without an implementation returns a typed "unsupported" error.
- **`utter-engines`**: anything that loads a model, runs a helper or speaks HTTP; no Tauri types.
- **`src-tauri`**: wiring; commands stay thin.
- **Features** ([chapter](../vendor/rust/cargo-book/doc/book/src/reference/features.md)): additive only, OS by `cfg` not
  feature.
  `[target.'cfg(feature = "...")'.dependencies]` does not work: use an optional dependency. Check with
  `cargo tree -e features -p <crate>`.

## Errors

([Book ch. 9](../vendor/rust/rust-book/src/ch09-00-error-handling.md).) Libraries return `thiserror` 2.0.27 enums, one per
module or job, variants naming the failure (`ModelMissing { id }`), `#[source]` on the cause: what the app does next
depends on which failure it was. At the app edge an error is the message the person reads: a Tauri command that can
fail returns `Result<T, String>` ([calling Rust](../vendor/tauri/tauri-docs/src/content/docs/develop/calling-rust.mdx)),
and `ask` and the socket answer with a `Reply`, its `ErrorKind` beside the message. `anyhow` is not used. No `unwrap`/`expect` on OS, file, network or model
input; `expect("invariant")` only on true invariants. Messages say what happened and what to do; where a fixture
fixes the wording (`cleanup-timeout.json`'s cues), use its strings.

## Unsafe and FFI

Read the [book](../vendor/rust/rust-book/src/ch20-01-unsafe-rust.md), Nomicon [FFI](../vendor/rust/rust-nomicon/src/ffi.md) and
[Send and Sync](../vendor/rust/rust-nomicon/src/send-and-sync.md).

- Unsafe only in `utter-platform` and `utter-engines`; `utter-core` and `src-tauri` set `#![forbid(unsafe_code)]`.
- Every `unsafe` block has a `// SAFETY:` comment saying why each precondition holds (clippy checks presence, review
  truth); an `unsafe fn` has a `# Safety` section; an `unsafe impl Send`/`Sync` states its reason.
- Each OS handle (COM pointer, `HANDLE`, CF object, audio unit, hook) is owned by a type that releases it in `Drop`, as
  cpal's [`com.rs`](../vendor/audio/cpal/src/host/com.rs) guard (calls `CoUninitialize`, deliberately not `Send`).
- **COM model is fixed per thread**: cpal uses STA and accepts `RPC_E_CHANGED_MODE`; `UIAutomation::new()` makes the
  thread MTA ([core.rs](../vendor/windows/uiautomation-rs/crates/uiautomation/src/core.rs)); `wasapi` offers both
  ([api.rs](../vendor/audio/wasapi-rs/src/api.rs)). UI Automation and WASAPI each get a long-lived thread, talked to over
  channels; never a tokio worker or Tauri's (STA) main thread.
- **macOS:** AppKit and most Accessibility calls on the main thread: `objc2`'s `MainThreadMarker`, Tauri's
  `AppHandle::run_on_main_thread` ([app.rs](../vendor/tauri/tauri/crates/tauri/src/app.rs)).
- Callbacks from C must not unwind: `catch_unwind` at the boundary or make them unable to panic.

## Async rules

Tokio 1.53.2: [spawning](../vendor/rust/tokio-docs/content/tokio/tutorial/spawning.md), [shared state](../vendor/rust/tokio-docs/content/tokio/tutorial/shared-state.md),
[channels](../vendor/rust/tokio-docs/content/tokio/tutorial/channels.md), [shutdown](../vendor/rust/tokio-docs/content/tokio/topics/shutdown.md), [async book](../vendor/rust/rust-async-book/src/intro.md).

- Never block a worker (models, big file reads, long locks, `thread::sleep`). One-off work goes to
  `tauri::async_runtime::spawn_blocking` ([async_runtime.rs](../vendor/tauri/tauri/crates/tauri/src/async_runtime.rs)); a
  model that stays loaded gets a dedicated `std::thread` owner.
- A plain `#[tauri::command] fn` runs on the main thread, an `async fn` on the runtime: anything slower than a settings
  read is `async`. Async commands take `&str` or `State<'_, T>` only if they return `Result` ([calling Rust](../vendor/tauri/tauri-docs/src/content/docs/develop/calling-rust.mdx)).
- `std::sync::Mutex` for short sections; `tokio::sync::Mutex` only when held across `.await`.
- Cancellation is explicit (Escape, stopping a meeting): an `AtomicBool` between chunks of a blocking model loop.
- No async in `utter-core`. On quit: signal, wait a bounded time, stop
  the `llama-server` sidecar.

**Audio threads** ([audio.md](audio.md), [real-time rules](audio.md#real-time-thread-rules), [book ch. 16](../vendor/rust/rust-book/src/ch16-00-concurrency.md)):
the callback does no allocation, locks (`try_lock` included), logging, I/O, blocking channel or panic; it copies into a
pre-allocated SPSC ring (`rtrb`) and counts overflow. After it, one thread per stage (`rubato` to 16 kHz mono, `hound`,
the model) over bounded channels, so a slow model shows as a full, logged queue. `std::sync::mpsc` or crossbeam between
threads; tokio channels only where one side is async (`blocking_send`, `spawn_blocking`;
[bridging](../vendor/rust/tokio-docs/content/tokio/topics/bridging.md)).

## Logging

- `tracing` 0.1.44, never `println!`; one span per dictation and per meeting run, with the take id.
- One `tracing-subscriber` 0.3.23 subscriber (console in debug, file in the log folder); `tauri-plugin-log` then needs
  `.skip_logger()` and its `tracing` feature, since only one global logger can exist ([lib.rs](../vendor/tauri/tauri-plugins/plugins/log/src/lib.rs)).
- Never log transcripts, cleaned text, text around the cursor, keys or filled prompts at `info` or above; lengths and
  counts only. A log attached to a bug report leaves the machine.
- `error` the person must know; `warn` a fallback taken; `info` stage start/end with timings; `debug` detail; never
  `trace` in the hot audio path.

## Formatting and lints

`rustfmt.toml`: `style_edition = "2024"`, `max_width = 100`; `cargo fmt --all -- --check` and
`cargo clippy --workspace --all-targets --all-features -- -D warnings` pass on the Mac and, for Windows modules, on
Windows. A local `#[allow]` carries its reason. Names follow the [API guidelines](../vendor/rust/rust-api-guidelines/src/checklist.md).
Comments say what the thing they sit on does and, when it is not obvious, why, briefly and in place; commit messages carry the history.

## Pitfalls

- Two copies of `windows`/`windows-sys` (from `wasapi`, `uiautomation`, cpal, Tauri) whose types do not interchange → match stack.md's versions; `cargo tree -d`.
- `UIAutomation::new()` on a thread cpal made STA errors → one COM model per thread.
- `cargo check --target x86_64-pc-windows-msvc` on the Mac skips linking and may fail in native build scripts → only building on Windows proves it.
- `#[cfg(target_os = "windows")]` code is invisible to the Mac's clippy → run clippy on Windows, or `tools/cross_check.py windows`, before merging.
- Return-position `impl Trait` now captures lifetimes → an iterator over a borrowed buffer can extend the borrow; `+ use<..>`.
- `set_var` is `unsafe` → pass Tauri, ONNX Runtime and llama.cpp settings as arguments, or set them before any thread starts.
- A `std::sync::MutexGuard` held across `.await` gives "future is not `Send`" far from the cause → drop it in a block first.
- `spawn_blocking` closures and tasks are not cancelled by dropping the `JoinHandle` → check a flag.
- A panic on the audio callback thread silently ends capture.

## Read more

[Rust book](../vendor/rust/rust-book/src/SUMMARY.md), [Rust by Example](../vendor/rust/rust-by-example/src/SUMMARY.md),
[reference](../vendor/rust/rust-reference/src/SUMMARY.md), [Nomicon](../vendor/rust/rust-nomicon/src/SUMMARY.md),
[Cargo book](../vendor/rust/cargo-book/doc/book/src/SUMMARY.md), [Tokio](../vendor/rust/tokio-docs/content/tokio/),
[async book](../vendor/rust/rust-async-book/src/SUMMARY.md), [Serde](../vendor/rust/serde-docs/_src/); [stack.md](stack.md),
[testing.md](testing.md).
