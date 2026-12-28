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

/// Keeps Alt pressed alone from putting `hwnd` in menu mode. Windows then waits for a menu's key,
/// Utter's windows have no menu to leave it by, and quitting waits too. Alt is a key people pick
/// to dictate with, so they press it alone here. On the window's own thread.
#[cfg(windows)]
pub fn ignore_lone_alt(hwnd: isize) {
    let hwnd = windows::Win32::Foundation::HWND(hwnd as *mut core::ffi::c_void);
    // SAFETY: `hwnd` is a live window of this process and thread (the caller passes Tauri's own
    // handle, on the main thread); `no_menu_mode` lives as long as the program.
    let set =
        unsafe { windows::Win32::UI::Shell::SetWindowSubclass(hwnd, Some(no_menu_mode), 2, 0) };
    if !set.as_bool() {
        tracing::warn!("Alt pressed alone still opens the window's menu mode");
    }
}

/// Whether a `WM_SYSCOMMAND` is Alt (or F10) pressed alone: the keyboard's menu command with no
/// letter. Alt+Space, the window's own menu, has one.
#[cfg(windows)]
fn is_lone_alt(command: usize, letter: isize) -> bool {
    // The low four bits are Windows' own.
    (command & 0xFFF0) == windows::Win32::UI::WindowsAndMessaging::SC_KEYMENU as usize
        && letter == 0
}

/// A window's procedure in front of Tauri's: Alt pressed alone does nothing.
#[cfg(windows)]
unsafe extern "system" fn no_menu_mode(
    hwnd: windows::Win32::Foundation::HWND,
    message: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
    _id: usize,
    _data: usize,
) -> windows::Win32::Foundation::LRESULT {
    if message == windows::Win32::UI::WindowsAndMessaging::WM_SYSCOMMAND
        && is_lone_alt(wparam.0, lparam.0)
    {
        return windows::Win32::Foundation::LRESULT(0);
    }
    // SAFETY: as in `never_activate`.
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

/// Hides `hwnd`, as [`show_without_activating`] shows it: without tao, which never heard of it.
#[cfg(windows)]
pub fn hide(hwnd: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
    let hwnd = windows::Win32::Foundation::HWND(hwnd as *mut core::ffi::c_void);
    // SAFETY: as in `make_overlay`; hiding a window we own.
    let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
}

/// Lets clicks on `hwnd` through to what is under it (`through`), or takes them. Tauri's
/// `set_ignore_cursor_events` is not used once the window shows: tao writes its own record of the
/// window's styles back, in which a window shown by [`show_without_activating`] is hidden, and so
/// hides it.
#[cfg(windows)]
pub fn let_clicks_through(hwnd: isize, through: bool) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, WS_EX_LAYERED, WS_EX_TRANSPARENT,
    };
    let hwnd = windows::Win32::Foundation::HWND(hwnd as *mut core::ffi::c_void);
    // The two together let a click reach another app's window.
    let bits = (WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0) as isize;
    // SAFETY: as in `make_overlay`; two style bits of a window we own.
    unsafe {
        let extended = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let wanted = if through {
            extended | bits
        } else {
            extended & !bits
        };
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, wanted);
        if let Err(error) = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        ) {
            tracing::warn!(%error, "overlay clicks not switched");
        }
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

#[cfg(all(test, windows))]
mod tests {
    use super::is_lone_alt;
    use windows::Win32::UI::WindowsAndMessaging::{SC_CLOSE, SC_KEYMENU};

    #[test]
    fn only_alt_with_no_letter_is_ignored() {
        assert!(is_lone_alt(SC_KEYMENU as usize, 0));
        assert!(!is_lone_alt(SC_KEYMENU as usize, ' ' as isize));
        assert!(!is_lone_alt(SC_CLOSE as usize, 0));
    }
}
