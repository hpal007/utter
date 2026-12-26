//! Where the pointer is and whether its button is held, read from any thread, so the overlay's
//! pointer check does not wait on the main thread.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
use macos as os;
#[cfg(windows)]
use windows as os;

/// Other OSes: not read.
#[cfg(not(any(target_os = "macos", windows)))]
mod os {
    pub(super) fn location() -> Option<(f64, f64)> {
        None
    }
    pub(super) fn left_button_down() -> Option<bool> {
        None
    }
}

/// The pointer on the desktop, from the main display's top-left corner: in points on macOS, in
/// pixels on Windows.
pub fn location() -> Option<(f64, f64)> {
    os::location()
}

/// Whether the mouse button that clicks (the left one, unless swapped) is held now; `None` where
/// it is not read.
pub fn left_button_down() -> Option<bool> {
    os::left_button_down()
}
