//! Window flags Tauri does not set: the recording overlay never takes focus from the person's
//! text field (reference/guides/tauri.md, "The recording overlay"), and the note pop-up shows
//! over a full-screen app.

/// Makes `hwnd` a topmost tool window that is never activated, not even by a click on it, and
/// stays out of Alt+Tab.
#[cfg(windows)]
pub fn make_overlay(hwnd: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SetWindowLongPtrW, SetWindowPos, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    // SAFETY: `hwnd` is a live window owned by this process (the caller passes Tauri's own
    // overlay handle); these calls read and change its style bits and put `never_activate`, a
    // procedure that lives as long as the program, in front of its own.
    unsafe {
        let extended = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            extended | (WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) as isize,
        );
        if let Err(error) = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        ) {
            tracing::warn!(%error, "overlay style not applied");
        }
        // `WS_EX_NOACTIVATE` alone still lets a click activate the window; the subclass answers
        // `WM_MOUSEACTIVATE` with `MA_NOACTIVATE` (tauri.md, "The recording overlay").
        if !windows::Win32::UI::Shell::SetWindowSubclass(hwnd, Some(never_activate), 1, 0).as_bool()
        {
            tracing::warn!("overlay click activation not stopped");
        }
    }
}

/// The overlay's window procedure in front of Tauri's: a click never activates it.
#[cfg(windows)]
unsafe extern "system" fn never_activate(
    hwnd: windows::Win32::Foundation::HWND,
    message: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
    _id: usize,
    _data: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{MA_NOACTIVATE, WM_MOUSEACTIVATE};
    if message == WM_MOUSEACTIVATE {
        return windows::Win32::Foundation::LRESULT(MA_NOACTIVATE as isize);
    }
    // SAFETY: called by Windows with this window's own message; every other message goes on
    // to the procedure the subclass sits in front of, unchanged.
    unsafe { windows::Win32::UI::Shell::DefSubclassProc(hwnd, message, wparam, lparam) }
}

/// Shows `hwnd` without activating it, and puts it back on top.
#[cfg(windows)]
pub fn show_without_activating(hwnd: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_TOPMOST, SW_SHOWNA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, ShowWindow,
    };
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    // SAFETY: as in `make_overlay`; showing and re-ordering a window we own.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNA);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// Lets `ns_window` show on every space, an app's full-screen one included, so a window shown
/// while another app is full screen opens over it there.
#[cfg(target_os = "macos")]
pub fn show_over_full_screen(ns_window: *mut std::ffi::c_void) {
    use objc2_app_kit::{NSWindow, NSWindowCollectionBehavior};
    if ns_window.is_null() {
        return;
    }
    // SAFETY: `ns_window` is a live NSWindow owned by this process (Tauri's own handle for one
    // of its windows), and the caller is on the main thread, where AppKit windows are changed.
    let window = unsafe { &*ns_window.cast::<NSWindow>() };
    window.setCollectionBehavior(
        window.collectionBehavior()
            | NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
}
