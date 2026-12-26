//! Windows screen context: the foreground window's process, and UI Automation for the focused
//! field, the text around the cursor and read-back after a paste.
//!
//! Every UI Automation call runs on one long-lived `utter-uia` thread in the multithreaded
//! apartment, with the connection and transaction timeouts lowered to 250 ms
//! (os-integration.md §4, pitfalls 13–16); elements never leave it. A caller hands it a job
//! and waits for the answer with its own deadline, so a stuck app costs that deadline at most.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use utter_core::context::app_id;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, RECT};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationElement, IUIAutomationTextPattern,
    IUIAutomationTextRange, IUIAutomationValuePattern, TextPatternRangeEndpoint_End,
    TextPatternRangeEndpoint_Start, TextUnit_Character, UIA_CONTROLTYPE_ID, UIA_TextPatternId,
    UIA_ValuePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GW_OWNER, GWL_EXSTYLE, GetForegroundWindow, GetWindow,
    GetWindowLongW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
    IsWindowVisible, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, BSTR, HSTRING, Interface, PCWSTR, PWSTR, w};

use super::{
    App, Comparison, Editable, FieldKind, FieldNow, FieldText, Frame, FrontWindow, ReadBack, Target,
};

/// UI Automation's connection and transaction timeouts (os-integration.md §4).
const UIA_TIMEOUT_MS: u32 = 250;
/// How long a caller waits for the UIA thread's answer, per kind of request.
const TARGET_WAIT: Duration = Duration::from_millis(600);
const COMPARE_WAIT: Duration = Duration::from_millis(400);
const READ_BACK_WAIT: Duration = Duration::from_millis(600);
/// Limits on the harvest of on-screen names for the proper-noun filter.
const MAX_DEPTH: usize = 4;
const MAX_ELEMENTS: usize = 200;
const MAX_HARVESTED_CHARACTERS: usize = 120;
/// A selection longer than this is not read in full.
const MAX_SELECTION_CHARACTERS: i32 = 10_000;
/// The most focused elements kept at once; this also frees one whose caller stopped waiting.
const MAX_HELD: usize = 16;
/// Read-back reads a field's whole text up to this length; a longer one is skipped.
const READ_BACK_DOCUMENT: i32 = 50_000;
/// Read-back also takes the written text's length and this much more on each side of the
/// caret.
const READ_BACK_SLACK: usize = 64;
/// UWP apps' windows belong to this host; the app is a child window's process.
const FRAME_HOST: &str = "applicationframehost.exe";

/// Control types that never take typed text (UIAutomationClient.h's values).
const NOT_TEXT: [(i32, &str); 26] = [
    (50000, "Button"),
    (50001, "Calendar"),
    (50002, "CheckBox"),
    (50005, "Hyperlink"),
    (50006, "Image"),
    (50007, "ListItem"),
    (50008, "List"),
    (50009, "Menu"),
    (50010, "MenuBar"),
    (50011, "MenuItem"),
    (50012, "ProgressBar"),
    (50013, "RadioButton"),
    (50014, "ScrollBar"),
    (50015, "Slider"),
    (50018, "Tab"),
    (50019, "TabItem"),
    (50021, "ToolBar"),
    (50022, "ToolTip"),
    (50023, "Tree"),
    (50024, "TreeItem"),
    (50028, "DataGrid"),
    (50029, "DataItem"),
    (50031, "SplitButton"),
    (50034, "Header"),
    (50035, "HeaderItem"),
    (50037, "TitleBar"),
];
/// Control types that are text fields (Edit, Document, ComboBox).
const TEXT: [(i32, &str); 3] = [(50004, "Edit"), (50030, "Document"), (50003, "ComboBox")];
/// Other control types by name, for the log.
const OTHER: [(i32, &str); 12] = [
    (50016, "Spinner"),
    (50017, "StatusBar"),
    (50020, "Text"),
    (50025, "Custom"),
    (50026, "Group"),
    (50027, "Thumb"),
    (50032, "Window"),
    (50033, "Pane"),
    (50036, "Table"),
    (50038, "Separator"),
    (50039, "SemanticZoom"),
    (50040, "AppBar"),
];

/// A focused element kept on the UIA thread, released there on drop.
#[derive(Debug)]
pub(super) struct Field {
    held: u64,
    /// The top-level window it was in front in.
    window: isize,
}

impl Drop for Field {
    fn drop(&mut self) {
        let held = self.held;
        post(move |uia| {
            uia.held.remove(&held);
        });
    }
}

/// The window in front, if any.
fn foreground() -> Option<HWND> {
    // SAFETY: no arguments; may return null, checked below.
    let hwnd = unsafe { GetForegroundWindow() };
    (!hwnd.is_invalid()).then_some(hwnd)
}

/// The id of the process that owns `hwnd`; 0 for a stale handle.
fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: `hwnd` is a window handle (a stale one makes the call return 0) and `pid` a
    // valid out pointer.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut pid)) };
    pid
}

/// A process or token handle, closed on drop.
struct Process(HANDLE);

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: the handle came from `OpenProcess` or `OpenProcessToken` and is closed exactly
        // once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Whether the foreground window's process is elevated and this one is not (UIPI).
pub(super) fn front_window_elevated() -> bool {
    let Some(hwnd) = foreground() else {
        return false;
    };
    let pid = window_pid(hwnd);
    if pid == 0 {
        return false;
    }
    // SAFETY: plain call; the handle is owned by `Process`.
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return false;
    };
    let target = Process(handle);
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle that needs no closing.
    let ours = unsafe { GetCurrentProcess() };
    is_elevated(target.0) == Some(true) && is_elevated(ours) == Some(false)
}

/// Whether `process` runs elevated; `None` when its token cannot be read.
fn is_elevated(process: HANDLE) -> Option<bool> {
    let mut token = HANDLE::default();
    // SAFETY: `process` is a live process handle and `token` a valid out pointer; the token is
    // owned by `Process` (a kernel handle closed with `CloseHandle`, like a process's).
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) }.ok()?;
    let token = Process(token);
    let mut elevation = TOKEN_ELEVATION::default();
    let mut written = 0u32;
    // SAFETY: `elevation` is a `TOKEN_ELEVATION` of the size given and outlives the call;
    // `written` is a valid out pointer.
    unsafe {
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &raw mut written,
        )
    }
    .ok()?;
    Some(elevation.TokenIsElevated != 0)
}

/// The executable's full path, readable for any process at our integrity level or below, and
/// for elevated ones too (limited information).
fn process_path(pid: u32) -> Option<String> {
    // SAFETY: plain call; the handle is owned by `Process`.
    let process =
        Process(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?);
    let mut buffer = vec![0u16; 32_768];
    let mut size = buffer.len() as u32;
    // SAFETY: the buffer holds `size` units and outlives the call; `size` is updated to the
    // length written.
    unsafe {
        QueryFullProcessImageNameW(
            process.0,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &raw mut size,
        )
    }
    .ok()?;
    Some(String::from_utf16_lossy(&buffer[..size as usize]))
}

/// The file's description from its version resource ("Microsoft Teams", "Notepad").
fn file_description(path: &str) -> Option<String> {
    let path = HSTRING::from(path);
    // SAFETY: `path` is a NUL-terminated wide string that outlives the call.
    let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(path.as_ptr()), None) };
    if size == 0 {
        return None;
    }
    let mut block = vec![0u8; size as usize];
    // SAFETY: `block` holds `size` bytes and outlives the call.
    unsafe { GetFileVersionInfoW(PCWSTR(path.as_ptr()), None, size, block.as_mut_ptr().cast()) }
        .ok()?;
    let translation = query(&block, w!("\\VarFileInfo\\Translation"))?;
    if translation.len() < 4 {
        return None;
    }
    let language = u16::from_le_bytes([translation[0], translation[1]]);
    let code_page = u16::from_le_bytes([translation[2], translation[3]]);
    let key = HSTRING::from(format!(
        "\\StringFileInfo\\{language:04x}{code_page:04x}\\FileDescription"
    ));
    let bytes = query(&block, PCWSTR(key.as_ptr()))?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .take_while(|&unit| unit != 0)
        .collect();
    let description = String::from_utf16_lossy(&units).trim().to_owned();
    (!description.is_empty()).then_some(description)
}

/// One value of a version-information block, as bytes.
fn query(block: &[u8], key: PCWSTR) -> Option<Vec<u8>> {
    let mut value: *mut c_void = std::ptr::null_mut();
    let mut length = 0u32;
    // SAFETY: `block` is a block `GetFileVersionInfoW` filled; on success `value` points
    // inside it, `length` units (bytes for binary values, characters for strings) long.
    let found =
        unsafe { VerQueryValueW(block.as_ptr().cast(), key, &raw mut value, &raw mut length) };
    if !found.as_bool() || value.is_null() {
        return None;
    }
    let start = value as usize - block.as_ptr() as usize;
    // A string's length is in characters, so take twice as many bytes, within the block.
    let end = (start + 2 * length as usize).min(block.len());
    block.get(start..end).map(<[u8]>::to_vec)
}

/// The app running as `pid`: its executable as id and its file description as name.
fn app_for_pid(pid: u32) -> App {
    let path = process_path(pid);
    let id = path.as_deref().and_then(app_id::windows_executable);
    let name = path.as_deref().and_then(file_description).or_else(|| {
        id.as_deref()
            .map(|exe| exe.trim_end_matches(".exe").to_owned())
    });
    App { id, name, pid }
}

/// The app behind a top-level window; for a UWP frame, the app in its child window.
fn app_for_window(hwnd: HWND) -> App {
    let pid = window_pid(hwnd);
    let app = app_for_pid(pid);
    if app.id.as_deref() != Some(FRAME_HOST) {
        return app;
    }
    let mut found = (pid, 0u32);
    // SAFETY: the callback only reads `lparam` as the `(u32, u32)` borrowed here, which lives
    // across the call; EnumChildWindows does not keep it.
    unsafe {
        let _ = EnumChildWindows(
            Some(hwnd),
            Some(other_process_child),
            LPARAM((&raw mut found) as isize),
        );
    }
    if found.1 != 0 {
        app_for_pid(found.1)
    } else {
        app
    }
}

/// `EnumChildWindows` callback: records the first child window owned by another process.
unsafe extern "system" fn other_process_child(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the `(u32, u32)` `app_for_window` passed, alive for the enumeration.
    let found = unsafe { &mut *(lparam.0 as *mut (u32, u32)) };
    let pid = window_pid(hwnd);
    if pid != 0 && pid != found.0 {
        found.1 = pid;
        return BOOL(0);
    }
    BOOL(1)
}

/// Windows has no secure keyboard entry to ask about.
pub(super) fn secure_input() -> bool {
    false
}

/// The icon of the app whose executable is `id` (lower-cased, `notepad.exe`): from the running
/// process's file, else the path App Paths registers.
pub(super) fn app_icon_png(id: &str, side: u32) -> Option<Vec<u8>> {
    let path = running_executable(id).or_else(|| registered_executable(id))?;
    icon_pixels(&path, side)
}

/// The full path of a process with a window whose executable is `id`.
fn running_executable(id: &str) -> Option<String> {
    let mut windows: Vec<isize> = Vec::new();
    // SAFETY: the callback only pushes into the `Vec` borrowed through `lparam`, which lives
    // across the call.
    unsafe {
        let _ = EnumWindows(Some(app_window), LPARAM((&raw mut windows) as isize));
    }
    windows.into_iter().find_map(|raw| {
        let path = process_path(window_pid(HWND(raw as *mut c_void)))?;
        (app_id::windows_executable(&path).as_deref() == Some(id)).then_some(path)
    })
}

/// The path `HKLM\...\App Paths\<id>` names, where installers register their executables.
fn registered_executable(id: &str) -> Option<String> {
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
    };
    let key = HSTRING::from(format!(
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{id}"
    ));
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let mut buffer = vec![0u16; 1024];
        let mut size = (buffer.len() * 2) as u32;
        // SAFETY: `key` is NUL-terminated; `buffer` holds `size` bytes and outlives the call.
        let read = unsafe {
            RegGetValueW(
                root,
                PCWSTR(key.as_ptr()),
                PCWSTR::null(),
                RRF_RT_REG_SZ,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&raw mut size),
            )
        };
        if read.is_ok() {
            let units = (size as usize / 2).saturating_sub(1).min(buffer.len());
            let path = String::from_utf16_lossy(&buffer[..units]);
            let path = path.trim().trim_matches('"').to_owned();
            if !path.is_empty() {
                return Some(path);
            }
        }
    }
    None
}

/// The file's first icon at `side` pixels, as a PNG.
fn icon_pixels(path: &str, side: u32) -> Option<Vec<u8>> {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
        ReleaseDC,
    };
    use windows::Win32::UI::Shell::SHDefExtractIconW;
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

    let file = HSTRING::from(path);
    let mut icon = HICON::default();
    // SAFETY: `file` is NUL-terminated; `icon` receives a handle destroyed below.
    unsafe { SHDefExtractIconW(PCWSTR(file.as_ptr()), 0, 0, Some(&raw mut icon), None, side) }
        .ok()
        .ok()?;
    if icon.is_invalid() {
        return None;
    }
    let mut info = ICONINFO::default();
    // SAFETY: `icon` is a valid icon; `info` receives two bitmaps deleted below.
    let read = unsafe { GetIconInfo(icon, &raw mut info) };
    // SAFETY: the icon is no longer used.
    let _ = unsafe { DestroyIcon(icon) };
    read.ok()?;
    let mut header = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side as i32,
            // Negative: rows top to bottom.
            biHeight: -(side as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bgra = vec![0u8; (side * side * 4) as usize];
    // SAFETY: the screen's device context, released below.
    let dc = unsafe { GetDC(None) };
    // SAFETY: `bgra` holds `side` rows of `side` 32-bit pixels, as `header` describes.
    let lines = unsafe {
        GetDIBits(
            dc,
            info.hbmColor,
            0,
            side,
            Some(bgra.as_mut_ptr().cast()),
            &raw mut header,
            DIB_RGB_COLORS,
        )
    };
    // SAFETY: each handle is released once, after its last use.
    unsafe {
        ReleaseDC(None, dc);
        let _ = DeleteObject(info.hbmColor.into());
        let _ = DeleteObject(info.hbmMask.into());
    }
    if lines <= 0 {
        return None;
    }
    // An icon without alpha is opaque wherever it has colour.
    let has_alpha = bgra.chunks(4).any(|p| p[3] != 0);
    let mut rgba = Vec::with_capacity(bgra.len());
    for pixel in bgra.chunks(4) {
        let alpha = if has_alpha { pixel[3] } else { 255 };
        rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], alpha]);
    }
    Some(super::png::encode_rgba(side, side, &rgba))
}

/// Nothing to do: the overlay never takes the keyboard on Windows (`MA_NOACTIVATE`).
pub(super) fn return_keyboard() {}

pub(super) fn front_app() -> Option<App> {
    foreground().map(app_for_window)
}

pub(super) fn front_window() -> Option<FrontWindow> {
    let hwnd = foreground()?;
    let mut rect = RECT::default();
    // SAFETY: `hwnd` is a window handle (a stale one fails the call) and `rect` a valid out
    // pointer.
    let frame = unsafe { GetWindowRect(hwnd, &raw mut rect) }
        .ok()
        .filter(|()| rect.right > rect.left && rect.bottom > rect.top)
        .map(|()| Frame {
            x: f64::from(rect.left),
            y: f64::from(rect.top),
            width: f64::from(rect.right - rect.left),
            height: f64::from(rect.bottom - rect.top),
        });
    let mut buffer = [0u16; 512];
    // SAFETY: `buffer` is writable for its length; a stale handle returns 0.
    let length = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    let length = usize::try_from(length).unwrap_or(0).min(buffer.len());
    let title = Some(String::from_utf16_lossy(&buffer[..length])).filter(|t| !t.trim().is_empty());
    Some(FrontWindow { frame, title })
}

pub(super) fn app_name(id: &str) -> Option<String> {
    let stem = std::path::Path::new(id)
        .file_stem()?
        .to_string_lossy()
        .into_owned();
    (!stem.is_empty()).then_some(stem)
}

/// The titles of the Alt+Tab windows whose executable is `id`, each its front tab's title and the
/// browser's name. Windows gives no address without UI Automation in the browser, so a meeting
/// is found by its title alone.
pub(super) fn browser_windows(id: &str) -> Vec<super::BrowserWindow> {
    let mut windows: Vec<isize> = Vec::new();
    // SAFETY: the callback only pushes into the `Vec` borrowed through `lparam`, which lives
    // across the call.
    unsafe {
        let _ = EnumWindows(Some(app_window), LPARAM((&raw mut windows) as isize));
    }
    windows
        .into_iter()
        .map(|raw| HWND(raw as *mut c_void))
        .filter(|&hwnd| {
            process_path(window_pid(hwnd))
                .and_then(|path| app_id::windows_executable(&path))
                .is_some_and(|executable| executable == id)
        })
        .map(|hwnd| super::BrowserWindow {
            address: None,
            title: window_title(hwnd),
        })
        .collect()
}

/// The window's title, `None` when it has none.
fn window_title(hwnd: HWND) -> Option<String> {
    let mut buffer = [0u16; 512];
    // SAFETY: `buffer` is writable for its length; a stale handle returns 0.
    let length = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    let length = usize::try_from(length).unwrap_or(0).min(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..length])).filter(|t| !t.trim().is_empty())
}

/// No call app's mute control is read on Windows yet.
#[derive(Debug)]
pub(super) struct CallMicReader;

impl CallMicReader {
    pub(super) fn new(_: &str) -> Self {
        Self
    }
    pub(super) fn read(&mut self) -> super::CallMicRead {
        super::CallMicRead::default()
    }
}

/// No call app's window is read on Windows yet.
#[derive(Debug)]
pub(super) struct CallWindowReader;

impl CallWindowReader {
    pub(super) fn new(_: &str) -> Self {
        Self
    }
    pub(super) fn read(&mut self) -> Option<Vec<super::AxWindow>> {
        None
    }
}

pub(super) fn running_apps() -> Vec<App> {
    let mut windows: Vec<isize> = Vec::new();
    // SAFETY: the callback only pushes into the `Vec` borrowed through `lparam`, which lives
    // across the call.
    unsafe {
        let _ = EnumWindows(Some(app_window), LPARAM((&raw mut windows) as isize));
    }
    windows
        .into_iter()
        .map(|raw| app_for_window(HWND(raw as *mut c_void)))
        .collect()
}

/// Collects visible, titled, unowned windows that are not tool windows: the ones in Alt+Tab.
unsafe extern "system" fn app_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the `Vec<isize>` its caller passed, alive for the enumeration.
    let windows = unsafe { &mut *(lparam.0 as *mut Vec<isize>) };
    // SAFETY: `hwnd` is a window the enumeration handed us.
    let shown = unsafe { IsWindowVisible(hwnd) }.as_bool()
        // SAFETY: as above.
        && unsafe { GetWindowTextLengthW(hwnd) } > 0
        // SAFETY: as above.
        && unsafe { GetWindow(hwnd, GW_OWNER) }.ok().is_none_or(|owner| owner.is_invalid())
        // SAFETY: as above.
        && (unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32 & WS_EX_TOOLWINDOW.0) == 0;
    if shown {
        windows.push(hwnd.0 as isize);
    }
    BOOL(1)
}

// The UIA thread.

type Job = Box<dyn FnOnce(&mut Uia) + Send>;

/// State that lives on the UIA thread: the automation object and the focused elements kept
/// for later calls, by id.
struct Uia {
    automation: IUIAutomation,
    held: HashMap<u64, IUIAutomationElement>,
    next: u64,
}

/// COM for this thread, released when the thread ends.
struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: pairs the successful `CoInitializeEx` on this thread.
        unsafe { CoUninitialize() };
    }
}

/// The UIA thread's job queue; `None` when the thread or UI Automation could not start.
static JOBS: OnceLock<Option<Mutex<Sender<Job>>>> = OnceLock::new();

/// The UIA thread's job queue, starting the thread on first use.
fn jobs() -> Option<&'static Mutex<Sender<Job>>> {
    JOBS.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<Job>();
        let (ready, started) = mpsc::channel::<bool>();
        let spawned = thread::Builder::new()
            .name("utter-uia".into())
            .spawn(move || {
                let Some((_apartment, mut uia)) = start_uia() else {
                    let _ = ready.send(false);
                    return;
                };
                let _ = ready.send(true);
                while let Ok(job) = receiver.recv() {
                    job(&mut uia);
                }
            });
        if let Err(error) = spawned {
            tracing::error!(%error, "the UI Automation thread could not start");
            return None;
        }
        if started.recv().unwrap_or(false) {
            Some(Mutex::new(sender))
        } else {
            None
        }
    })
    .as_ref()
}

/// Starts COM and UI Automation on the current thread, with lowered timeouts.
fn start_uia() -> Option<(Apartment, Uia)> {
    // SAFETY: first COM call on this new thread.
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if let Err(error) = initialized.ok() {
        tracing::error!(%error, "COM did not start on the UI Automation thread");
        return None;
    }
    let apartment = Apartment;
    // SAFETY: COM is initialized on this thread; CUIAutomation8 is UI Automation's class.
    let automation: IUIAutomation =
        match unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) } {
            Ok(automation) => automation,
            Err(error) => {
                tracing::error!(%error, "UI Automation is not available");
                return None;
            }
        };
    match automation.cast::<IUIAutomation2>() {
        Ok(two) => {
            // SAFETY: plain setters on a live object.
            let set = unsafe { two.SetConnectionTimeout(UIA_TIMEOUT_MS) }
                // SAFETY: as above.
                .and_then(|()| unsafe { two.SetTransactionTimeout(UIA_TIMEOUT_MS) });
            if let Err(error) = set {
                tracing::warn!(%error, "UI Automation timeouts not lowered");
            }
        }
        Err(error) => {
            tracing::warn!(%error, "no IUIAutomation2; UI Automation timeouts not lowered")
        }
    }
    Some((
        apartment,
        Uia {
            automation,
            held: HashMap::new(),
            next: 1,
        },
    ))
}

/// Runs `work` on the UIA thread and waits up to `wait` for its answer.
fn run<T: Send + 'static>(
    wait: Duration,
    work: impl FnOnce(&mut Uia) -> T + Send + 'static,
) -> Option<T> {
    let (answer, answered) = mpsc::channel();
    let job: Job = Box::new(move |uia| {
        let _ = answer.send(work(uia));
    });
    jobs()?
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .send(job)
        .ok()?;
    answered.recv_timeout(wait).ok()
}

/// Runs `work` on the UIA thread without waiting.
fn post(work: impl FnOnce(&mut Uia) + Send + 'static) {
    if let Some(jobs) = jobs() {
        let _ = jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(Box::new(work));
    }
}

/// The control type's name for the log, and whether it is a text field, never one, or neither.
fn control_type(id: UIA_CONTROLTYPE_ID) -> (&'static str, Option<bool>) {
    if let Some((_, name)) = TEXT.iter().find(|(raw, _)| *raw == id.0) {
        return (name, Some(true));
    }
    if let Some((_, name)) = NOT_TEXT.iter().find(|(raw, _)| *raw == id.0) {
        return (name, Some(false));
    }
    let name = OTHER
        .iter()
        .find(|(raw, _)| *raw == id.0)
        .map_or("other", |(_, name)| name);
    (name, None)
}

/// What the focused element is, whether it takes text, and whether it is a password field
/// (`None` when it did not say).
fn describe(element: &IUIAutomationElement) -> (Editable, FieldKind, Option<bool>) {
    // SAFETY: getters on a live element on its own thread.
    let secure = unsafe { element.CurrentIsPassword() }
        .ok()
        .map(|b| b.as_bool());
    // SAFETY: as above.
    let (role, text_control) =
        unsafe { element.CurrentControlType() }.map_or(("unknown", None), control_type);
    // SAFETY: as above.
    let framework = unsafe { element.CurrentFrameworkId() }
        .ok()
        .map(|id| text_of(&id))
        .filter(|id| !id.is_empty());
    let kind = |why| FieldKind {
        role: role.to_owned(),
        framework: framework.clone(),
        why,
    };
    if secure == Some(true) {
        return (Editable::Yes, kind("password field"), secure);
    }
    if text_control == Some(true) {
        return (Editable::Yes, kind("text control"), secure);
    }
    // SAFETY: as above; an unsupported pattern is an error.
    let value: Option<IUIAutomationValuePattern> =
        unsafe { element.GetCurrentPatternAs(UIA_ValuePatternId) }.ok();
    // SAFETY: as above.
    if value.is_some_and(|v| unsafe { v.CurrentIsReadOnly() }.is_ok_and(|b| !b.as_bool())) {
        return (Editable::Yes, kind("writable value"), secure);
    }
    if text_pattern(element).is_some() {
        return (Editable::Yes, kind("text pattern"), secure);
    }
    if text_control == Some(false) {
        return (Editable::No, kind("not a text control"), secure);
    }
    (Editable::Unknown, kind("undescribed"), secure)
}

/// The element's Text pattern, if it supports one.
fn text_pattern(element: &IUIAutomationElement) -> Option<IUIAutomationTextPattern> {
    // SAFETY: a getter on a live element on its own thread; unsupported is an error.
    unsafe { element.GetCurrentPatternAs(UIA_TextPatternId) }.ok()
}

/// The first selection range: the caret, or the selected text.
fn caret(pattern: &IUIAutomationTextPattern) -> Option<IUIAutomationTextRange> {
    // SAFETY: calls on live objects on their own thread.
    unsafe {
        let ranges = pattern.GetSelection().ok()?;
        if ranges.Length().ok()? < 1 {
            return None;
        }
        ranges.GetElement(0).ok()
    }
}

/// The text from `count` characters before the start of `range` (negative) or after its end
/// (positive) up to that edge. The range is cloned first: moving a range moves the original
/// (os-integration.md, pitfall 16).
fn beside(range: &IUIAutomationTextRange, count: i32, max: i32) -> Option<String> {
    // SAFETY: calls on live objects on their own thread.
    unsafe {
        let side = range.Clone().ok()?;
        if count < 0 {
            side.MoveEndpointByRange(
                TextPatternRangeEndpoint_End,
                range,
                TextPatternRangeEndpoint_Start,
            )
            .ok()?;
            side.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, count)
                .ok()?;
        } else {
            side.MoveEndpointByRange(
                TextPatternRangeEndpoint_Start,
                range,
                TextPatternRangeEndpoint_End,
            )
            .ok()?;
            side.MoveEndpointByUnit(TextPatternRangeEndpoint_End, TextUnit_Character, count)
                .ok()?;
        }
        side.GetText(max).ok().map(|text| text_of(&text))
    }
}

/// The element's name, if it is short enough to harvest.
fn name(element: &IUIAutomationElement) -> Option<String> {
    // SAFETY: a getter on a live element on its own thread.
    let name = text_of(&unsafe { element.CurrentName() }.ok()?);
    (!name.is_empty() && name.chars().count() <= MAX_HARVESTED_CHARACTERS).then_some(name)
}

/// The names of the window's elements, up to depth 4 and 200 elements, within the deadline.
fn harvest(uia: &Uia, window: HWND, deadline: Instant) -> Vec<String> {
    // SAFETY: a call on a live object on its own thread; a stale `window` fails.
    let Ok(root) = (unsafe { uia.automation.ElementFromHandle(window) }) else {
        return Vec::new();
    };
    // SAFETY: as above.
    let Ok(walker) = (unsafe { uia.automation.ControlViewWalker() }) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut visited = 0;
    let mut stack = vec![(root, 0usize)];
    while let Some((element, depth)) = stack.pop() {
        if visited >= MAX_ELEMENTS || Instant::now() >= deadline {
            break;
        }
        visited += 1;
        found.extend(name(&element));
        if depth >= MAX_DEPTH {
            continue;
        }
        let mut children = Vec::new();
        // SAFETY: as above; the end of the list is an error.
        let mut child = unsafe { walker.GetFirstChildElement(&element) }.ok();
        while let Some(current) = child {
            if children.len() + visited >= MAX_ELEMENTS || Instant::now() >= deadline {
                break;
            }
            // SAFETY: as above.
            child = unsafe { walker.GetNextSiblingElement(&current) }.ok();
            children.push((current, depth + 1));
        }
        stack.extend(children.into_iter().rev());
    }
    found
}

pub(super) fn read_around_cursor(
    app: &App,
    bound: usize,
    harvest_names: bool,
    budget: Duration,
) -> FieldText {
    let none = FieldText {
        how: "none",
        ..FieldText::default()
    };
    let Some(window) = foreground() else {
        return none;
    };
    if window_pid(window) != app.pid && app_for_window(window).pid != app.pid {
        return none;
    }
    let deadline = Instant::now() + budget;
    let window = window.0 as isize;
    let reach = i32::try_from(bound).unwrap_or(i32::MAX);
    run(budget + Duration::from_millis(200), move |uia| {
        // SAFETY: a call on a live object on its own thread.
        let Ok(focused) = (unsafe { uia.automation.GetFocusedElement() }) else {
            return none;
        };
        let (editable, _, secure) = describe(&focused);
        // Nothing is read of a password field, or of one that may be.
        if secure != Some(false) {
            return FieldText {
                secure,
                found: true,
                editable: editable == Editable::Yes,
                how: if secure.is_some() {
                    "secure"
                } else {
                    "no answer"
                },
                ..FieldText::default()
            };
        }
        let mut text = FieldText {
            secure,
            found: true,
            editable: editable == Editable::Yes,
            how: "no text pattern",
            ..FieldText::default()
        };
        if let Some(range) = text_pattern(&focused).as_ref().and_then(caret) {
            // SAFETY: a call on a live range on its own thread.
            text.selected = unsafe { range.GetText(MAX_SELECTION_CHARACTERS) }
                .map(|s| text_of(&s))
                .unwrap_or_default();
            text.before = beside(&range, -reach, reach).unwrap_or_default();
            text.after = beside(&range, reach, reach).unwrap_or_default();
            text.how = "text pattern";
        }
        if harvest_names && Instant::now() < deadline {
            text.harvested = harvest(uia, HWND(window as *mut c_void), deadline);
        }
        text
    })
    .unwrap_or(FieldText {
        how: "timed out",
        ..FieldText::default()
    })
}

pub(super) fn target(own_pid: u32, _wake: bool) -> Option<Target> {
    let window = foreground()?;
    let app = app_for_window(window);
    let window = window.0 as isize;
    let unread = |app, why, secure, answered| Target {
        app,
        editable: Editable::Unknown,
        kind: FieldKind {
            why,
            ..FieldKind::default()
        },
        secure,
        answered,
        field: None,
    };
    if app.pid == own_pid {
        return Some(unread(app, "not read", Some(false), true));
    }
    let described = run(TARGET_WAIT, move |uia| {
        // SAFETY: a call on a live object on its own thread.
        let focused = unsafe { uia.automation.GetFocusedElement() }.ok()?;
        let (editable, kind, secure) = describe(&focused);
        let held = uia.next;
        uia.next += 1;
        uia.held.insert(held, focused);
        while uia.held.len() > MAX_HELD {
            let Some(oldest) = uia.held.keys().min().copied() else {
                break;
            };
            uia.held.remove(&oldest);
        }
        Some((editable, kind, secure, held))
    });
    Some(match described {
        Some(Some((editable, kind, secure, held))) => Target {
            app,
            editable,
            kind,
            secure,
            answered: true,
            field: Some(Field { held, window }),
        },
        Some(None) => unread(app, "no focused element", None, true),
        None => unread(app, "timed out", None, false),
    })
}

pub(super) fn compare(before: &Target, now: &Target) -> Comparison {
    let app_same = before.app.pid == now.app.pid && before.app.id == now.app.id;
    let (Some(a), Some(b)) = (&before.field, &now.field) else {
        return Comparison {
            app_same,
            window_same: true,
            field_same: true,
        };
    };
    let (first, second) = (a.held, b.held);
    let field_same = run(COMPARE_WAIT, move |uia| {
        let (x, y) = (uia.held.get(&first)?, uia.held.get(&second)?);
        // SAFETY: a call on live objects on their own thread.
        unsafe { uia.automation.CompareElements(x, y) }
            .ok()
            .map(|same| same.as_bool())
    })
    .flatten()
    .unwrap_or(true);
    Comparison {
        app_same,
        window_same: a.window == b.window,
        field_same,
    }
}

pub(super) fn read_back(target: &Target, written: &str) -> ReadBack {
    let Some(field) = &target.field else {
        return ReadBack {
            how: "no field",
            ..ReadBack::default()
        };
    };
    let held = field.held;
    let reach = i32::try_from(written.chars().count() + READ_BACK_SLACK).unwrap_or(i32::MAX);
    run(READ_BACK_WAIT, move |uia| {
        let element = uia.held.get(&held)?;
        if let Some(pattern) = text_pattern(element) {
            let whole = document(&pattern);
            let around = caret(&pattern).and_then(|range| {
                Some(beside(&range, -reach, reach)? + &beside(&range, reach, reach)?)
            });
            let read = match (whole, around) {
                // NUL keeps a match from spanning the two reads.
                (Some(whole), Some(around)) => Some((whole + "\0" + &around, "document and caret")),
                (Some(whole), None) => Some((whole, "document")),
                (None, Some(around)) => Some((around, "around caret")),
                (None, None) => None,
            };
            if let Some((text, how)) = read {
                return Some(ReadBack {
                    at_range: None,
                    whole_value: Some(plain(&text)),
                    how,
                });
            }
        }
        // SAFETY: a getter on a live element on its own thread; unsupported is an error.
        let value: IUIAutomationValuePattern =
            unsafe { element.GetCurrentPatternAs(UIA_ValuePatternId) }.ok()?;
        // SAFETY: as above.
        let whole = text_of(&unsafe { value.CurrentValue() }.ok()?);
        Some(ReadBack {
            at_range: None,
            whole_value: Some(plain(&whole)),
            how: "value",
        })
    })
    .flatten()
    .unwrap_or(ReadBack {
        how: "not readable",
        ..ReadBack::default()
    })
}

pub(super) fn read_field(target: &Target, bound: usize) -> FieldNow {
    let Some(field) = &target.field else {
        return FieldNow {
            how: "no field",
            ..FieldNow::default()
        };
    };
    let held = field.held;
    let reach = i32::try_from(bound).unwrap_or(i32::MAX);
    let tail_length = bound * 2;
    run(READ_BACK_WAIT, move |uia| {
        let element = uia.held.get(&held)?;
        // SAFETY: calls on live objects on their own thread.
        let focused = unsafe { uia.automation.GetFocusedElement() }
            .ok()
            // SAFETY: as above.
            .and_then(|now| unsafe { uia.automation.CompareElements(element, &now) }.ok())
            .map(|same| same.as_bool());
        let (_, _, secure) = describe(element);
        if secure == Some(true) {
            return Some(FieldNow {
                held: true,
                focused,
                secure: true,
                how: "secure",
                ..FieldNow::default()
            });
        }
        let mut read = FieldNow {
            held: true,
            focused,
            how: "no text",
            ..FieldNow::default()
        };
        if secure.is_none() {
            return Some(read);
        }
        if let Some(pattern) = text_pattern(element) {
            if let Some(range) = caret(&pattern) {
                // SAFETY: a call on a live range on its own thread.
                let selected = unsafe { range.GetText(MAX_SELECTION_CHARACTERS) }
                    .map(|s| text_of(&s))
                    .unwrap_or_default();
                let before = beside(&range, -reach, reach).unwrap_or_default();
                let after = beside(&range, reach, reach).unwrap_or_default();
                read.around = plain(&(before + &selected + &after));
                read.how = "text pattern";
                read.answered = true;
            }
            if let Some(whole) = document(&pattern) {
                read.tail = tail(&plain(&whole), tail_length);
                read.answered = true;
            }
        } else {
            // SAFETY: a getter on a live element on its own thread; unsupported is an error.
            let value: Option<IUIAutomationValuePattern> =
                unsafe { element.GetCurrentPatternAs(UIA_ValuePatternId) }.ok();
            // SAFETY: as above.
            if let Some(whole) = value.and_then(|v| unsafe { v.CurrentValue() }.ok()) {
                read.tail = tail(&plain(&text_of(&whole)), tail_length);
                read.how = "value";
                read.answered = true;
            }
        }
        Some(read)
    })
    .flatten()
    // The field was kept at the paste, so the read timed out; `answered` stays false.
    .unwrap_or(FieldNow {
        held: true,
        how: "not readable",
        ..FieldNow::default()
    })
}

/// The last `count` characters of `text`.
fn tail(text: &str, count: usize) -> String {
    let skip = text.chars().count().saturating_sub(count);
    text.chars().skip(skip).collect()
}

/// The field's whole text, or `None` when it is longer than `READ_BACK_DOCUMENT`.
fn document(pattern: &IUIAutomationTextPattern) -> Option<String> {
    // SAFETY: calls on live objects on their own thread.
    let text = unsafe {
        pattern
            .DocumentRange()
            .ok()?
            .GetText(READ_BACK_DOCUMENT + 1)
    }
    .ok()?;
    let text = text_of(&text);
    (text.chars().count() <= READ_BACK_DOCUMENT as usize).then_some(text)
}

/// A COM string as text; half a surrogate pair becomes U+FFFD.
fn text_of(text: &BSTR) -> String {
    String::from_utf16_lossy(text)
}

/// `text` with no-break spaces as spaces and CR LF or CR as LF: Chromium and Win32 fields report
/// pasted spaces and line feeds in those forms.
fn plain(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace(['\u{a0}', '\u{202f}'], " ")
}

#[cfg(test)]
mod tests {
    use super::plain;

    #[test]
    fn plain_reads_no_break_spaces_and_crlf_as_pasted() {
        assert_eq!(
            plain("Hi\u{a0}there,\r\nall\rof\u{202f}you"),
            "Hi there,\nall\nof you"
        );
    }
}
