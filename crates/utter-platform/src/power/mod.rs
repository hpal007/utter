//! The computer going to sleep and waking: a laptop's lid closed, Sleep chosen, or a sleep the
//! app did not hold off. A meeting recording then stops and is kept.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
use macos as os;
#[cfg(windows)]
use windows as os;

/// Other OSes: nothing is watched.
#[cfg(not(any(target_os = "macos", windows)))]
mod os {
    pub(super) fn watch(_on: Box<dyn Fn(super::Power) + Send + Sync>) {}
}

/// What the computer is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    /// About to sleep. The OS gives the app a few seconds at most; `on` should finish quickly.
    Sleeping,
    /// Awake again.
    Woke,
}

/// Calls `on` as the computer goes to sleep and as it wakes, for the app's life. Call once;
/// on a Mac, `on` runs on the main thread, on Windows on one of the system's.
pub fn watch(on: impl Fn(Power) + Send + Sync + 'static) {
    os::watch(Box::new(on));
}
