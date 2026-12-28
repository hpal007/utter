# Tauri: the app shell

## Purpose

How Utter uses Tauri 2.13 as its shell: a background process with the recording overlay, which never takes focus, and a menu bar icon; a window that opens from that icon or when Utter is launched again, a debug window, onboarding and a note pop-up; IPC; state and blocking work; the capabilities ACL; plugins; the `llama-server` helper; typed bindings. The `utter` command and `settings.toml` are in [cli.md](cli.md). Packaging and signing are in [packaging.md](packaging.md), the webview in [frontend.md](frontend.md). Claims were checked against the vendored source or docs at the pinned version; anything not checked is marked **unverified**. The code and `reference/vendor/` are the truth; this guide is the map.

## Pinned versions

| Crate | Version | Checked in |
|---|---|---|
| `tauri` | 2.13.1 (tag `tauri-v2.13.1`) | [`crates/tauri`](../vendor/tauri/tauri/crates/tauri/src/lib.rs) |
| `tauri-nspanel` | 2.1.1 (crates.io) | [README](../vendor/tauri/tauri-nspanel/README.md) |
| `tauri-specta` / `specta` / `specta-typescript` | `=2.0.0-rc.30` / `=2.0.0-rc.29` / `0.0.16` | [lib.rs install section](../vendor/tauri/tauri-specta/src/lib.rs), tag `v2.0.0-rc.30` |
| Plugins | per row of the [plugin table](#plugins) | `plugins/<name>/Cargo.toml` under [tauri-plugins](../vendor/tauri/tauri-plugins/plugins/) |

tauri-specta rc.30 needs Tauri 2.13 or newer, whose command metadata it reads, specta `=2.0.0-rc.29` and specta-typescript 0.0.16; move the three together. Handy is on tauri-specta `=2.0.0-rc.21`, specta `=2.0.0-rc.22`, specta-typescript 0.0.9 and Tauri 2.11.5 ([Cargo.toml](../vendor/reference-apps/handy/src-tauri/Cargo.toml)); its specta calls differ.

## Decisions

- **The menu bar icon** (`tray/`): on the Mac our own `NSStatusItem` and `NSMenu` (`utter_platform::status_menu`), its rows views of our own, with the template image `icons/tray.png` (the app icon's mouth, in every build); `tray/mac.rs` turns what the menu shows into `Row`s, and a picked row's id comes back to `tray::act`. On Windows Tauri's tray (the `tray-icon` feature), id `utter`, the app's icon, where a click opens the window and a right click the menu; its ids start `tray:` and the app's one `on_menu_event` hands every menu event to `tray::menu_event` and `main_window::menu_event`, each taking its own. Menu text there takes `&` for a mnemonic; `&&` shows one. An open menu runs a nested loop on the main thread, so the menu is never made when it opens: a thread looks at what it shows once a second and has the main thread make it again when that changed (`run_on_main_thread`), as Handy does ([tray.rs](../vendor/reference-apps/handy/src-tauri/src/tray.rs)). Its rows are words only, with no icons: the header says what `readiness.rs` says (Ready, Loading, Paused, Not ready, or Recording 12:04) in 24 pt light type with a quieter line under it (the key to hold, the reason, the meeting's title), burnt orange (the overlay's `--attention`) while recording or with a problem, as is a problem's row, which opens Settings. It has the calendar's next meeting as one row, hidden while a meeting records: picking it reads the event again (`calendar::find`), opens its call link with `open` when it has one (`utter_platform::browser`), and starts recording through `control::answer` with the event's title (`meeting.start`'s `title`), so the meeting is named after it. Then Start or Stop meeting with the live transcript while one records (its running time in the header; the overlay shows it too, in the meeting's pill, not beside the icon), Add to today's note with its key, and Copy last dictation. A Dictation section has groups (`Row::Group`, whose choices open under it with the menu kept open): the speech model, from the speech models on this computer (`control::model_rows`, as `utter models list` reads them; picking one sets `model` only), cleanup (off, the cleanup models here, and the cloud while it is the one used), and the microphone; the one in use shows in grey at the group's right end. The key to hold is set in Settings only. A Meetings section starts with Past meetings, shown only when there is one: a group listing the last five finished meetings (`Meetings::rows` with status `done`, read on the thread with the slow reads, when the menu opens and once a minute), newest first, each with its title and, on a second quieter line, when it was ("Today 15:00", "Yesterday 09:30", "Mon 9 Dec") and its gist, then All meetings…; these choices (`Choice::closes`) close the menu and open the meeting's page (`main_window::open_on` with `meeting:<id>`) or the Meetings page. It has Ask to record calls as a switch (`Row::Switch`, flipped with the menu kept open) and the summary's writer. A setting picked there is saved through `control::answer`, as `utter config` saves it, so a value refused is refused the same way and shows on the overlay. The footer has word buttons for Open Utter (the window on the page it was left on, `main_window::LAST`, kept by the window in its storage) and Settings (`main_window::open`), the version, and a quieter Quit. On Windows the menu has the status line, the next meeting's line (joining it as the Mac's row does, the link opened with `ShellExecuteW` through `utter_platform::browser`; hidden while a meeting records), Start or Stop meeting and the live transcript, Add to today's note, Past meetings, Copy last dictation, a submenu each for the speech model, cleanup, the microphone and the meeting summary, Open Utter, Settings and Quit, with a row to sign in to Claude again under the status line while Claude Code's sign-in has expired; it leaves out what runs on macOS only (the call prompt) and the recording's clock, since a menu made again each second would close one being read. Opening Utter again (the Dock, Finder) brings the window back the same way; a problem's row opens Settings (`main_window::open_on`).
- **The note pop-up** (`note_window.rs`, label `note`, `note.html`): a floating window (always on top, on every space, over a full-screen app too) that makes Utter the active app when it shows, as a normal window does. It is not a non-activating panel: with one, the system names the app that was in front as the active app while Utter's window has the keyboard, and other apps that check the two agree before they paste (another dictation tool) refuse to type into it. ⌥S, Esc and × hide it and give the keyboard back to the app whose window is in front (`return_keyboard`), unless one of Utter's own windows had it when the pop-up showed; made the first time ⌥S (`shortcuts.note`, the matcher's `Role::Note`, default Option+S, which the key listener consumes) or `note.open` shows it, hidden after, never closed. It hides when it loses the keyboard. Where it was left and its size are kept in `note-window.json` beside the notes, written as it hides (a temporary file renamed over it); it comes back there unless no connected screen shows enough of its top bar to drag it by, and then shows in the middle. Day notes are `notes/YYYY-MM-DD.txt` (`notes.rs`, written by a rename; an empty note deletes its file) with `note-changed {date}` after each save. Its `ask` is allowed as the window's is.
- **Five windows**: the overlay (`overlay.rs`, label `overlay`, `overlay.html`), the window (`main_window.rs`, label `main`, `main.html`: its pages and Settings), the debug window (the same module, label `debug`, `debug.html`), onboarding (the same module, label `onboarding`, `onboarding.html`, 440 × 360 pt and not resized) and the note pop-up (above). The window, the debug window and onboarding are made when they open and gone when they close, and the Dock icon shows while any of them is open. At `RunEvent::Ready`, when something stops a dictation, onboarding opens in place of Settings until it is finished once: `onboarding_done` writes `onboarding-done` in the app's local data folder. Its Try it box gets dictation as the window does (`focused_own_window`). The window opens from the menu bar icon, on the Mac's `RunEvent::Reopen` (Utter launched again from Finder, Spotlight or the Dock), on a second launch the single-instance plugin catches (Windows), and at `RunEvent::Ready` while `readiness.rs` says a dictation could not start. It follows the app's appearance, with no theme of its own (see Pitfalls), made hidden and shown once its ground is set for that appearance; on the Mac its title bar is see-through (`TitleBarStyle::Overlay`, title hidden) and a `data-tauri-drag-region` strip moves it. `ExitRequested { code: None }` is prevented, so the overlay hiding never quits; `utter stop` and the window's Quit exit with a code ([app.rs](../vendor/tauri/tauri/crates/tauri/src/app.rs)).
- **macOS: an Accessory app from launch**: the policy set between `build()` and `run()`, plus `LSUIElement` true in `src-tauri/Info.plist`, and Tauri's default menu off (`Builder::enable_macos_default_menu(false)`). **Regular only while the window or the debug window is open** (a Dock icon, Cmd+Tab, the menu bar), with menus of its own: the app's (Hide, Hide Others, Show All, Quit), Edit and Window; Quit is a `MenuItem` that calls `AppHandle::exit(0)`, as `utter stop` does. Setting the policy in `setup` is a runtime demotion that left a Dock icon on hidden launches (Handy #1787); whether tao's launch policy overrides `LSUIElement` is **unverified**, so do both.
- **One overlay window, sized for the largest state, never resized**, reused for every state (Handy's [overlay.rs](../vendor/reference-apps/handy/src-tauri/src/overlay.rs)). Utter's is 476 × 170: room for a panel of 420 × 114 and 28 pt of shadow on each side; the panel is centred across it and anchored 28 pt from its bottom edge (its top edge while it floats in the screen's upper half, so it grows away from the screen's edge). It floats where it was dropped (`overlay_place`, its middle across and its nearer edge down, in thousandths of the screen's usable area, kept at least 14 pt inside it), at the bottom middle until it is dragged; and the rest is transparent and click-through; the panel itself takes clicks only while the pointer is over it and it offers something to click or rests, to be dragged. Created hidden in `setup` so it appears instantly; while nothing goes on it shows the resting pill, or hides with `resting_pill` off. The page calls `overlay_ready` once it listens, as the resting pill shows from launch.
- **Overlay recipe per OS** (below): macOS a non-activating `NSPanel` through tauri-nspanel; Windows a topmost tool window made no-activate with Win32. An overlay that activates takes the synthetic paste. Both are `content_protected(true)`, so screen captures and sharing leave it out.
- **Every command `async`** except trivial getters: a non-async command runs on the main thread, which also runs the overlay ([calling-rust.mdx](../vendor/tauri/tauri-docs/src/content/docs/develop/calling-rust.mdx)).
- **Streams use `emit_to`, throttled to ~30 Hz and stopped while the overlay is hidden**: `emit` is one `eval` per webview, and per-buffer IPC grew WebKit memory without bound (Handy #1279, wry #1489). The level goes every 33 ms from a dictation's own meter thread (`Meter` in `dictation.rs`), which reads the microphone's newest chunk level (`MicCapture::level_tap`) and shows it only while the recording is shown (`overlay::set_listening`): the worker's loop waits while the speech model reads a chunk, and the overlay's wave stood still.
- **A capability per kind of window**: `default.json` for the overlay, `main.json` for the window, the debug window and the note pop-up; a window that matches no capability has no IPC at all.
- **OS work is Rust, not a plugin permission handed to the webview**; `utter` reaches the app over its own socket, not Tauri's IPC ([cli.md](cli.md)).
- **tauri-specta 2.0 rc, all three crates pinned with `=`**: 1.x is for Tauri 1, and the rc line breaks between releases ([README](../vendor/tauri/tauri-specta/README.md), [lib.rs](../vendor/tauri/tauri-specta/src/lib.rs)).
- **A command that can fail returns `Result<T, String>`**, the message as the person reads it. `ask` answers with the socket's `Reply`, whose `ErrorKind` a caller can branch on.
- **`llama-server` is started with `std::process::Command`, not tauri-plugin-shell** ([below](#the-llama-server-helper)).

## The process

```rust
let app = tauri::Builder::default()
    .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| main_window::open_on(app, main_window::LAST))) // registered first
    // setup (the overlay, the socket), invoke_handler ...
    .build(tauri::generate_context!())?;
#[cfg(target_os = "macos")]
app.set_activation_policy(tauri::ActivationPolicy::Accessory); // between build() and run()
app.run(|_handle, event| match event {
    tauri::RunEvent::ExitRequested { code: None, api, .. } => api.prevent_exit(), // `utter stop` passes a code
    tauri::RunEvent::Ready => main_window::open_if_needed(app),      // after the policy above
    #[cfg(target_os = "macos")]
    tauri::RunEvent::Reopen { .. } => main_window::open(app),       // launched again
    tauri::RunEvent::Exit => {
        // close the meeting and the helpers, then Tauri's own cleanup, and never back to tao
        app.cleanup_before_exit();
        utter_engines::exit_now(0) // `_exit`: no C++ static destructors
    }
    _ => {}
});
```

- `App::set_activation_policy` and `prevent_exit` in [app.rs](../vendor/tauri/tauri/crates/tauri/src/app.rs); Handy's `apply_startup_activation_policy` in [lib.rs](../vendor/reference-apps/handy/src-tauri/src/lib.rs); `Info.plist` merging in [config.rs `info_plist`](../vendor/tauri/tauri/crates/tauri-utils/src/config.rs).
- Theme: `set_theme` is app-wide on macOS, title bar only on Windows ([window/mod.rs](../vendor/tauri/tauri/crates/tauri/src/window/mod.rs)); the webview's palette is in [frontend.md](frontend.md#design-tokens).

## The recording overlay

**macOS: tauri-nspanel.** Register `tauri_nspanel::init()`; `PanelBuilder` makes a Tauri window and converts it, so `get_webview_window("overlay")` still works (Handy's [overlay.rs](../vendor/reference-apps/handy/src-tauri/src/overlay.rs), trimmed; API in [builder.rs](../vendor/tauri/tauri-nspanel/src/builder.rs)):

```rust
tauri_nspanel::tauri_panel! { panel!(OverlayPanel { config: { can_become_key_window: false, is_floating_panel: true } }) }

let panel = PanelBuilder::<_, OverlayPanel>::new(app, "overlay")
    .url(tauri::WebviewUrl::App("overlay.html".into()))
    .size(tauri::Size::Logical(tauri::LogicalSize { width: 476.0, height: 170.0 }))
    .level(PanelLevel::Status)
    .has_shadow(false).transparent(true)
    .no_activate(true) // Prohibited policy while building, then restored; needs the main thread
    .style_mask(StyleMask::empty().borderless().nonactivating_panel())
    .collection_behavior(CollectionBehavior::new().can_join_all_spaces().full_screen_auxiliary())
    .with_window(|w| w.decorations(false).transparent(true).focusable(false).content_protected(true))
    .build()?; // tauri::Result<Arc<dyn Panel<R>>>
panel.hide();
```

- Build in `setup`; `no_activate` only takes effect with a `MainThreadMarker`. Wrap every panel call (show, hide, move, `set_ignores_mouse_events`) in `app.run_on_main_thread` ([panel.rs](../vendor/tauri/tauri-nspanel/src/panel.rs); runs inline when already there, [tauri-runtime-wry `send_user_message`](../vendor/tauri/tauri/crates/tauri-runtime-wry/src/lib.rs)).
- Show with the panel's `show()` (`orderFrontRegardless`), fetched by `ManagerExt::get_webview_panel("overlay")` ([lib.rs](../vendor/tauri/tauri-nspanel/src/lib.rs)); what the Tauri window's `show()` sends to AppKit is **unverified**.
- Level: `Status` (25) with `full_screen_auxiliary`, as Handy does. Move to `PanelLevel::ScreenSaver` (1000) if it hides behind a full-screen app or on a Space switch.
- Click-through (`ignores_mouse_events(true)`) except over the panel while it offers something: a thread checks the pointer 20 times a second against the panel and switches `set_ignore_cursor_events` on the main thread; `accept_first_mouse(true)` lets the first click reach the page.

**Windows: topmost, no-activate tool window.** What tao does with `focusable(false)` is **unverified** (tao is not vendored), so make it explicit:

```rust
let w = tauri::WebviewWindowBuilder::new(app, "overlay", tauri::WebviewUrl::App("overlay.html".into()))
    .inner_size(476.0, 170.0).decorations(false).transparent(true).shadow(false).resizable(false)
    .always_on_top(true).skip_taskbar(true).focusable(false).focused(false).visible(false)
    .content_protected(true) // tao: SetWindowDisplayAffinity; on the Mac, a sharing type of none
    .build()?;
let hwnd = w.hwnd()?;
unsafe {
    use windows::Win32::UI::WindowsAndMessaging::*;
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | (WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) as isize); // no activation, not in Alt+Tab
    let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED); // style changes apply only now
}
// To show: ShowWindow(hwnd, SW_SHOWNA), then re-assert HWND_TOPMOST with SWP_NOACTIVATE.
```

- `SW_SHOWNA` shows without activating ([ShowWindow](../vendor/windows/win32-api-ref/sdk-api-src/content/winuser/nf-winuser-showwindow.md)); what Tauri's `show()` passes is **unverified**. Handy re-asserts topmost because `always_on_top` alone "can be overridden" (`force_overlay_topmost`).
- Click-through: `set_ignore_cursor_events(true)`; its Win32 implementation is **unverified**.
- Place with one `SetWindowPos(…, SWP_NOACTIVATE | SWP_NOZORDER)` in the target monitor's physical pixels, again after showing; scale the size by `HKCU\Software\Microsoft\Accessibility\TextScaleFactor`, which WebView2 applies as zoom (Handy `place_windows_overlay`).

**The capsule.** The webview draws the pill itself, an opaque ground with its hairline and shadow inside the window's 28 pt margin, on both OSes; the window stays transparent. It reports each new size through the `overlay_capsule` command, which Rust keeps for the pointer test and to keep the window on screen; the panel hides 260 ms after the fade-out starts unless shown again.

**Both OSes**: place on the screen under the pointer every time the overlay shows and at each new message while shown (a dictation's steps stay on one screen), with `monitor_from_point()`: on macOS the pointer from CoreGraphics in points (tao's `cursor_position()` is in pixels at the main display's scale, wrong on a second display), on Windows `GetCursorPos` in pixels, both from any thread (`utter_platform::pointer`); anchored to `Monitor::work_area()` on macOS to clear the Dock ([app.rs](../vendor/tauri/tauri/crates/tauri/src/app.rs), [window/mod.rs](../vendor/tauri/tauri/crates/tauri/src/window/mod.rs)); do geometry on the main thread (Handy `show_overlay_state`); hide after the fade only if a generation counter still matches (Handy `OVERLAY_SHOW_GENERATION`).

## IPC, state and blocking work

| Use | Mechanism |
|---|---|
| The overlay asks Rust (its look, the panel's size, a click on it) | Commands, typed by tauri-specta (`overlay_look`, `overlay_capsule`, `overlay_drag`, `overlay_call_record` and the rest) |
| Rust tells the overlay what to show | Event sent with `emit_to(&app, "overlay")`: `OverlayState`, `OverlayLook` |
| The window, the debug window and the note pop-up ask the app | One command, `ask`: the socket's own `protocol::Command`, answered by the socket's own `control::answer`; a long job's progress on a `Channel<Update>` |
| Rust tells the window | Events: `MeetingRecording`, `MeetingDeleted`, `OverlayLook` (the theme), `show-page` |
| What `ask` does not cover | Small commands of their own: `app_icon`, `models_pick_file`, `note_hide`, `note_open_on`, `note_meeting_notes` |
| `utter` asks the app | Not Tauri: the local socket ([cli.md](cli.md)) |

- A `Channel` message under 8 KiB of JSON (1 KiB raw) is still an `eval`; larger ones are fetched ([channel.rs](../vendor/tauri/tauri/crates/tauri/src/ipc/channel.rs) `MAX_JSON_DIRECT_EXECUTE_THRESHOLD`). Only throttling makes small messages cheap.
- An event sent before the page listens is lost: the overlay asks for its look at load.
- `app.manage(T)` once per type, `State<'_, T>` in commands (`app.state::<T>()` gives the same `State` to code that is not a command, as `answers.rs` does for `utter`); Tauri wraps state in an `Arc`, and a std `Mutex` is right unless a guard crosses `.await` ([state-management.mdx](../vendor/tauri/tauri-docs/src/content/docs/develop/state-management.mdx)).
- Blocking work (model load, inference, SQLite, hashing) goes to `tauri::async_runtime::spawn_blocking`, whose handle resolves to `tauri::Result<T>` ([async_runtime.rs](../vendor/tauri/tauri/crates/tauri/src/async_runtime.rs)); audio and speech have their own threads ([audio.md](audio.md)).

## Capabilities

```json
// src-tauri/capabilities/default.json
{ "$schema": "../gen/schemas/desktop-schema.json", "identifier": "default",
  "windows": ["overlay"], "permissions": ["core:event:allow-listen", "core:event:allow-unlisten"] }
```

- The overlay only listens to events and calls its own commands, so it gets only `listen` and `unlisten`, not `core:default` (which adds the tray, menus, image files by path and more; read its list in `gen/schemas/acl-manifests.json`). The window, the debug window and the note pop-up (`main.json`) get `core:window:allow-start-dragging`, for the strip that moves them, and `listen` and `unlisten`; `ask` checks that one of those three is calling it.

- Every file in `src-tauri/capabilities/` is enabled until `app.security.capabilities` lists some; then only those ([capabilities.mdx](../vendor/tauri/tauri-docs/src/content/docs/security/capabilities.mdx), [config.schema.json](../vendor/tauri/tauri/crates/tauri-cli/config.schema.json)).
- App commands are allowed for every window by default; narrowing them takes `tauri_build::AppManifest::commands` in `build.rs`; not worth it while the overlay loads only bundled code.
- `gen/schemas` is generated by the build and gitignored (Handy [.gitignore](../vendor/reference-apps/handy/src-tauri/.gitignore)). `core:default`'s contents are not vendored: read them from `gen/schemas` after a build.

## Plugins

| Plugin | Version | Verdict | Why |
|---|---|---|---|
| single-instance | 2.5.5 | **Use; register first** | A second launch opens the window in the running copy; "must be the first one to be registered" ([single-instance.mdx](../vendor/tauri/tauri-docs/src/content/docs/plugin/single-instance.mdx)). No permission |
| dialog | 2.9.0 | **Use, from Rust only** | The file picker for adding a cleanup model (`added_models.rs`, `blocking_pick_file`); no webview permission. Its version must link the same gtk as Tauri's, though only Linux uses it: Cargo allows one (2.9.0 and Tauri 2.13 both link gtk 0.19) |
| store | 2.5.1 | **Not used** | Settings are `settings.toml`, written by `utter-common` |
| log | 2.10.2 | **Not used** | Logging is `tracing` to stdout |
| global-shortcut | 2.4.1 | **Not used** | Key + modifiers only, no modifier-only holds (Right Option, Fn); hotkeys are `handy-keys` ([os-integration.md](os-integration.md)) |
| autostart | 2.7.0 | **Not used** | `utter_platform::startup` writes the `Run` value on Windows and uses `SMAppService` on the Mac, where the plugin's LaunchAgent shows under the developer's name in Login Items (Handy #337) |
| opener, window-state, positioner, clipboard-manager, notification, os, process, fs | | **Not used** | Rust covers each, or no window needs it |
| macos-permissions | 2.3.0 | **Not used** | Permissions are checked in `utter-platform` |
| shell | | **Not a dependency** | `llama-server` is started with `std::process` ([below](#the-llama-server-helper)) |
| updater | | **Not now** | The app says a new version is out ([packaging.md](packaging.md#publishing-a-version)); installing it is by hand |

A plugin used from the webview would need its JS package `@tauri-apps/plugin-<name>` at the crate's version; none is.

## The `llama-server` helper

- It ships with its libraries as bundle resources, copied from `vendor/llama-b<n>/<os>/` to `helpers/llama/` (`tauri.macos.conf.json`, `tauri.windows.conf.json`); a development build without them runs the copy in `vendor/` (`helper_binary` in `cleanup.rs`). Tauri does not sign resources, so `make app` signs them first.
- **Started with `std::process::Command`** from that path, not through tauri-plugin-shell. Windows: assigned to a Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, so the kernel kills it when the app dies. macOS: a pid file, and at launch a helper left over from a crash is stopped. Its stdin, stdout and stderr are `Stdio::null()`, so an unread pipe can never stall it ([llm-cleanup.md](llm-cleanup.md)).
- Why not the shell plugin: it kills only JS-spawned children, its Windows job object lacks kill-on-close, and its capacity-1 output channel stalls a child nobody reads. Details, flags, ports, health checks and the spawn recipe: [llm-cleanup.md](llm-cleanup.md).

## Typed bindings (tauri-specta)

```rust
use specta_typescript::Typescript;
use tauri_specta::{collect_commands, collect_events, Builder, ErrorHandlingMode};

let specta = Builder::<tauri::Wry>::new()
    .error_handling(ErrorHandlingMode::Result) // the default is Throw
    .commands(collect_commands![overlay::overlay_look, overlay::overlay_capsule])
    .events(collect_events![overlay::OverlayState, overlay::OverlayLook]);
// `bindings_are_current` (lib.rs's test) compares the export with src/bindings.ts; UPDATE_BINDINGS=1 rewrites it
tauri::Builder::default()
    .invoke_handler(specta.invoke_handler())
    .setup(move |app| { specta.mount_events(app)?; Ok(()) }) // required for events
```

- Commands carry only `#[tauri::command]`: tauri-specta reads their names, arguments and docs from Tauri's own metadata. Events derive `Serialize, Deserialize, Clone, specta::Type, tauri_specta::Event` (feature `derive`) and are sent with `.emit(&app)` or `.emit_to(&app, "overlay")` ([event.rs](../vendor/tauri/tauri-specta/src/event.rs)); the webview uses `events.x.listen(…)` or `events.x(window).listen(…)`. API: [builder.rs](../vendor/tauri/tauri-specta/src/builder.rs), [lib.rs](../vendor/tauri/tauri-specta/src/lib.rs), [example](../vendor/tauri/tauri-specta/examples/app/src-tauri/src/main.rs).
- Set `.error_handling(ErrorHandlingMode::Result)` on the builder, as `specta_builder` does: a `Result<T, E>` command then resolves to `{ status: "ok"; data } | { status: "error"; error }`. The default, `Throw`, types the command as `T` and rejects instead ([builder.rs](../vendor/tauri/tauri-specta/src/builder.rs), `ErrorHandlingMode`).
- `.typ::<T>()` adds a type no command mentions (the socket's replies the window reads); `.constant(name, value)` exports a constant (`SYSTEM_MICROPHONE`). `bindings.ts` is committed and checked by a test, not written at run time.

## Pitfalls

- A `PanelBuilder` overlay without `.with_window(|w| w.decorations(false)…)` starts as a titled window; switching it to the borderless panel mask then aborts the launch ("Cannot remove an observer <WKWindowVisibilityObserver> for the key path contentLayoutRect") → create the window borderless, as Handy does ([overlay.rs](../vendor/reference-apps/handy/src-tauri/src/overlay.rs)).

- `cargo test` on Windows → the app crate's test binary dies with `STATUS_ENTRYPOINT_NOT_FOUND` (0xc0000139) without a Common Controls 6 manifest, as it links code that needs one. `build.rs` turns tauri-build's manifest off and links the same file (`src-tauri/windows-app-manifest.xml`, copied from tauri-build) into every binary. tauri-build 2.8 links its own into every binary too, so ours could go once a Windows build has shown that its tests start without it.
- Sync command → runs on the main thread and freezes the overlay; default to `async`, and an async command with a borrowed argument (`State<'_, T>`, `&str`) must return `Result` ([calling-rust.mdx](../vendor/tauri/tauri-docs/src/content/docs/develop/calling-rust.mdx)).
- Main thread waiting on a worker that calls a window getter (`inner_size`, `scale_factor`, `is_visible`) → deadlock; getters block on the main thread ([tauri-runtime-wry `window_getter!`](../vendor/tauri/tauri/crates/tauri-runtime-wry/src/lib.rs)).
- Activation policy set in `setup` → Dock icon on hidden and login launches (Handy #1787); set it between `build()` and `run()`.
- An app with no window quits when Tauri thinks the last one closed → prevent `ExitRequested { code: None }`, and quit with `AppHandle::exit(0)`.
- Window missing from every capability → no IPC, not even `listen`, failing silently ([capabilities.mdx](../vendor/tauri/tauri-docs/src/content/docs/security/capabilities.mdx)).
- Wrong `State<T>` type → not a compile error: the invoke fails with "state not managed for field", `Manager::state()` panics ([state-management.mdx](../vendor/tauri/tauri-docs/src/content/docs/develop/state-management.mdx)).
- `emit` per audio buffer → one `eval` per webview and unbounded WebKit memory (Handy #1279); throttle to ~30 Hz, target one window, skip while hidden ([overlay.rs `emit_levels`](../vendor/reference-apps/handy/src-tauri/src/overlay.rs)).
- Expecting events to be low-latency → payloads are JSON strings "not designed for low latency or high throughput" ([calling-frontend.mdx](../vendor/tauri/tauri-docs/src/content/docs/develop/calling-frontend.mdx)); small channel messages are still `eval`.
- Command argument names → arrive as camelCase JSON mapped to snake_case Rust unless `rename_all` says otherwise ([calling-rust.mdx](../vendor/tauri/tauri-docs/src/content/docs/develop/calling-rust.mdx)).
- tauri-nspanel call off the main thread → undefined behaviour despite `Send + Sync`; always `run_on_main_thread` ([panel.rs](../vendor/tauri/tauri-nspanel/src/panel.rs)).
- `WS_EX_NOACTIVATE` alone → a click can still activate unless `WM_MOUSEACTIVATE` returns `MA_NOACTIVATE`, and Tauri gives no window-procedure hook; the overlay subclasses its window (`SetWindowSubclass`) to answer `MA_NOACTIVATE`; measure on Windows that a click leaves the focused field focused ([CreateWindowExW](../vendor/windows/win32-api-ref/sdk-api-src/content/winuser/nf-winuser-createwindowexw.md), [WM_MOUSEACTIVATE](../vendor/windows/win32-docs/desktop-src/inputdev/wm-mouseactivate.md)).
- Alt pressed alone in one of our windows → Windows puts it in menu mode and `DefWindowProc` does not return, so `app.exit` waits too (the smoke run of 26 Dec 2026: `utter stop` timed out after Right Alt was picked as the key); `utter_platform::window::ignore_lone_alt` drops that `WM_SYSCOMMAND`.
- Tauri's `set_ignore_cursor_events`, `show` or `hide` on the Windows overlay once `show_without_activating` showed it → tao keeps its own record of the window's flags, in which it is hidden, and writes it back with `SW_HIDE` (the resting pill went for good when the pointer passed over it, 26 Dec 2026); use `utter_platform::window::let_clicks_through` and `hide`.
- `SetWindowLongPtrW` without `SetWindowPos` → style change not applied ([SetWindowLongPtrW](../vendor/windows/win32-api-ref/sdk-api-src/content/winuser/nf-winuser-setwindowlongptrw.md)).
- Logical positions across monitors with different DPI → tao converts with the current monitor's DPI and `WM_DPICHANGED` undoes the placement; use physical pixels and `SetWindowPos` ([overlay.rs `place_windows_overlay`](../vendor/reference-apps/handy/src-tauri/src/overlay.rs)).
- `HWND` type mismatch → `hwnd()` returns the type from Tauri's own `windows` crate; use the version Tauri resolves (Handy: 0.61.3 on 2.11.5) or rebuild from the raw pointer ([window/mod.rs](../vendor/tauri/tauri/crates/tauri/src/window/mod.rs)).
- A delayed hide from the last take → hides the next take's overlay; check a generation counter.
- Sending the capsule's size from the webview's every animation frame → 30 to 60 IPC messages a second; send only the target size.
- Hidden webviews are throttled → `background_throttling(Disabled)` works on macOS 14+ only, not Windows ([webview_window.rs](../vendor/tauri/tauri/crates/tauri/src/webview/webview_window.rs), [`BackgroundThrottlingPolicy`](../vendor/tauri/tauri/crates/tauri-utils/src/config.rs)); measure the first frame after an hour hidden.
- `macOSPrivateApi` / `macos-private-api` → no-ops since 2.12.1; transparent windows work without them (Handy still sets them on 2.11) ([lib.rs](../vendor/tauri/tauri/crates/tauri/src/lib.rs)).
- Spawning `llama-server` through the shell plugin → survives app exit and crashes, and an unread output channel stalls it; use `std::process` ([llm-cleanup.md](llm-cleanup.md)).
- tauri-specta 1.x, unpinned 2.0 rcs, or Handy's rc.21 calls → wrong Tauri major or a break between releases; pin all three with `=`. `Typescript::default().bigint(BigIntExportBehavior::Number)` is the old API; specta still forbids large integers by default with `Builder::dangerously_cast_bigints_to_number()` as the opt-out. Prefer `i32`/`u32`/`f64`; send an `i64` id as a string.
- `serde_json::Value` in a type specta exports (its `serde_json` feature) → the bindings test overflows its stack: rc.25's `Value` refers to itself without end. Type the field `#[specta(type = specta_typescript::Unknown)]` (`unknown` in TypeScript), as `Reply.data` and `ask`'s `Update` are.
- `WebviewWindowBuilder::theme` on the Mac → tao sets the theme app-wide (`set_ns_theme`); the window sets none and its page follows the appearance through `color-scheme`.
- `PredefinedMenuItem::quit` → AppKit's `terminate:` ends the process without `RunEvent::Exit`, so the helpers and a recording meeting are not closed; Quit is a `MenuItem` that calls `AppHandle::exit(0)`.
- Returning from `RunEvent::Exit` → tao calls `std::process::exit`, whose C++ static destructors (ONNX Runtime's, sherpa-onnx's) run while a transcript or a dictation may still be inside them, and the quit crashes (SIGABRT from a C++ exception unwinding into Rust, or SIGSEGV); [app.rs](../vendor/tauri/tauri/crates/tauri/src/app.rs) runs `cleanup_before_exit` after the callback, so the callback runs it, then `utter_engines::exit_now`.
- A webview's text fields on the Mac with no Edit menu → Cmd+C, Cmd+V and Cmd+A do nothing, as WebKit takes them from the menu's key equivalents (**unverified** here; the window's menus have Edit).
- Expecting a typed command to reject → with `ErrorHandlingMode::Result` it resolves to `{ status: "error" }`; only a JavaScript `Error` (not a value the command returned) is rethrown. Dropping the `.error_handling` call switches to the default, `Throw`, and every `result.status` check breaks.
- A type with different serialize and deserialize shapes (`#[serde(default)]`, `skip_serializing_if`) → emitted as `T_Serialize` / `T_Deserialize`, and the bare `T` is their union, whose optional fields admit `undefined`. What the webview reads from Rust (a reply, an event) is the `_Serialize` shape: import it as `type Mic_Serialize as Mic`. What it sends (`Command_Deserialize`) is the `_Deserialize` one. `disable_serde_phases()` turns the split off (lib.rs, "Phase-specific types").
- Event name surprises → the kebab-cased type name unless `#[tauri_specta(event_name = "…")]` ([macros/src/lib.rs](../vendor/tauri/tauri-specta/macros/src/lib.rs)).
- Exporting bindings inside `src-tauri/` → the dev watcher rebuilds on its own output (the 1.x README warned of a loop).

## Open questions to measure

- Does the Mac send `applicationShouldHandleReopen` to a running `LSUIElement` app opened again from Finder or Spotlight, so the window opens?

- Does tao override `LSUIElement`? Launch hidden and check no Dock icon shows.
- The menu bar icon's menu made again while it is open: does the open one stay as it was, and does an item clicked in it still act?
- Windows overlay: does `show()` with `focusable(false)` alone steal focus from Notepad, Word, a browser field, Teams; then with `WS_EX_NOACTIVATE` + `SW_SHOWNA`.
- `PanelLevel::Status` vs `ScreenSaver` over a full-screen app and across Spaces.
- Does the Mac panel keep its sharing type of none after tauri-nspanel turns the window into a panel?
- Overlay first-frame latency after a long hidden period, both OSes.
- `core:default`'s exact contents (from `gen/schemas`).

## Read more

- Tauri API doc comments: [crates/tauri/src](../vendor/tauri/tauri/crates/tauri/src/); every config key: [config.rs](../vendor/tauri/tauri/crates/tauri-utils/src/config.rs).
- Guides: [calling-rust](../vendor/tauri/tauri-docs/src/content/docs/develop/calling-rust.mdx), [calling-frontend](../vendor/tauri/tauri-docs/src/content/docs/develop/calling-frontend.mdx), [state-management](../vendor/tauri/tauri-docs/src/content/docs/develop/state-management.mdx), [capabilities](../vendor/tauri/tauri-docs/src/content/docs/security/capabilities.mdx), [permissions](../vendor/tauri/tauri-docs/src/content/docs/security/permissions.mdx), [CSP](../vendor/tauri/tauri-docs/src/content/docs/security/csp.mdx).
- Plugins: [plugins-workspace](../vendor/tauri/tauri-plugins/plugins/) (each `permissions/` folder lists its names). Overlay: [tauri-nspanel](../vendor/tauri/tauri-nspanel/src/) and its [examples](../vendor/tauri/tauri-nspanel/examples/), [NSPanel](../vendor/macos/apple-docs/appkit__nspanel.md), [SetWindowPos](../vendor/windows/win32-api-ref/sdk-api-src/content/winuser/nf-winuser-setwindowpos.md).
- Handy, the working example: [lib.rs](../vendor/reference-apps/handy/src-tauri/src/lib.rs), [overlay.rs](../vendor/reference-apps/handy/src-tauri/src/overlay.rs), [capabilities](../vendor/reference-apps/handy/src-tauri/capabilities/).
