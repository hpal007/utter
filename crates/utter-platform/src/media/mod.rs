//! Pauses playing media as a meeting starts and resumes it at the end, on Windows only. Which
//! apps to pause is decided in `utter_core::meetings::media`; this module lists what plays and
//! sends the pause or play.
//!
//! macOS has no public way to pause one app: its play/pause key goes to whichever app holds the
//! media keys, and opens Music when none does.

#[cfg(windows)]
mod windows;

#[cfg(windows)]
use windows as os;

/// Other OSes: nothing plays, nothing is paused.
#[cfg(not(windows))]
mod os {
    pub(super) fn playing() -> Vec<String> {
        Vec::new()
    }
    pub(super) fn pause(_apps: &[String]) -> bool {
        false
    }
    pub(super) fn play(_apps: &[String]) {}
}

/// The apps playing now: on Windows each playing media session, by its app id; always empty
/// elsewhere.
pub fn playing() -> Vec<String> {
    os::playing()
}

/// Pauses the media session of each of `apps` (from [`playing`]) and returns whether a pause was
/// sent.
pub fn pause(apps: &[String]) -> bool {
    !apps.is_empty() && os::pause(apps)
}

/// Resumes `apps` that [`pause`] paused.
pub fn play(apps: &[String]) {
    if !apps.is_empty() {
        os::play(apps);
    }
}
