# Talking to the OS around the text field

## Purpose

What Utter does with the OS around the person's text field, on macOS and Windows: the global shortcut (hold, toggle, double tap, bare modifiers such as Right Option), secure input, putting text into the focused field, reading text around the cursor, the front app, permissions, and which thread each call runs on. APIs were checked against the vendored source or docs at the versions below; anything not checked says **unverified**. The code and `reference/vendor/` are the truth. Paths: `../vendor/...` is the pinned upstream copy (`make docs`).

## Pinned versions

| Piece | Pin ([stack.md](stack.md)) | Vendored | Note |
|---|---|---|---|
| `handy-keys` | 0.3.6 | commit `ac7ffc3` ([source](../vendor/input/handy-keys/src/)) | The commit the published crate names; the repo has no tags. Pulls `windows` 0.58. |
| `rdev` (rustdesk-org fork) | not used | `master` @ `0904f23` | Handy declares it ([Cargo.toml](../vendor/reference-apps/handy/src-tauri/Cargo.toml)) but no file in `src-tauri/src` uses it. |
| `global-hotkey` | 0.8.0 (via the plugin) | tag `global-hotkey-v0.8.0` | |
| `tauri-plugin-global-shortcut` | 2.4.1 | `v2` branch, `Cargo.toml` 2.4.1 | Depends on `global-hotkey = "0.8"`. |
| `enigo` | 0.6.1 | `main` @ `a88d9b7` | `main` is past 0.6.1 ([CHANGES.md](../vendor/input/enigo/CHANGES.md): `set_dpi_awareness`, `delay`, `linux_delay` removed); read 0.6.1's docs for those. Pulls `windows` 0.61.3. |
| `arboard` | 3.6.1 | tag `v3.6.1` | Exact. |
| `x-win` | 5.8.0 (listed, not recommended) | `main` @ `5030606` | Vendored `Cargo.toml` says `0.0.0` (napi-managed); uses `windows` 0.62.2. |
| `uiautomation` | 0.25.1 | `main` @ `bcabe14`, `Cargo.toml` 0.25.1 | Exact. |
| `tauri-plugin-macos-permissions` | 2.3.0 | tag `v2.3.0` | Exact. |
| `tauri` | 2.13.1 | tag `tauri-v2.13.1` | |
| `windows` | 0.101.0 | `windows-rs` tag `101` ([sample](../vendor/windows/windows-rs/crates/samples/windows/uiautomation/src/main.rs)) | `BSTR` and `HSTRING` have no `Display`: decode them (`text_of` in `context/windows.rs`, `HSTRING::to_string_lossy`). `VARIANT` and `PROPVARIANT` do not clear themselves on drop. Three `windows` versions coexist (0.58 handy-keys; 0.62 Tauri, cpal and wasapi; 0.101 ours): fine while no COM pointer or handle crosses between them, so a window's handle comes from Tauri as an `isize`. |
| `objc2` + framework crates | 0.6.x / 0.3.2 | README and examples only | Topic docs not fetched; `objc2-application-services` (AX) not vendored, so its Rust names are **unverified**. |
| Apple pages | 2026-10-12 | [apple-docs](../vendor/macos/apple-docs/) | Event taps, AX, pasteboard, permissions. |
| Win32 docs | `docs` branch | [win32-docs](../vendor/windows/win32-docs/desktop-src/), [win32-api-ref](../vendor/windows/win32-api-ref/sdk-api-src/content/) | Hooks, clipboard, UIA, SendInput. |

## How Utter does it

### 1. Hotkeys

Decision: `handy-keys` for every dictation shortcut on both OSes via `KeyboardListener::new_with_blocking`, feeding the shortcut matcher in `utter-core`; Carbon's `RegisterEventHotKey`, called directly, only for the secure-input fallback on macOS; `rdev` not used. Only `handy-keys` does bare-modifier holds with left/right on both OSes, consumes the key, and carries Handy's field fixes; `rdev`'s `listen` runs on the main run loop, cannot consume, never re-enables a disabled tap.

| | `handy-keys` | `rdev` (fork) | `global-hotkey` / plugin |
|---|---|---|---|
| macOS | `CGEventTap`, session, active, own thread's run loop ([listener.rs](../vendor/input/handy-keys/src/platform/macos/listener.rs)) | HID tap, `ListenOnly`, on `CFRunLoopGetMain()` ([listen.rs](../vendor/input/rdev/src/macos/listen.rs)) | Carbon `RegisterEventHotKey` ([macos/mod.rs](../vendor/input/global-hotkey/src/platform_impl/macos/mod.rs)) |
| Windows | `WH_KEYBOARD_LL` + `WH_MOUSE_LL`, own thread and message loop ([listener.rs](../vendor/input/handy-keys/src/platform/windows/listener.rs)) | `WH_KEYBOARD_LL` + `GetMessageA` ([windows/listen.rs](../vendor/input/rdev/src/windows/listen.rs)) | `RegisterHotKey`; release by polling `GetAsyncKeyState` every 50 ms ([windows/mod.rs](../vendor/input/global-hotkey/src/platform_impl/windows/mod.rs)) |
| Bare modifier, left/right | yes: `"OptRight"`, `"ropt"`, `"ralt"`, `"altgr"`, `"fn"` ([modifiers.rs](../vendor/input/handy-keys/src/types/modifiers.rs)) | events only ([keycodes](../vendor/input/rdev/src/keycodes/macos.rs)) | no: always a `Code` ([hotkey.rs](../vendor/input/global-hotkey/src/hotkey.rs)); no sides ([secure_input.rs](../vendor/reference-apps/handy/src-tauri/src/secure_input.rs)) |
| Consume | yes, per blocking set | `grab` only | OS consumes |
| Fn | macOS only (`MaskSecondaryFn`); never on Windows ([state.rs](../vendor/input/handy-keys/src/platform/state.rs)) | macOS | no |
| Recovery | re-enables tap, reconciles modifiers; Windows re-installs hooks on unlock/resume | logs only ([common.rs](../vendor/input/rdev/src/macos/common.rs)) | n/a |
| macOS secure input | bare modifiers only | same | works (Handy #1578) |
| macOS permission | Accessibility, checked first ([permissions.rs](../vendor/input/handy-keys/src/platform/macos/permissions.rs)) | Accessibility, silent without | none |
| Threads | its own; `recv` from any thread | main run loop | main thread (macOS), Win32 loop thread ([README](../vendor/input/global-hotkey/README.md)); plugin uses `run_on_main_thread` ([lib.rs](../vendor/tauri/tauri-plugins/plugins/global-shortcut/src/lib.rs)) |

Use `KeyboardListener`, not `HotkeyManager`: the manager drops everything but per-hotkey press/release ([manager.rs](../vendor/input/handy-keys/src/manager.rs)), and the matcher needs keys during a hold, Return/keypad Enter, Escape and repeats.

```rust
let blocking: BlockingHotkeys = Arc::new(Mutex::new(HashSet::new()));   // shared, editable while running
blocking.lock().unwrap().insert("OptRight".parse::<Hotkey>()?);         // Right Option / Right Alt, bare
let listener = KeyboardListener::new_with_blocking(blocking.clone())?;  // spawns the tap/hook thread
std::thread::Builder::new().name("utter-shortcuts".into()).spawn(move || {
    // KeyEvent { modifiers, key: Option<Key>, is_key_down, changed_modifier }: no timestamp, no repeat flag
    while let Ok(ev) = listener.recv() { /* reduce(&mut state, &ev, Instant::now()) */ }
})?;
```

- In `utter_core::shortcuts`, checked by the fixtures: the matcher, `DoubleTapDetector` (0.4 s), `SessionController` (hold, toggle, lock, 0.3 s chord, a queued press), `DelayedStart`, the secure-input fallback.
- Bindings stored in `handy-keys` string form (`"OptRight"`, `"Fn"`, `"Cmd+Shift+K"`), same on both OSes (`Opt` = Alt, `Cmd` = Windows key). Repeats arrive as further downs; drop a down for a key already held. Timestamps are `Instant::now()` at receipt.
- Fn hardware check outside `handy-keys`: on an Fn edge read `CGEventSource::flags_state(CGEventSourceStateID::HIDSystemState)` from the shortcut thread.
- Windows Right Alt: `VK_RMENU` + extended flag; on AltGr layouts Windows adds a phantom `VK_LCONTROL` (scan `0x21D`) that `handy-keys` drops, so `"ralt"`/`"altgr"` match on both layout kinds; a blocked Alt/Win hold gets one inert key `0xE8` with `dwExtraInfo = 0x484B4D4D` ([keycode.rs](../vendor/input/handy-keys/src/platform/windows/keycode.rs)).
- Shortcut recording: refuse while macOS secure input is on and suspend all shortcuts while recording, as Handy ([shortcut/handy_keys.rs](../vendor/reference-apps/handy/src-tauri/src/shortcut/handy_keys.rs)).
- **Built:** one listener carries the hold and toggle keys and Return with no modifier (not consumed; the correction watch's send). Hold and Toggle are the only roles.
- **Built:** `KeyboardListener` events become the matcher's `InputEvent`s (`utter_platform::hotkey`): a modifier edge is `modifierChanged` with the macOS key code for its side (Fn by its flag), a key is `keyChanged` with its macOS virtual key code (keys the Mac has none for from 0x100) and `isRepeat` when already down, and an event whose modifiers disagree with those reported so far is first a `modifierSnapshot`. The matcher in `utter-core` decides what fires; `handy-keys` consumes the `Hotkey`s derived from the bindings (a side bit where the binding names a side, the compound group otherwise) and Escape only while the session says it cancels something. The recorder is the same listener with nothing blocked and the events routed to the recorder's rules. Trap: on the Mac `handy-keys` decides a modifier's up or down by toggling its own bit per `flagsChanged`, not from the flags, and reconciles silently after a disabled tap; a lost edge inverts its state until the next one. The hold watchdog (`CGEventSourceFlagsState` / `GetAsyncKeyState` once a second) ends such a hold and starts the listener afresh.

### 2. Secure input

macOS: poll on a background thread (Handy does, any thread is fine). The return type is the trap:

```rust
#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" { fn IsSecureEventInputEnabled() -> u8; }   // Boolean is an unsigned char
let on = unsafe { IsSecureEventInputEnabled() } != 0;
```

While held, taps get only `FlagsChanged` ([secure_input.rs](../vendor/reference-apps/handy/src-tauri/src/secure_input.rs)). Built: after 3 s keyed bindings (not Fn, not bare modifiers) and Escape-while-consumed are registered with Carbon's `RegisterEventHotKey` on the main queue (`hotkey/secure_input.rs`, signatures from the pinned [global-hotkey ffi.rs](../vendor/input/global-hotkey/src/platform_impl/macos/ffi.rs)); the holder is best effort from `kCGSSessionSecureInputPID` in `IOConsoleUsers` on the registry root (not on `IOHIDSystem`; "frequently wrong or absent" per Handy; `secure_input_probe` example); the words are offered instead of pasted; `utter keys capture` refuses. A side-specific binding widens to both sides under Carbon.

Windows has no secure-input switch; what stands in:

- UIPI: `SendInput` injects only at equal or lower integrity ([SendInput](../vendor/windows/win32-api-ref/sdk-api-src/content/winuser/nf-winuser-sendinput.md)); UIA without `uiAccess` cannot reach elevated UI ([security overview](../vendor/windows/win32-docs/desktop-src/WinAuto/uiauto-securityoverview.md)). `uiAccess` needs a signed build under Program Files and is for assistive tech; not used.
- Secure desktop (UAC, Ctrl+Alt+Del, lock screen) is out of reach; `handy-keys` reconciles stuck modifiers on `WM_WTSSESSION_CHANGE` and resume, and re-installs hooks.
- Password fields: `UIElement::is_password` ([core.rs](../vendor/windows/uiautomation-rs/crates/uiautomation/src/core.rs)) suppresses every read, window title included.
- Elevated foreground or password field → offer, do not paste. Built for a password field (`Target::secure` from `CurrentIsPassword`, `OfferReason::PasswordField`; its words are also not cleaned, kept or learned, and nor are those of a field that did not say, which is pasted into with a notice) and for an elevated foreground (`context::front_window_elevated`, `OfferReason::Elevated`): the foreground window's process token read with `OpenProcessToken` + `GetTokenInformation(TokenElevation)`, compared with Utter's own; pages not vendored, **unverified** on Windows. Whether a medium-IL `WH_KEYBOARD_LL` hook sees keys while an elevated window has focus is **unverified**.

### 3. Putting text into the field

Decision: final text goes in by clipboard paste on both OSes; simulated typing (`enigo::Keyboard::text`) is not a delivery path (corrections need unverifiable Backspaces; IMEs, below). The words go in once, at the end (History still reads the `streamed` outcome on old rows).

1. At key up record the target; settle any previous paste still holding the clipboard first (Handy's `flush_pending`).
2. Snapshot every format. macOS: every `NSPasteboardItem` and type. Windows: `EnumClipboardFormats`, copy each `HGLOBAL`, skip non-global formats (`CF_ENHMETAFILE`, `CF_DSP*`, `CF_OWNERDISPLAY`, `CF_PALETTE`), `CopyImage` for `CF_BITMAP`, cap each (Handy 64 MB) ([paste_tx/windows.rs](../vendor/reference-apps/handy/src-tauri/src/paste_tx/windows.rs)). `arboard` (not used; delivery calls the clipboard directly) handles only text, HTML, images ([lib.rs](../vendor/input/arboard/src/lib.rs)).
3. Write the transcript with history markers unless the person keeps dictations in history. macOS: `.string` plus `org.nspasteboard.TransientType`, `ConcealedType`, `AutoGeneratedType`, `de.petermaurer.TransientPasteboardType`, each an empty string (conventions only; `arboard`'s `exclude_from_history` sets only `ConcealedType`, [osx.rs](../vendor/input/arboard/src/platform/osx.rs)). Windows: `ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory` = DWORD 0, `CanUploadToCloudClipboard` = DWORD 0 via `RegisterClipboardFormatW` ([clipboard-formats.md](../vendor/windows/win32-docs/desktop-src/dataxchg/clipboard-formats.md); arboard `SetExtWindows`, [windows.rs](../vendor/input/arboard/src/platform/windows.rs)).
4. Wait until no shortcut key is held (poll 25 ms, up to 24 times, then 30 ms).
5. Paste chord (written directly with `SendInput` and CGEvent, not `enigo`; the `enigo` notes below describe the library as a reference). Events marked via `enigo::Settings { event_source_user_data, windows_dw_extra_info, .. }` with an explicit value ([lib.rs](../vendor/input/enigo/src/lib.rs); vendored `main` defaults to `EVENT_MARKER` 100, 0.6.1's default **unverified**). macOS: Cmd + the key code that types "v" with Cmd held (`TISCopyCurrentKeyboardLayoutInputSource` + `UCKeyTranslate`, fallback ANSI V = 9, TIS on main; non-Latin layouts usually map Cmd shortcuts to ANSI, standard Dvorak does not; [input.rs](../vendor/reference-apps/handy/src-tauri/src/input.rs)). Windows: Ctrl + `Key::Other(0x56)`; enigo sends the VK plus the scan code from `MapVirtualKeyExW` for the foreground layout, `KEYEVENTF_SCANCODE` only for `Key::Unicode` ([win_impl.rs](../vendor/input/enigo/src/win/win_impl.rs)). Hold the modifier ~100 ms after V (Handy #165, [paste_tx/mod.rs](../vendor/reference-apps/handy/src-tauri/src/paste_tx/mod.rs)).
6. Read the field back after 120 ms, then Return if asked.
7. Restore after 1.0 s only if still ours: macOS `changeCount` unchanged or still the transcript (browsers and Universal Clipboard bump the count themselves); Windows `GetClipboardSequenceNumber` likewise.

Handy's "reliable paste" (lazy promise via `declareTypes:owner:` / `SetClipboardData(CF_UNICODETEXT, NULL)` + `WM_RENDERFORMAT`; restore after a post-chord read + 200 ms quiet, cap 8 s) fixes its #502 but is off by default in 0.9.8 ([settings.rs](../vendor/reference-apps/handy/src-tauri/src/settings.rs)); start with a 1.0 s guarded restore and measure. Target: macOS pid, AX element, window, selection; Windows `HWND`, pid, UIA element, selection; compare at paste time (`UIAutomation::compare_elements`), offer on change; read back via AX or Text/Value pattern, else "couldn't check".

Devanagari and input methods: paste inserts the whole string, so conjuncts and combining marks arrive intact. Typing is fragile: enigo on macOS sends 20-UTF-16-unit chunks on key code 0 ([macos_impl.rs](../vendor/input/enigo/src/macos/macos_impl.rs)) and frameworks may ignore the string ([Apple](../vendor/macos/apple-docs/coregraphics__cgevent__keyboardsetunicodestring_stringlength_unicodestring.md)); Windows `KEYEVENTF_UNICODE` sends `VK_PACKET` per unit ([KEYBDINPUT](../vendor/windows/win32-api-ref/sdk-api-src/content/winuser/ns-winuser-keybdinput.md)), Hindi IME behaviour **unverified**; enigo 0.6's Windows key-up for a surrogate pair reuses the first unit (a `TODO`; Devanagari is BMP, emoji are not). Paste during an open IME composition: **unverified**. Grapheme crate: not vendored, open.

### 4. Reading the text around the cursor

The rules: once per dictation, never watched; 400 characters each side; 250 ms per call, 400 ms total; password field reads nothing; never Utter's own process; cursor text never leaves the machine.

**Built:** `crates/utter-platform/src/context/` (`macos.rs`, `windows.rs`), the app's `src-tauri/src/context.rs`. macOS declares the AX functions itself (no `objc2-application-services`) with `objc2-core-foundation` types; Windows calls UI Automation through `windows` 0.101.0 (`Win32_UI_Accessibility`, `Win32_System_Com`), not the `uiautomation` crate: `CoCreateInstance(&CUIAutomation8, …)` → `IUIAutomation`, `cast::<IUIAutomation2>()` → `SetConnectionTimeout(250)` / `SetTransactionTimeout(250)` (the crate's names), `GetFocusedElement`, `CurrentIsPassword`, `CurrentControlType`, `CurrentFrameworkId`, `GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)` (an unsupported pattern is an `Err`), `GetSelection` → `GetElement(0)`, `Clone` → `MoveEndpointByRange` / `MoveEndpointByUnit(TextUnit_Character, ±n)` → `GetText`, `CompareElements`, `ControlViewWalker` for the name harvest; read-back takes `DocumentRange` → `GetText(50_001)` and the caret's sides.

macOS, through FFI (`objc2-application-services` names **unverified**; [AXUIElement.h](../vendor/macos/apple-docs/applicationservices__axuielement_h.md), [AXUIElementCopyAttributeValue](../vendor/macos/apple-docs/applicationservices__1462085-axuielementcopyattributevalue.md)): `AXUIElementCreateApplication(pid)` + `AXUIElementSetMessagingTimeout(app, 0.25)` → `kAXFocusedUIElementAttribute` (timeout on each child) → stop on `AXSecureTextField` → `kAXSelectedTextRangeAttribute`, `kAXStringForRangeParameterizedAttribute` per side, `AXValue` slice fallback → Electron with nothing focused: `AXManualAccessibility`, retry 5 × 100 ms; every Electron app is also asked at launch, 4 s later, on activation and at start (`context::watch_electron_apps`). `kAXErrorCannotComplete` = the app did not answer in time (measured on macOS 27.3 with a stopped app), told apart from "there is none": the paste goes ahead (`Editable::Unknown`), and when it cannot be read back the words also stay on the clipboard, with a notice; whether the field is a password field is then what `IsSecureEventInputEnabled` says, which the system answers.

Windows, `uiautomation` 0.25.1 ([patterns.rs](../vendor/windows/uiautomation-rs/crates/uiautomation/src/patterns.rs)): `get_focused_element`, `is_password`, `get_process_id`, `get_control_type`, `get_pattern::<UITextPattern>()`, `get_selection` / `get_document_range` / `get_caret_range` (needs `IUIAutomationTextPattern2`), `UITextRange::get_text`, `move_endpoint_by_unit`, `move_endpoint_by_range`, `UIValuePattern::get_value` / `is_readonly`; Text pattern first, Value as fallback sliced only if the caret is known. All on one long-lived MTA `utter-uia` thread, elements never leave it ([uiauto-threading.md](../vendor/windows/win32-docs/desktop-src/WinAuto/uiauto-threading.md); `UIAutomation::new()` calls `CoInitializeEx(COINIT_MULTITHREADED)`, [core.rs](../vendor/windows/uiautomation-rs/crates/uiautomation/src/core.rs)). Sketch (not compiled), where the clone is the trap:

```rust
let el = uia.get_focused_element()?;
if el.is_password()? { return Ok(None); }                       // read nothing, not even the title
let tp: UITextPattern = el.get_pattern()?;
let sel = tp.get_selection()?; let Some(caret) = sel.first() else { return Ok(None) };
// UITextRange: Clone copies the COM pointer, not the range: use the COM Clone().
let r: UITextRange = unsafe { caret.as_ref().Clone() }.map_err(|e| e.into())?.into();
r.move_endpoint_by_range(End::End, caret, End::Start)?;         // collapse to caret
r.move_endpoint_by_unit(End::Start, TextUnit::Character, -n)?;
Ok(Some(r.get_text(-1)?))
```

- Timeouts: UIA defaults are 2 s connection, 20 s transaction ([put_ConnectionTimeout](../vendor/windows/win32-api-ref/sdk-api-src/content/uiautomationclient/nf-uiautomationclient-iuiautomation2-put_connectiontimeout.md), [put_TransactionTimeout](../vendor/windows/win32-api-ref/sdk-api-src/content/uiautomationclient/nf-uiautomationclient-iuiautomation2-put_transactiontimeout.md)); not wrapped: cast `uia.as_ref()` to `IUIAutomation2`, set both to 250 ms (setter names in 0.62 **unverified**).
- Chromium/Electron build their tree only when a client asks; whether a focused-element query switches it on, and how long it takes, is **unverified**; measure.
- Own process: compare the foreground window's pid with `std::process::id()`, not the focused element's pid (WebView2 runs in `msedgewebview2.exe`; UIA's `ProcessId` there **unverified**).

**Built: reading the field again for a correction.** `context::read_field(&target, 400)` reads the field held since the paste, not whatever has focus: on macOS the target's `AXUIElement` (focus checked with `CFEqual` against the app's `AXFocusedUIElement`; the sides as above, `AXSelectedText`, and the last 800 characters through `AXNumberOfCharacters` and `AXStringForRange`), on Windows the held element on the UIA thread (`CompareElements` against `GetFocusedElement`; the caret's sides and selection; the last 800 characters of `DocumentRange`, or of the Value pattern). A field neither OS described (no held element) reads as no target.

**Built: the spell checker.** The "everyday word" check is `NSSpellChecker.checkSpelling(of:startingAt:language:"en"…)` with `hasLearnedWord`, asked on the main thread (`objc2-app-kit` 0.3.2; posted with `dispatch2` and awaited 500 ms from other threads). Windows: `CoCreateInstance(&SpellCheckerFactory)` → `IsSupported` / `CreateSpellChecker` for the first of `en-US`, `en-GB`, `en-IN`, `en-AU`, `en-CA` → `Check(word)` → `IEnumSpellingError::Next`, no error = spelt right (`Win32_Globalization`, as windows-rs's [spellchecker sample](../vendor/windows/windows-rs/crates/samples/windows/spellchecker/src/main.rs)), on one `utter-spell` MTA thread.

### 5. The front app and window

Decision: call the OS directly, not `x-win`.

- macOS: `NSWorkspace::sharedWorkspace().frontmostApplication()` → bundle id, pid, name ([doc](../vendor/macos/apple-docs/appkit__nsworkspace__frontmostapplication.md)); title from AX (`kAXFocusedWindowAttribute` → `kAXTitleAttribute`).
- **Built:** both bullets below; Windows names the app by its version resource's `FileDescription`. Executables read from the installed packages: Teams `ms-teams.exe`, new Outlook `olk.exe`, Windows Terminal `WindowsTerminal.exe`, Notepad `Notepad.exe`.
- Windows: `GetForegroundWindow` (may be null, [doc](../vendor/windows/win32-api-ref/sdk-api-src/content/winuser/nf-winuser-getforegroundwindow.md)) → `GetWindowThreadProcessId` → `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)` → `QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, ..)` ([doc](../vendor/windows/win32-api-ref/sdk-api-src/content/winbase/nf-winbase-queryfullprocessimagenamew.md)), close the handle; for UWP (`ApplicationFrameHost.exe`) copy x-win's `EnumChildWindows` walk ([win32/api.rs](../vendor/input/x-win/x-win-rs/src/win32/api.rs)).
- Why not x-win: macOS titles need Screen Recording ([README](../vendor/input/x-win/README.md)), which Utter does not ask for; no bundle id in `ProcessInfo` ([process_info.rs](../vendor/input/x-win/x-win-rs/src/common/x_win_struct/process_info.rs)); URLs via `osascript` (Automation prompt per browser) or an STA UIA call that breaks the MTA thread.
- The app's id in `utter-core` (`bundle_id`): bundle id on macOS, lower-cased exe name on Windows (`slack.exe`), with a Windows column in the kind-of-app tables. Windows exe names beyond those above are **unverified**; collect them on Windows.

### 6. Permissions

| macOS | Needed for | Check | Ask |
|---|---|---|---|
| Accessibility | the active tap (handy-keys refuses without it), AX, posting Cmd+V | `AXIsProcessTrusted()`; plugin `check_accessibility_permission` | `AXIsProcessTrustedWithOptions` + `kAXTrustedCheckOptionPrompt` (async, does not affect the return, [doc](../vendor/macos/apple-docs/applicationservices__1459186-axisprocesstrustedwithoptions.md)); plugin `request_accessibility_permission` |
| Input Monitoring | not checked; both rows have been seen dropped on re-signing | `CGPreflightListenEventAccess()` ([doc](../vendor/macos/apple-docs/coregraphics__cgpreflightlisteneventaccess.md)); plugin `IOHIDCheckAccess(1) == 0` | `CGRequestListenEventAccess()`; plugin only opens `Privacy_ListenEvent` ([commands.rs](../vendor/tauri/tauri-plugin-macos-permissions/src/commands.rs)) |
| Microphone | dictation, meetings | `AVCaptureDevice authorizationStatusForMediaType:` (`soun`) | `requestAccessForMediaType:` while `notDetermined` ([doc](../vendor/macos/apple-docs/avfoundation__avcapturedevice__authorizationstatus_for.md)); `NSMicrophoneUsageDescription` + `com.apple.security.device.audio-input` (Handy also sets `device.microphone`, [Entitlements.plist](../vendor/reference-apps/handy/src-tauri/Entitlements.plist)) |
| Calendars | the next meeting, in the menu bar | `EKEventStore authorizationStatusForEntityType:` (`Event`); only `fullAccess` reads events, `writeOnly` counts as denied | `requestFullAccessToEventsWithCompletion:` (macOS 14+, the app needs 14.2) while `notDetermined`, from `utter doctor`; `NSCalendarsFullAccessUsageDescription` + `com.apple.security.personal-information.calendars`; `Privacy_Calendars` pane |

- Sign every run build with one stable identity (`bundle.macOS.signingIdentity`, [config.rs](../vendor/tauri/tauri/crates/tauri-utils/src/config.rs)); never Tauri's ad-hoc `"-"` ([Sign/macos.mdx](../vendor/tauri/tauri-docs/src/content/docs/distribute/Sign/macos.mdx)); setup is [packaging.md](packaging.md)'s job. `cargo tauri dev` runs unbundled, so macOS asks about the terminal; test permission flows on the bundled, signed app. After a grant, start the tap again; keep `tccutil reset Accessibility <bundle id>` for our own row.
- Windows: no permission for hooks, `SendInput` or UIA at medium IL; limits are integrity levels. Install per user, run unelevated.
- Windows calendars: Windows has no calendar store apps fill reliably, so Utter signs in to Google Calendar and Outlook itself (`src-tauri/src/calendar_accounts.rs`, the answers read in `utter_core::calendar`, the requests in `utter_engines::calendar`). OAuth 2.0 for installed apps: the system browser on the provider's sign-in page, a loopback redirect answered by a listener on a free port of 127.0.0.1 only (`http://127.0.0.1:<port>` for Google; `http://localhost:<port>` for Microsoft, which ignores the port only for `localhost`, [Redirect URI restrictions](https://learn.microsoft.com/en-us/entra/identity-platform/reply-url)), PKCE S256 and a random `state` ([Google](https://developers.google.com/identity/protocols/oauth2/native-app), [Microsoft](https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-auth-code-flow)). Scopes: Google `calendar.calendarlist.readonly` and `calendar.events.readonly` (the calendars ticked in Google Calendar, and their events), Microsoft `Calendars.Read` and `offline_access` on the `common` address, so work, school and personal accounts sign in; both add `openid` and the address (`email`, `profile`), read from the ID token to keep the person out of their own invitees. Events: Google `events.list` with `singleEvents=true` per calendar; Graph `calendarView` per calendar with `Prefer: outlook.timezone="UTC", outlook.body-content-type="text"`. All-day, cancelled, declined and Google working-location events are left out; a meeting on both accounts is kept once (same title, start and end). Read again at most every 90 s. Each refresh token is kept in Credential Manager in parts of at most 2,000 bytes (`secrets::save_long`): a password there holds 1,280 UTF-16 characters (`CRED_MAX_CREDENTIAL_BLOB_SIZE` is 2,560 bytes) and Microsoft does not document its refresh tokens' length. `invalid_grant` on a refresh is "Sign-in expired: connect again". A Microsoft 365 organisation that lets only admins approve apps shows Microsoft's "Need admin approval" page and the redirect never comes, or comes with AADSTS65001 or AADSTS90094, said in Settings as needing an admin.
- Windows microphone: Handy reads `HKLM`/`HKCU\Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone` and `\NonPackaged` (`Value` = `Allow`/`Deny`), trusts the desktop-apps key over the apps key, treats "access is denied", "permission denied", `0x80070005` as denial, opens `ms-settings:privacy-microphone` ([commands/audio.rs](../vendor/reference-apps/handy/src-tauri/src/commands/audio.rs), [recorder.rs](../vendor/reference-apps/handy/src-tauri/src/audio_toolkit/audio/recorder.rs)); **unverified** beyond Handy's use.

### 7. Threads

| Work | macOS | Windows |
|---|---|---|
| Key tap / hook | `handy-keys`' own thread, never main | its own thread and message loop; callback within `LowLevelHooksTimeout` (max 1000 ms since 1709) |
| Matching, session logic | a thread draining `recv`, out via Tauri events or a channel | same |
| Secure-input fallback | Carbon hotkeys, registered on the main queue | not used |
| Clipboard snapshot, write, promise | main thread (Handy's promise "is serviced by AppKit on the main run loop") | a dedicated thread with a hidden window and message pump; an open clipboard "can not be sent between threads" ([windows.rs](../vendor/input/arboard/src/platform/windows.rs)) |
| Layout (TIS) lookup | main ([input.rs](../vendor/reference-apps/handy/src-tauri/src/input.rs)) | any |
| Posting the chord, Return | any; keep the 100 ms hold and 1 s wait off main | any |
| Context read | a worker thread, never against our own process | the MTA `utter-uia` thread |
| Front app | off main; if objc2-app-kit wants a `MainThreadMarker` for `NSWorkspace` (**unverified**), read on main | any |
| Permission checks | any; mic request completion arrives on an arbitrary queue | registry reads anywhere |

Tauri ([app.rs](../vendor/tauri/tauri/crates/tauri/src/app.rs), [tauri-runtime-wry](../vendor/tauri/tauri/crates/tauri-runtime-wry/src/lib.rs), [calling-rust.mdx](../vendor/tauri/tauri-docs/src/content/docs/develop/calling-rust.mdx)): `AppHandle::run_on_main_thread(f)` is fire-and-forget (inline on main, posted otherwise); return values over a channel, never block main waiting on it. Non-`async` commands run on the main thread, on Windows an STA UI thread: no UIA, clipboard or hook work there.

## Pitfalls

1. Slow Windows hook → silently removed for good ([LowLevelKeyboardProc](../vendor/windows/win32-docs/desktop-src/winmsg/lowlevelkeyboardproc.md)); never log, lock or call the app from it; hooks also drop across sleep (Handy #1620), so re-install on resume/unlock. Raw keyboard input registered by the same process, which tao does while its window is in front, is a likely cause of a deaf hook → `DeviceEventFilter::Always` (`src-tauri/src/lib.rs`).
2. macOS tap stops on timeout, and polling `CGEventTapIsEnabled` (handy-keys 0.3.2, every 100 ms) leaked IPC vouchers until macOS panicked (Handy #1827) → re-enable from the callback; no WindowServer watchdog.
3. Modifier state drifts after missed key-ups (tap disabled, Win+L, sleep, Mission Control) → `handy-keys` reconciles; reset the matcher on re-enable and keep the hold watchdog. Accessibility switched off while the tap runs would hang every key and click on the Mac → `handy-keys` 0.3.6 switches its tap off until access is back; our listener keeps running.
4. Consuming Right Alt removes AltGr on AltGr layouts, and a chord in the 0.3 s window arrives without Alt → show the layout's AltGr use in Settings, offer another default (Hindi INSCRIPT AltGr use **unverified**).
5. A lone Alt/Win release opens the Start or menu bar, and the paste lands there → keep `handy-keys`' `0xE8` mask (Handy #917); never a pass-through Right Alt hold without it.
6. Own synthetic keys reach the matcher: `handy-keys` ignores `EventSourceUserData` / `LLKHF_INJECTED` / `dwExtraInfo` ([KBDLLHOOKSTRUCT](../vendor/windows/win32-api-ref/sdk-api-src/content/winuser/ns-winuser-kbdllhookstruct.md)) except its own mask → mark every injected event and either patch `handy-keys` or ignore events during injection; decide before matching Return.
7. Pasting while the hotkey is held → `SendInput` keeps keyboard state, so Right Alt + Ctrl+V = AltGr+V; wait for release first.
8. Only text survives arboard's or Handy's macOS restore → snapshot every format, or copied files, images, rich text are lost.
9. A fixed restore delay can paste the old clipboard (Handy #502) → start at a 1.0 s guarded restore, measure before shortening.
10. Clipboard history and managers keep dictations → set the markers by default; keeping them would be an explicit setting.
11. `OpenClipboard` fails while another process holds it → retry 5 × 5 ms (arboard, Chromium's value) and close on every path (Handy's `publish_formats`).
12. Delayed-render `SetClipboardData(.., NULL)` returns null on success, so `windows` reports `Err` → clear the thread error first, fail only on a non-zero error.
13. UIA on the app's UI thread can hang it ([threading](../vendor/windows/win32-docs/desktop-src/WinAuto/uiauto-threading.md)), and sync Tauri commands run there → one MTA thread for all UIA.
14. Mixed COM apartments: `uiautomation` inits MTA, x-win's URL read inits STA → `RPC_E_CHANGED_MODE` ([CoInitializeEx](../vendor/windows/win32-api-ref/sdk-api-src/content/combaseapi/nf-combaseapi-coinitializeex.md)); no STA code on the UIA thread.
15. UIA waits up to 20 s per call on a hung app → set both timeouts to 250 ms.
16. `UITextRange::clone()` copies the pointer; moving it moves the source range → use `IUIAutomationTextRange::Clone`.
17. `AXUIElementSetMessagingTimeout` on the system-wide element sets the default for the whole process → set it on the app element and each child.
18. Reading your own UI from a background thread can freeze the app → check the front process is not Utter before any read.
19. macOS secure input silently kills keyed shortcuts and Escape (only `FlagsChanged` arrives) → Carbon fallback for keyed ones; refuse shortcut recording (it would save just the modifier).
20. Re-registering a held Carbon hotkey loses its release ("Carbon sends a release only to the registration that received the press", Handy #1999) → keep unchanged registrations, or push-to-talk records until the cap.
21. Mic denied on macOS gives silence, not an error ([doc](../vendor/macos/apple-docs/avfoundation__avcapturedevice__authorizationstatus_for.md)); the plugin's `check_microphone_permission` is true only for `status == 3`, so "not asked" and "denied" both read false → read the raw status before recording; built for dictation (`dictation.rs`) and for a meeting, which does not start while it is denied (`meeting::start`).
22. Re-signing with another identity or ad hoc → macOS ignores the Accessibility row while showing it on; one stable identity.
23. Without Accessibility `KeyboardListener::new*` returns `AccessibilityNotGranted`; Handy inits after the grant and falls back to the plugin ([shortcut/mod.rs](../vendor/reference-apps/handy/src-tauri/src/shortcut/mod.rs), [commands/mod.rs](../vendor/reference-apps/handy/src-tauri/src/commands/mod.rs)) → retry the tap when the grant arrives; no silent backend switch.
24. A `VARIANT` or `PROPVARIANT` made with `windows` 0.101 leaks what it holds unless cleared (`VariantClear`, `PropVariantClear`) → clear it; Utter makes none.
25. AX ranges and Windows clipboard text are UTF-16, Rust strings UTF-8 → convert offsets and cut on grapheme boundaries (as `utter_core::context::cursor_window` does), or slicing panics or splits a Devanagari cluster.

## Open questions to measure

Each is a short trial on macOS and Windows; write the result here.
1. Right Alt hold on a US and an AltGr layout (German, Hindi INSCRIPT if it has AltGr): reliable start/stop, any menu or Start opening, which characters stop working?
2. With an elevated Command Prompt in front, do `handy-keys` hooks still see Right Alt; does `SendInput` return fewer events, or succeed and deliver nothing?
3. Do our own Cmd/Ctrl+V and Return appear in the `KeyboardListener` stream on each OS, and when relative to the injection?
4. Over 100 pastes into Slack, Chrome, VS Code, Word, Notepad and Mac equivalents, how often does the 1.0 s guarded restore paste the old clipboard; compare Handy's receipts on the same set.
5. Does a 10 ms modifier hold paste as reliably as 100 ms (Handy saw 10 ms work "on a fast machine")?
6. With macOS Hindi transliteration and a Windows Hindi IME, does a paste land intact and leave an open composition alone; does enigo typing of Devanagari land at all?
7. With a Devanagari layout on Windows, is `VK_V` still paste in Word, Chrome, Notepad?
8. UIA reach for Chrome, Edge, Electron (Slack, VS Code, Claude), Word, Outlook, Windows Terminal, WhatsApp: Text pattern, selection, text before caret; first-query time; context on the first dictation into a fresh Electron app? The app's log now answers it per dictation (`context read`: `how`, lengths, `ms`; `delivery target`: role, framework, rule; `read back`).
9. With 250 ms `IUIAutomation2` timeouts, how often does the read come back empty?
10. What `ProcessId` does UIA report for a focused element in our own window?
11. Does an active `handy-keys` tap work with Accessibility granted and Input Monitoring not listed, on the bundled Utter?
12. Does `KeyboardListener::new_with_blocking` succeed right after the grant without a relaunch? **macOS: yes**, the 2 s retry started listening 10 s after the grant, signed bundle, no relaunch.
13. Do Handy's `ConsentStore` values match Settings on a clean Windows 11, and what error does cpal 0.18 give when desktop apps are denied?

## Read more

- Hotkeys: [handy-keys README](../vendor/input/handy-keys/README.md), [macOS listener](../vendor/input/handy-keys/src/platform/macos/listener.rs), [Windows listener](../vendor/input/handy-keys/src/platform/windows/listener.rs), [Handy's wiring](../vendor/reference-apps/handy/src-tauri/src/shortcut/handy_keys.rs), [Handy's secure-input fallback](../vendor/reference-apps/handy/src-tauri/src/secure_input.rs), [tapCreate](../vendor/macos/apple-docs/coregraphics__cgevent__tapcreate_tap_place_options_eventsofinterest_callback_userinfo.md), [LowLevelKeyboardProc](../vendor/windows/win32-docs/desktop-src/winmsg/lowlevelkeyboardproc.md), [RegisterHotKey](../vendor/windows/win32-api-ref/sdk-api-src/content/winuser/nf-winuser-registerhotkey.md).
- Delivery: [Handy paste](../vendor/reference-apps/handy/src-tauri/src/clipboard.rs), [reliable paste](../vendor/reference-apps/handy/src-tauri/src/paste_tx/mod.rs) ([macOS](../vendor/reference-apps/handy/src-tauri/src/paste_tx/macos.rs), [Windows](../vendor/reference-apps/handy/src-tauri/src/paste_tx/windows.rs)), [enigo permissions](../vendor/input/enigo/Permissions.md), [clipboard formats](../vendor/windows/win32-docs/desktop-src/dataxchg/clipboard-formats.md), [clipboard operations](../vendor/windows/win32-docs/desktop-src/dataxchg/clipboard-operations.md), [NSPasteboard](../vendor/macos/apple-docs/appkit__nspasteboard.md), [objc2 pasteboard example](../vendor/macos/objc2/examples/pasteboard/nspasteboard.rs).
- Context: [AXUIElement.h](../vendor/macos/apple-docs/applicationservices__axuielement_h.md), [uiautomation core](../vendor/windows/uiautomation-rs/crates/uiautomation/src/core.rs), [UIA threading](../vendor/windows/win32-docs/desktop-src/WinAuto/uiauto-threading.md), [UIA security](../vendor/windows/win32-docs/desktop-src/WinAuto/uiauto-securityoverview.md), [text patterns](../vendor/windows/win32-docs/desktop-src/WinAuto/uiauto-about-text-and-textrange-patterns.md), [GetGUIThreadInfo](../vendor/windows/win32-api-ref/sdk-api-src/content/winuser/nf-winuser-getguithreadinfo.md) (focus and caret of another thread, a fallback when UIA has nothing).
- Permissions: [tauri-plugin-macos-permissions](../vendor/tauri/tauri-plugin-macos-permissions/src/commands.rs), [requesting capture authorization](../vendor/macos/apple-docs/avfoundation__requesting-authorization-to-capture-and-save-media.md), [hardened runtime](../vendor/macos/apple-docs/security__hardened-runtime.md).
- Guides: [tauri.md](tauri.md) (the overlay never takes focus), [packaging.md](packaging.md) (signing identity), [testing.md](testing.md) (the fixtures).
