//! Reads the modifier keys straight from the hardware, so the hold watchdog can end a hold
//! whose key-up was lost.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
pub(super) use macos::modifier_is_down;
#[cfg(windows)]
pub(super) use windows::{key_reads_down, modifier_is_down};

/// Unknown on other OSes.
#[cfg(not(any(target_os = "macos", windows)))]
pub(super) fn modifier_is_down(_: u16) -> Option<bool> {
    None
}
