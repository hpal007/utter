# Packaging: building and signing

## Purpose

How Utter becomes a signed macOS `.app` and a Windows installer on the developer's own machines, with the `llama-server` helper and native libraries inside, so that OS permissions survive rebuilds. The Mac builds locally; the Windows installer is built, installed and tried by CI and published as the `windows-test` pre-release; the app says when a newer release is out but does not update itself ([below](#publishing-a-version)). Keys were checked in [`tauri-utils/src/config.rs`](../vendor/tauri/tauri/crates/tauri-utils/src/config.rs) or the linked doc. `tauri-bundler` is not vendored, so what it does to copied files (signing order, rpaths) is **unverified** and has a check instead.

## Pinned versions

| Thing | Version | Source |
|---|---|---|
| `tauri` config schema | 2.13.1 | [config.rs](../vendor/tauri/tauri/crates/tauri-utils/src/config.rs), [config.schema.json](../vendor/tauri/tauri/crates/tauri-cli/config.schema.json) |
| `@tauri-apps/cli` | 2.13.x ([stack.md](stack.md)) | not vendored |
| `llama-server` | llama.cpp `b12774` | [`tools/fetch_helper.py`](../../tools/fetch_helper.py), [llama.cpp docs](../vendor/speech/llama-cpp/) |
| sherpa-onnx (and its ONNX Runtime) | 2.0.3 | [sherpa-onnx-sys build.rs](../vendor/speech/sherpa-onnx/sherpa-onnx/rust/sherpa-onnx-sys/build.rs) |
| `ort` | 2.0.0-rc.15 | [ort linking docs](../vendor/speech/ort/docs/content/setup/linking.mdx) |
| macOS floor | **14.2**: `AudioHardwareCreateProcessTap` (the call's far side) is macOS 14.2+ | [Apple doc](../vendor/macos/apple-docs/coreaudio__audiohardwarecreateprocesstap.md) |
| Windows | 10/11 x64; ARM64 later | [stack.md](stack.md) |

The Makefile signs with the first "Apple Development: …" identity in the keychain (or `CODESIGN_IDENTITY`) and refuses an empty, ad-hoc or missing one. Dev (`Utter Dev`, `com.harishchandrapal.utterx.dev`) and release (`Utter`, `com.harishchandrapal.utterx`) are separate apps. The public download is signed with `Utter` instead ([below](#the-mac-download)). Not sandboxed, hardened runtime for local builds only, no Developer ID or notarisation.

## Decisions

- **Never ad-hoc; one stable identity for every local build.** An ad-hoc signature's designated requirement holds the `cdhash`, so each rebuild is a new app to TCC and grants silently stop applying while System Settings shows them on (Handy [BUILD.md](../vendor/reference-apps/handy/BUILD.md)); with a certificate the requirement names identifier and certificate. Any one stable identity is fine, since TCC also keys on the bundle id.
- **Fixed identifiers, dev and release apart**: `tauri.conf.json` sets `productName` and `identifier` (unique; letters, digits, `-`, `.`; also names the webview data folder); `tauri.dev.conf.json`, passed with `--config`, overrides both (JSON Merge Patch, arrays replaced, [configuration-files.mdx](../vendor/tauri/tauri-docs/src/content/docs/develop/configuration-files.mdx)). Changing the identifier later loses every permission and the webview data. `tauri.macos.conf.json` / `tauri.windows.conf.json` merge automatically.
- **The version comes from git**: `0.2.<commits in HEAD's history>`, worked out by `crates/utter-common/build.rs` (`utter_common::version`, shown with the short commit in `utter --version`, `utter status`, the menu bar's footer and the log) and passed to the bundle by `make app` and the Windows installer job (`--config '{"version":…}'`), so every build of a new commit has its own. A shallow clone stops the build, as its count would be wrong; CI checks out with `fetch-depth: 0`. The `0.0.1` in `Cargo.toml`, `tauri.conf.json` and `package.json` is not shown anywhere.
- **macOS floor 14.2**, for the process tap.
- **Not sandboxed, hardened runtime on (off in the public download, [below](#the-mac-download)), no JIT or library-validation exceptions**: every binary carries the one identity.
- **Signing identity outside the committed config**, passed as `APPLE_SIGNING_IDENTITY` ([Sign/macos.mdx](../vendor/tauri/tauri-docs/src/content/docs/distribute/Sign/macos.mdx)); Handy commits `"signingIdentity": "-"` ([tauri.conf.json](../vendor/reference-apps/handy/src-tauri/tauri.conf.json)): do not copy it.
- **Windows: NSIS, per user** (`currentUser`, the default): no admin, metadata under `HKCU`; `perMachine` and `both` need admin (config.rs `NSISInstallerMode`). MSI (WiX v3) builds only on Windows, needs VBSCRIPT and adds nothing here ([windows-installer.mdx](../vendor/tauri/tauri-docs/src/content/docs/distribute/windows-installer.mdx)).
- **Windows unsigned**: SmartScreen asks once, "More info → Run anyway"; signing is not required to run, and since 2024 EV no longer buys instant SmartScreen reputation ([Sign/windows.mdx](../vendor/tauri/tauri-docs/src/content/docs/distribute/Sign/windows.mdx)).
- **The `llama-server` helper fetched by `make vendor` with a pinned SHA-256**, refused on mismatch; `vendor/` is not committed.
- **sherpa-onnx static** (its default): the prebuilt archive (`…-osx-arm64-static-lib`, `…-win-x64-static-MT-Release-lib`) includes a static `onnxruntime`, nothing extra to ship ([build.rs](../vendor/speech/sherpa-onnx/sherpa-onnx/rust/sherpa-onnx-sys/build.rs) `SHERPA_ONNX_STATIC_LIBS`, `archive_name`). Point `SHERPA_ONNX_ARCHIVE_DIR` / `SHERPA_ONNX_LIB_DIR` at a hashed local copy so builds do not depend on GitHub.
- **The licences of what others wrote ship as `THIRD-PARTY-LICENSES.txt`**, one committed file for both apps: `bundle.resources` in `tauri.conf.json` puts it in `Contents/Resources` on the Mac and beside `utter-app.exe` on Windows. `make licenses` ([`tools/licenses.py`](../../tools/licenses.py)) writes it and `make check` fails when it does not list what is shipped. A new native library, or a new version of one, is entered by hand in that script's `NATIVE`.

## macOS

```json
// tauri.conf.json
{ "bundle": { "macOS": { "minimumSystemVersion": "14.2", "hardenedRuntime": true, "entitlements": "Entitlements.plist" } } }
```

- `hardenedRuntime` defaults to `true`; `minimumSystemVersion` defaults to `10.13` and is ignored in `tauri dev` ([`MacConfig`](../vendor/tauri/tauri/crates/tauri-utils/src/config.rs)).
- `src-tauri/Info.plist` is merged into the generated one (config.rs `info_plist`, [macos-application-bundle.mdx](../vendor/tauri/tauri-docs/src/content/docs/distribute/macos-application-bundle.mdx)); no version or identifier keys in it. Keys: `LSUIElement` true ([Apple](../vendor/macos/apple-docs/bundleresources__information-property-list__lsuielement.md), [tauri.md](tauri.md#decisions)); `NSMicrophoneUsageDescription` ([Apple](../vendor/macos/apple-docs/bundleresources__information-property-list__nsmicrophoneusagedescription.md)), `NSAudioCaptureUsageDescription` ([Apple](../vendor/macos/apple-docs/bundleresources__information-property-list__nsaudiocaptureusagedescription.md)) and `NSAccessibilityUsageDescription` and `NSCalendarsFullAccessUsageDescription` (the next meeting from Calendar).
- `Entitlements.plist`: `com.apple.security.device.audio-input`; `personal-information.calendars` only with the calendar feature. Entitlements go on executables; libraries inherit them ([Hardened Runtime](../vendor/macos/apple-docs/security__hardened-runtime.md), [audio-input](../vendor/macos/apple-docs/bundleresources__entitlements__com.apple.security.device.audio-input.md)). Handy's extra `com.apple.security.device.microphone` ([Entitlements.plist](../vendor/reference-apps/handy/src-tauri/Entitlements.plist)) is not on the hardened-runtime page and not needed.
- The build refuses an empty or `-` `APPLE_SIGNING_IDENTITY`, or one missing from `security find-identity -p codesigning`, before `tauri build`. After: `codesign --verify --deep --strict --verbose=2 <app>` and `codesign -dr - <app>` (the requirement must name the certificate, not a `cdhash`).
- Install by quitting the app, removing the old bundle, then `ditto` into `/Applications`; run that copy. To another Mac: `ditto -c -k --keepParent` and `scp`.
- Later, for distribution: Developer ID + notarisation via `APPLE_API_ISSUER`, `APPLE_API_KEY`, `APPLE_API_KEY_PATH` (or `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID`) during `tauri build`; it requires the hardened runtime, and switching identity is a one-time loss of every grant.

### The Mac download

`make dmg` builds the release app (`Utter`, `com.harishchandrapal.utterx`, with `utter` inside) as `make app` builds the dev one, and puts it with a link to Applications in `target/release/bundle/dmg/Utter_<version>_aarch64.dmg`. It passes `--remap-path-prefix`, so the paths Rust keeps for panics read `/build/…`, not the builder's home folder.

It is signed with a self-made certificate named `Utter`, in the login keychain of the Mac that builds releases. An "Apple Development" signature would hold the email of the Apple ID it was made for. Every release must be signed with the same key: the designated requirement names the certificate, so permissions given to one version hold for the next, and a new key loses them once. Keep a backup of the key outside the repo.

After a build, search the app's bytes for the builder's email and home folder (`grep -rla`), not only its signature: signing over an old signature left the last signer's email in the helpers, so `bundle` removes it first.

- Gatekeeper blocks the first launch until the person clicks Open Anyway ([README](../../README.md#install-on-macos)).
- The hardened runtime is off (`HARDENED = false`). It loads only libraries signed by the program's own Apple team, and this certificate has none: `llama-server` stopped at start with "not valid for use in process".
- Later: a Developer ID (`make dmg CODESIGN_IDENTITY="Developer ID Application: …" HARDENED=true`) and notarisation remove the block.

## Publishing a version

While `check_for_updates` is on, the app asks GitHub for the newest full release at launch and once a day ([`release.rs`](../../crates/utter-engines/src/release.rs), [`updates.rs`](../../src-tauri/src/updates.rs)). The tray's menu and Settings ▸ General show a version newer than the one running and open its page. It ignores pre-releases, so `windows-test` never sets it off, and a release with no download for that OS.

One release holds both downloads, built from the same commit, so both have its version:

1. Push the commit to `main` and let the Windows workflow pass. Its `windows-test` pre-release then has the installer.
2. On the Mac, `make dmg` at the same commit.
3. `gh release download windows-test --pattern '*-setup.exe'`, and check that its version is the `.dmg`'s.
4. `gh release create v<version> Utter_<version>_aarch64.dmg Utter_<version>_x64-setup.exe --target <commit>`

The tag is `v` and the version, and the files keep the endings `_aarch64.dmg` and `_x64-setup.exe`: the app looks for them. The version counts commits, so it only grows while the history is only added to.

## The helpers

- **macOS**: `tauri.macos.conf.json` ships both helpers as `bundle.resources`: `vendor/llama-b<n>/macos/*` (`llama-server` and its `@rpath` dylibs, `MAC_FILES` in `tools/fetch_helper.py`) to `helpers/llama/`, and `vendor/asr-helper/macos/` (Qwen3-ASR, built by `make asr-helper`) to `helpers/asr/`. How the app starts `llama-server`: [tauri.md](tauri.md#the-llama-server-helper).
- **Signing them**: Tauri does not sign resources, so `make app` signs each `llama-server` file and `utter-asr-helper` with the app's identity and `--options runtime` before `tauri build` (a signature survives a copy); Tauri signs the app last, then `codesign --verify --deep --strict` checks it.
- **Windows**: `tauri.windows.conf.json` ships `vendor/llama-b<n>/windows/*` (`llama-server.exe`, its DLLs and the Visual C++ runtime they import) to `helpers/llama/` (`"dir/*"` copies a folder's files without recursing, [resources.mdx](../vendor/tauri/tauri-docs/src/content/docs/develop/resources.mdx)); Windows resolves DLLs from the executable's folder. Which archive: [llm-cleanup.md](llm-cleanup.md).

## Windows

The installer is built by `.github/workflows/windows.yml`: the native libraries, `utter.exe` into `target/utter-bin/utter-x86_64-pc-windows-msvc.exe`, then `npm run tauri build -- --bundles nsis --config src-tauri/tauri.installer.conf.json`, which adds `utter` as an external binary beside `utter-app.exe` and the hooks in `src-tauri/windows/installer.nsh` (the install folder on the user's `Path`). `tools/windows_smoke.ps1` installs it silently on a clean runner and walks through a first run; the llama-server helper rides as resources under `helpers/llama/` (`tauri.windows.conf.json`). Rust links the static C runtime (`.cargo/config.toml`), as sherpa-onnx and WebRTC do; WebRTC AEC3 and its shim build as C++20 with MSVC.

The calendar sign-ins' client IDs are read when the app compiles (`option_env!` in `src-tauri/src/calendar_accounts.rs`): `UTTER_GOOGLE_CLIENT_ID` and `UTTER_GOOGLE_CLIENT_SECRET` (a Google Cloud "Desktop app" OAuth client; Google says an installed app cannot keep its secret, and sends it only when the build has one), and `UTTER_MICROSOFT_CLIENT_ID` (an Entra app registration, "Mobile and desktop applications" platform, redirect `http://localhost`, public client flows on). The workflow passes them from the repository's variables (`vars.UTTER_GOOGLE_CLIENT_ID`, `vars.UTTER_MICROSOFT_CLIENT_ID`) and secrets (`secrets.UTTER_GOOGLE_CLIENT_SECRET`) to the installer's build; set them in the environment for a build by hand. They are never committed. A build without one says so on that calendar's row in Settings and offers no sign-in.

The same build by hand on Windows: Rust MSVC toolchain, Visual Studio Build Tools with the C++ workload, Node, Python. WebView2 ships with Windows 10 (April 2018+) and 11.

- `webviewInstallMode` defaults to `downloadBootstrapper`; `embedBootstrapper` (+~1.8 MB) or `offlineInstaller` (+~127 MB) only for an offline machine; `skip` breaks the app without WebView2 (config.rs `WebviewInstallMode`). `minimumWebview2Version` makes the installer update an older runtime.
- Webview data: `%LOCALAPPDATA%\<identifier>\EBWebView` ([fs default.toml](../vendor/tauri/tauri-plugins/plugins/fs/permissions/default.toml)). Output: `*-setup.exe` under `target/…/release/bundle/nsis/`.
- NSIS hooks (`bundle.windows.nsis.installerHooks`, a `.nsh` with `NSIS_HOOK_PREINSTALL` …) are where to stop a running copy before files are replaced (config.rs `installer_hooks`).
- Signing later: `certificateThumbprint` + `digestAlgorithm` + `timestampUrl` for an OV certificate, or `signCommand` with `artifact-signing-cli` (`%1` is the file; config.rs `CustomSignCommandConfig`). The same certificate every release builds reputation.
- Microphone: no manifest or signature step; unpackaged apps follow Settings ▸ Privacy ▸ Microphone ▸ "Let desktop apps access your microphone", the `ConsentStore\microphone\NonPackaged` key Handy reads ([commands/audio.rs](../vendor/reference-apps/handy/src-tauri/src/commands/audio.rs)).
- ARM64 later: `rustup target add aarch64-pc-windows-msvc`, the MSVC ARM64 C++ build tools, `tauri build --target aarch64-pc-windows-msvc`; the NSIS installer stays x86 under emulation. sherpa-onnx publishes `win-arm64` archives; Handy builds ARM64 CPU-only and fully static ([Cargo.toml](../vendor/reference-apps/handy/src-tauri/Cargo.toml)).
- Two ONNX Runtimes if `ort` is added beside a static sherpa-onnx: decide linking in [speech.md](speech.md) first; options in [ort's linking guide](../vendor/speech/ort/docs/content/setup/linking.mdx): static (`ORT_LIB_PATH`), dynamic (`ORT_PREFER_DYNAMIC_LINK=1`, beside the exe on Windows, rpath on macOS), or `load-dynamic` with `ort::init_from(path)`.

## Local build commands

| Goal | Command |
|---|---|
| Develop | `npm run tauri dev` (no bundle; not for permission tests) |
| Mac dev bundle | `make app`: builds `utter` into `target/utter-bin/` (the external binary `tauri.dev.conf.json` names), then `APPLE_SIGNING_IDENTITY="Apple Development: …" npm run tauri build -- --bundles app --config src-tauri/tauri.dev.conf.json` |
| Mac release | `make dmg` ([above](#the-mac-download)) |
| Windows installer / binary only | `npm run tauri build -- --bundles nsis` / `-- --no-bundle` (skips signing, Handy [BUILD.md](../vendor/reference-apps/handy/BUILD.md)) |

## Pitfalls

- Ad-hoc signing (`-`) → every rebuild is a new app to TCC; grants look on and do nothing (Handy BUILD.md). Refuse it.
- Unsigned or differently signed helper files → fail to load under the hardened runtime ("different Team IDs"); sign every Mach-O with the app's identity.
- Running from `target/…/bundle` while rebuilding → killed with "Code Signature Invalid" when the bundle is rewritten; run the installed copy.
- Changing `identifier` → resets every OS permission and loses the WebView2 data folder and `localStorage`.
- `llama-server` without its dylibs or DLLs beside it → fails to start; ship the whole folder.
- sherpa-onnx in `shared` mode → `copy_windows_runtime_dlls` copies DLLs into `target/<profile>/` only, not the bundle; add them to `bundle.resources`.
- pyke's ONNX Runtime (`ort`'s default, x86-64-v3) on a pre-Haswell CPU → crashes in a static initializer at startup even unused ([prebuilt-binaries.mdx](../vendor/speech/ort/docs/content/misc/prebuilt-binaries.mdx)); Handy moved Windows to a baseline runtime via `ORT_LIB_LOCATION` + `ORT_PREFER_DYNAMIC_LINK` with `onnxruntime.dll` beside the exe ([Cargo.toml comment](../vendor/reference-apps/handy/src-tauri/Cargo.toml), [build.rs](../vendor/reference-apps/handy/src-tauri/build.rs)). Try it on an old CPU.
- Mixed C runtimes → Tauri (`staticVCRuntime: true`) and sherpa-onnx (`MT`) are static, but the `llama-server` DLLs import the Visual C++ runtime, so `tools/fetch_helper.py` puts it beside them (`vc_runtime`).
- `zip` instead of `ditto` → breaks a Mac bundle's signature in transit.
- A committed `signCommand` the local machine cannot run → "program not found" at bundling (Handy BUILD.md); keep signing out of the config until there is a certificate.
- Testing permissions under `tauri dev` → it runs the bare binary; `embed_plist` is re-exported ([lib.rs](../vendor/tauri/tauri/crates/tauri/src/lib.rs)) so usage strings are likely embedded, but which identity TCC attributes it to is **unverified**. Test permission flows on the installed bundle only.
- Smart App Control on Windows 11 → may block unsigned apps outright; **unverified**.

## Open questions to measure

- Which identity TCC sees for `tauri dev`'s bare binary.
- The CPU baseline of sherpa-onnx's Windows x64 ONNX Runtime.
- Whether the NSIS default template stops a running Utter before replacing files.
- Installer and installed size with the helper, its DLLs and the WebView2 bootstrapper.

## Read more

- Config: [config.rs](../vendor/tauri/tauri/crates/tauri-utils/src/config.rs) (`MacConfig`, `WindowsConfig`, `NsisConfig`, `WebviewInstallMode`, `BundleConfig::external_bin`, `WindowsBuildConfig`). Tauri: [macOS bundle](../vendor/tauri/tauri-docs/src/content/docs/distribute/macos-application-bundle.mdx), [macOS signing](../vendor/tauri/tauri-docs/src/content/docs/distribute/Sign/macos.mdx), [Windows installer](../vendor/tauri/tauri-docs/src/content/docs/distribute/windows-installer.mdx), [Windows signing](../vendor/tauri/tauri-docs/src/content/docs/distribute/Sign/windows.mdx), [sidecar](../vendor/tauri/tauri-docs/src/content/docs/develop/sidecar.mdx), [config files](../vendor/tauri/tauri-docs/src/content/docs/develop/configuration-files.mdx).
- Native libraries: [sherpa-onnx-sys build.rs](../vendor/speech/sherpa-onnx/sherpa-onnx/rust/sherpa-onnx-sys/build.rs), [ort linking](../vendor/speech/ort/docs/content/setup/linking.mdx), [ort prebuilt binaries](../vendor/speech/ort/docs/content/misc/prebuilt-binaries.mdx).
- Handy: [tauri.conf.json](../vendor/reference-apps/handy/src-tauri/tauri.conf.json), [tauri.windows.conf.json](../vendor/reference-apps/handy/src-tauri/tauri.windows.conf.json), [build.rs](../vendor/reference-apps/handy/src-tauri/build.rs), [BUILD.md](../vendor/reference-apps/handy/BUILD.md).
