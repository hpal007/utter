//! Windows delivery: the Win32 clipboard and `SendInput`.
//!
//! Every clipboard call runs on one `utter-clipboard` thread that owns a message-only window:
//! `SetClipboardData` needs an owner window (OpenClipboard's remarks), an open clipboard
//! cannot move between threads, and the owner must pump messages so other apps emptying the
//! clipboard are not kept waiting.

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, WPARAM};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS,
    KEYBDINPUT, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MapVirtualKeyExW, SendInput, VIRTUAL_KEY,
    VK_CONTROL, VK_LWIN, VK_MENU, VK_RETURN, VK_RWIN, VK_SHIFT, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GetForegroundWindow, GetMessageW,
    GetWindowThreadProcessId, HWND_MESSAGE, MSG, PostMessageW, TranslateMessage, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_APP,
};
use windows::core::{PCWSTR, w};

use super::{DeliveryError, SYNTHETIC_EVENT_MARK};

/// Standard formats (clipboard-formats.md, "Standard Clipboard Formats").
const CF_BITMAP: u32 = 2;
const CF_METAFILEPICT: u32 = 3;
const CF_PALETTE: u32 = 9;
const CF_UNICODETEXT: u32 = 13;
const CF_ENHMETAFILE: u32 = 14;
const CF_OWNERDISPLAY: u32 = 0x0080;
const CF_DSPTEXT: u32 = 0x0081;
const CF_DSPBITMAP: u32 = 0x0082;
const CF_DSPMETAFILEPICT: u32 = 0x0083;
const CF_DSPENHMETAFILE: u32 = 0x008E;
/// `CF_PRIVATEFIRST..=CF_PRIVATELAST`: handles the system does not own or free.
const CF_PRIVATE: std::ops::RangeInclusive<u32> = 0x0200..=0x02FF;

/// Formats whose handle is not plain global memory, so they cannot be copied as bytes.
/// `CF_BITMAP` comes back through `CF_DIB`, which the system synthesizes and we keep.
const NOT_GLOBAL: [u32; 9] = [
    CF_BITMAP,
    CF_METAFILEPICT,
    CF_PALETTE,
    CF_ENHMETAFILE,
    CF_OWNERDISPLAY,
    CF_DSPTEXT,
    CF_DSPBITMAP,
    CF_DSPMETAFILEPICT,
    CF_DSPENHMETAFILE,
];

/// Formats larger than this are not saved.
const MAX_FORMAT_BYTES: usize = 64 * 1024 * 1024;
/// `OpenClipboard` fails while another process has it open, so it is retried a few times.
const OPEN_ATTEMPTS: u32 = 5;
const OPEN_RETRY: Duration = Duration::from_millis(5);
/// Tells the clipboard thread there are jobs waiting.
const WM_RUN_JOBS: u32 = WM_APP + 1;

/// One saved format.
#[derive(Debug)]
struct SavedFormat {
    format: u32,
    data: Vec<u8>,
}

/// Every global-memory format on the clipboard before our write.
#[derive(Debug, Default)]
pub(super) struct Snapshot {
    formats: Vec<SavedFormat>,
}

impl Snapshot {
    pub(super) fn format_count(&self) -> usize {
        self.formats.len()
    }
}

/// `GetClipboardSequenceNumber` right after our write.
#[derive(Debug, Clone, Copy)]
pub(super) struct Written(u32);

/// Windows needs no grant to post keys at the same integrity level.
pub(super) fn check_ready() -> Result<(), DeliveryError> {
    Ok(())
}

/// Saves the clipboard, then writes `text` to it with the history opt-out formats.
pub(super) fn save_and_write(text: &str) -> Result<(Snapshot, Written), DeliveryError> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    on_clipboard_thread(move |owner| {
        let clipboard = Open::new(owner)?;
        let snapshot = Snapshot {
            formats: read_formats(),
        };
        // SAFETY: the clipboard is open on this thread with `owner` as the window.
        unsafe { EmptyClipboard() }.map_err(|e| clipboard_error("EmptyClipboard", &e))?;
        if let Err(error) = set_global(CF_UNICODETEXT, as_bytes(&wide)) {
            // The clipboard is already empty: put the user's formats back.
            put_back(&snapshot.formats);
            return Err(DeliveryError::Clipboard(format!(
                "SetClipboardData: {error}"
            )));
        }
        for (name, value) in history_markers() {
            if let Some(format) = registered(name)
                && let Err(error) = set_global(format, &value.to_ne_bytes())
            {
                tracing::warn!(%error, "a clipboard history marker was not set");
            }
        }
        drop(clipboard);
        // SAFETY: no arguments; reads a counter.
        let sequence = unsafe { GetClipboardSequenceNumber() };
        Ok((snapshot, Written(sequence)))
    })?
}

/// The Unicode text on the clipboard, if any.
pub(super) fn clipboard_text() -> Option<String> {
    on_clipboard_thread(|owner| {
        let _clipboard = Open::new(owner).ok()?;
        read_text()
    })
    .ok()
    .flatten()
}

/// Restores `snapshot` if the clipboard still holds our write: the sequence number is
/// unchanged, or the text is still exactly `text`.
pub(super) fn restore_if_ours(snapshot: &Snapshot, written: &Written, text: &str) {
    let formats: Vec<SavedFormat> = snapshot
        .formats
        .iter()
        .map(|f| SavedFormat {
            format: f.format,
            data: f.data.clone(),
        })
        .collect();
    let expected = written.0;
    let text = text.to_owned();
    let outcome = on_clipboard_thread(move |owner| -> Result<bool, DeliveryError> {
        let clipboard = Open::new(owner)?;
        // SAFETY: no arguments; reads a counter.
        let unchanged = unsafe { GetClipboardSequenceNumber() } == expected;
        if !unchanged && read_text().as_deref() != Some(text.as_str()) {
            return Ok(false);
        }
        // SAFETY: the clipboard is open on this thread with `owner` as the window.
        unsafe { EmptyClipboard() }.map_err(|e| clipboard_error("EmptyClipboard", &e))?;
        put_back(&formats);
        drop(clipboard);
        Ok(true)
    });
    match outcome {
        Ok(Ok(restored)) => tracing::debug!(restored, "clipboard restore"),
        Ok(Err(error)) | Err(error) => tracing::warn!(%error, "clipboard not restored"),
    }
}

/// Whether Shift, Ctrl, Alt or either Windows key is held now.
pub(super) fn modifiers_held() -> bool {
    [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN]
        .into_iter()
        .any(|key| {
            // SAFETY: reads the asynchronous key state for a valid virtual-key code.
            let state = unsafe { GetAsyncKeyState(i32::from(key.0)) };
            state < 0
        })
}

/// Ctrl + `VK_V`, with scan codes from the foreground window's layout (as enigo sends them).
#[derive(Debug, Clone, Copy)]
pub(super) struct PasteChord;

impl PasteChord {
    pub(super) fn for_current_layout() -> Self {
        Self
    }

    /// Ctrl down, V down and up, `hold`, then Ctrl up. Ctrl up is sent even when the first call
    /// went through only in part, so Ctrl is never left down.
    pub(super) fn send(&self, hold: Duration) -> Result<(), DeliveryError> {
        let pressed = send(&[key(VK_CONTROL, false), key(VK_V, false), key(VK_V, true)]);
        if pressed.is_ok() {
            thread::sleep(hold);
        }
        let released = send(&[key(VK_CONTROL, true)]);
        pressed.and(released)
    }
}

/// Sends one Return key press.
pub(super) fn send_return() -> Result<(), DeliveryError> {
    send(&[key(VK_RETURN, false), key(VK_RETURN, true)])
}

/// One keyboard input marked as ours through `dwExtraInfo`.
fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    // SAFETY: plain reads of the foreground window, its thread's layout, and a key mapping; a
    // null window or layout yields thread 0 / the default layout, both accepted.
    let scan = unsafe {
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let layout = GetKeyboardLayout(thread);
        MapVirtualKeyExW(u32::from(vk.0), MAPVK_VK_TO_VSC, Some(layout))
    };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: u16::try_from(scan).unwrap_or(0),
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: SYNTHETIC_EVENT_MARK as usize,
            },
        },
    }
}

/// Sends `inputs`, failing unless every one went through.
fn send(inputs: &[INPUT]) -> Result<(), DeliveryError> {
    let size = i32::try_from(size_of::<INPUT>()).unwrap_or(i32::MAX);
    // SAFETY: `inputs` is a slice of fully initialised keyboard inputs and `size` is their size.
    let sent = unsafe { SendInput(inputs, size) };
    if usize::try_from(sent).is_ok_and(|n| n == inputs.len()) {
        Ok(())
    } else {
        // UIPI blocks input into a higher-integrity window (os-integration.md §2).
        Err(DeliveryError::Keystroke(format!(
            "{sent} of {} key events went through",
            inputs.len()
        )))
    }
}

/// The opt-out formats Chrome sets for Incognito copies (clipboard-formats.md).
fn history_markers() -> [(PCWSTR, u32); 3] {
    [
        (w!("ExcludeClipboardContentFromMonitorProcessing"), 1),
        (w!("CanIncludeInClipboardHistory"), 0),
        (w!("CanUploadToCloudClipboard"), 0),
    ]
}

/// The id of the registered clipboard format `name`.
fn registered(name: PCWSTR) -> Option<u32> {
    // SAFETY: `name` is a NUL-terminated wide string from `w!`.
    let format = unsafe { RegisterClipboardFormatW(name) };
    (format != 0).then_some(format)
}

/// An open clipboard, closed on drop.
struct Open;

impl Open {
    fn new(owner: HWND) -> Result<Self, DeliveryError> {
        let mut last = None;
        for attempt in 0..OPEN_ATTEMPTS {
            if attempt > 0 {
                thread::sleep(OPEN_RETRY);
            }
            // SAFETY: `owner` is this thread's live message-only window.
            match unsafe { OpenClipboard(Some(owner)) } {
                Ok(()) => return Ok(Self),
                Err(error) => last = Some(error),
            }
        }
        Err(DeliveryError::Clipboard(match last {
            Some(error) => format!("another app is holding the clipboard ({error})"),
            None => "another app is holding the clipboard".into(),
        }))
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: this thread opened the clipboard in `Open::new`.
        let _ = unsafe { CloseClipboard() };
    }
}

/// A global memory block we own until the clipboard takes it.
struct Global(HGLOBAL);

impl Global {
    fn with_bytes(bytes: &[u8]) -> Result<Self, String> {
        // SAFETY: allocates a movable block of the given size (at least one byte).
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) }
            .map_err(|e| format!("GlobalAlloc: {e}"))?;
        let block = Self(handle);
        // SAFETY: `handle` is a live movable block.
        let pointer = unsafe { GlobalLock(handle) };
        if pointer.is_null() {
            return Err("GlobalLock returned null".into());
        }
        // SAFETY: the block holds at least `bytes.len()` bytes and does not overlap `bytes`.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer.cast::<u8>(), bytes.len()) };
        // SAFETY: balances the lock above; a zero return means "now unlocked".
        let _ = unsafe { GlobalUnlock(handle) };
        Ok(block)
    }

    /// Gives the block to the clipboard, which frees it from now on.
    fn into_clipboard(self, format: u32) -> Result<(), String> {
        let handle = self.0;
        // SAFETY: the clipboard is open on this thread with an owner window; on success the
        // system owns `handle`, so it is not freed here.
        match unsafe { SetClipboardData(format, Some(HANDLE(handle.0))) } {
            Ok(_) => {
                std::mem::forget(self);
                Ok(())
            }
            Err(error) => Err(error.to_string()),
        }
    }
}

impl Drop for Global {
    fn drop(&mut self) {
        // SAFETY: we still own the block (it was not handed to the clipboard).
        let _ = unsafe { GlobalFree(Some(self.0)) };
    }
}

/// Sets each saved format on the emptied, open clipboard.
fn put_back(formats: &[SavedFormat]) {
    for saved in formats {
        if let Err(error) = set_global(saved.format, &saved.data) {
            tracing::warn!(format = saved.format, %error, "a saved clipboard format was not restored");
        }
    }
}

/// Puts `bytes` on the open clipboard as `format`.
fn set_global(format: u32, bytes: &[u8]) -> Result<(), String> {
    Global::with_bytes(bytes)?.into_clipboard(format)
}

/// Copies every global-memory format; the clipboard must be open on this thread.
fn read_formats() -> Vec<SavedFormat> {
    let mut formats = Vec::new();
    let mut format = 0;
    loop {
        // SAFETY: the clipboard is open on this thread.
        format = unsafe { EnumClipboardFormats(format) };
        if format == 0 {
            break;
        }
        if NOT_GLOBAL.contains(&format) || CF_PRIVATE.contains(&format) {
            continue;
        }
        match read_global(format) {
            Some(data) => formats.push(SavedFormat { format, data }),
            None => tracing::debug!(format, "clipboard format not saved"),
        }
    }
    formats
}

/// The bytes of one global-memory format, if it fits under the cap.
fn read_global(format: u32) -> Option<Vec<u8>> {
    // SAFETY: the clipboard is open on this thread; the handle stays valid until it closes.
    let handle = unsafe { GetClipboardData(format) }.ok()?;
    let block = HGLOBAL(handle.0);
    // SAFETY: `format` is a global-memory format, so `block` is a global memory handle.
    let size = unsafe { GlobalSize(block) };
    if size == 0 || size > MAX_FORMAT_BYTES {
        return None;
    }
    // SAFETY: as above; a null pointer is handled.
    let pointer = unsafe { GlobalLock(block) }.cast::<u8>();
    if pointer.is_null() {
        return None;
    }
    // SAFETY: the locked block is `size` bytes long and stays locked for the copy.
    let data = unsafe { std::slice::from_raw_parts(pointer, size) }.to_vec();
    // SAFETY: balances the lock above.
    let _ = unsafe { GlobalUnlock(block) };
    Some(data)
}

/// `CF_UNICODETEXT` up to its NUL; the clipboard must be open on this thread.
fn read_text() -> Option<String> {
    let bytes = read_global(CF_UNICODETEXT)?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_ne_bytes(*pair))
        .collect();
    let end = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    String::from_utf16(&units[..end]).ok()
}

fn as_bytes(units: &[u16]) -> &[u8] {
    // SAFETY: `u8` has no alignment or validity requirement and the length covers exactly the
    // same memory as `units`.
    unsafe { std::slice::from_raw_parts(units.as_ptr().cast::<u8>(), size_of_val(units)) }
}

fn clipboard_error(call: &str, error: &windows::core::Error) -> DeliveryError {
    DeliveryError::Clipboard(format!("{call}: {error}"))
}

type Job = Box<dyn FnOnce(HWND) + Send>;

/// The running `utter-clipboard` thread: a job queue and its window, as an address.
struct ClipboardThread {
    jobs: Sender<Job>,
    window: usize,
}

static CLIPBOARD_THREAD: OnceLock<Result<ClipboardThread, String>> = OnceLock::new();

/// Runs `job` on the clipboard thread with its window and waits for the answer.
fn on_clipboard_thread<R: Send + 'static>(
    job: impl FnOnce(HWND) -> R + Send + 'static,
) -> Result<R, DeliveryError> {
    let worker = CLIPBOARD_THREAD
        .get_or_init(start_clipboard_thread)
        .as_ref()
        .map_err(|e| DeliveryError::Clipboard(e.clone()))?;
    let (answer, answered) = mpsc::sync_channel(1);
    let stopped = || DeliveryError::Clipboard("the clipboard thread stopped".into());
    worker
        .jobs
        .send(Box::new(move |owner| {
            let _ = answer.send(job(owner));
        }))
        .map_err(|_| stopped())?;
    let window = HWND(worker.window as *mut c_void);
    // SAFETY: posting to a window is allowed from any thread; the window lives as long as the
    // clipboard thread, which never ends while the process runs.
    unsafe { PostMessageW(Some(window), WM_RUN_JOBS, WPARAM(0), LPARAM(0)) }
        .map_err(|e| clipboard_error("PostMessageW", &e))?;
    answered.recv().map_err(|_| stopped())
}

fn start_clipboard_thread() -> Result<ClipboardThread, String> {
    let (jobs, queue) = mpsc::channel::<Job>();
    let (ready, started) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("utter-clipboard".into())
        .spawn(move || run_clipboard_thread(&ready, &queue))
        .map_err(|e| format!("could not start the clipboard thread: {e}"))?;
    let window = started
        .recv()
        .map_err(|_| "the clipboard thread stopped".to_owned())??;
    Ok(ClipboardThread { jobs, window })
}

/// A message-only window of the system's `STATIC` class, destroyed on drop.
struct MessageWindow(HWND);

impl MessageWindow {
    fn new() -> Result<Self, String> {
        // SAFETY: creates a message-only child of `HWND_MESSAGE` from a system class; all
        // strings are NUL-terminated `w!` literals and no creation data is passed.
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("Utter clipboard"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .map_err(|e| format!("CreateWindowExW: {e}"))?;
        Ok(Self(window))
    }
}

impl Drop for MessageWindow {
    fn drop(&mut self) {
        // SAFETY: this thread created the window and destroys it once.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

/// The `utter-clipboard` thread: creates its window, reports it on `ready`, then pumps messages
/// and runs queued jobs until `WM_QUIT`.
fn run_clipboard_thread(ready: &mpsc::SyncSender<Result<usize, String>>, queue: &Receiver<Job>) {
    let window = match MessageWindow::new() {
        Ok(window) => window,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    if ready.send(Ok(window.0.0 as usize)).is_err() {
        return;
    }
    let mut message = MSG::default();
    loop {
        // SAFETY: `message` is a valid out-parameter; retrieves this thread's messages.
        let got = unsafe { GetMessageW(&mut message, None, 0, 0) };
        // 0 is WM_QUIT, -1 an error.
        if got.0 <= 0 {
            break;
        }
        if message.message == WM_RUN_JOBS {
            while let Ok(job) = queue.try_recv() {
                job(window.0);
            }
            continue;
        }
        // SAFETY: `message` was just filled in by `GetMessageW`.
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}
