//! Moving a file to the Trash (the Recycle Bin on Windows), where the person can put it back:
//! a meeting deleted from the window goes there, never deleted for good.

use std::path::Path;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
use macos as os;
#[cfg(windows)]
use windows as os;

/// Other OSes: there is no Trash to move to.
#[cfg(not(any(target_os = "macos", windows)))]
mod os {
    pub(super) fn trash(_path: &std::path::Path) -> Result<(), String> {
        Err("There is no Trash on this computer.".into())
    }
}

/// What this OS calls it.
pub const NAME: &str = if cfg!(windows) {
    "Recycle Bin"
} else {
    "Trash"
};

/// Moves the file at `path` to the Trash; an error says why it stayed.
pub fn trash(path: &Path) -> Result<(), String> {
    os::trash(path)
}
