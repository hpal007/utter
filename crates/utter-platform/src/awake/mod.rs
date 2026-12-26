//! Keeping the computer awake while work the person is waiting for runs with nothing on screen:
//! a meeting as it records, and its write-up after Stop. Idle sleep and App Nap are held off for
//! as long as a [`KeptAwake`] or a [`KeptAwakeAnywhere`] lives; the display may still sleep, and
//! closing a laptop's lid still sleeps it.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
use macos as os;
#[cfg(windows)]
use windows as os;

/// Other OSes: nothing is held.
#[cfg(not(any(target_os = "macos", windows)))]
mod os {
    pub(super) struct Held;
    pub(super) fn hold(_reason: &str) -> Option<Held> {
        None
    }
}

/// Idle sleep held off until it is dropped, on the thread that made it.
pub struct KeptAwake {
    _held: Option<os::Held>,
}

impl std::fmt::Debug for KeptAwake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeptAwake").finish_non_exhaustive()
    }
}

/// Holds off idle sleep and App Nap for `reason` (shown by `pmset -g assertions` on a Mac) until
/// the value is dropped. Where the OS refuses, nothing is held and the work goes on.
pub fn keep_awake(reason: &str) -> KeptAwake {
    KeptAwake {
        _held: os::hold(reason),
    }
}

/// Idle sleep held off on a thread of its own until the value is dropped, on any thread: for
/// work no one thread owns, such as a meeting as it records. Windows ties the hold to the thread
/// that took it, so a [`KeptAwake`] cannot move.
pub struct KeptAwakeAnywhere {
    /// Dropping it ends the holding thread's wait.
    _stop: std::sync::mpsc::Sender<()>,
}

impl std::fmt::Debug for KeptAwakeAnywhere {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeptAwakeAnywhere").finish_non_exhaustive()
    }
}

/// Holds off idle sleep and App Nap for `reason` from a thread of its own until the value is
/// dropped. Where no thread can be made, or the OS refuses, nothing is held and the work goes on.
pub fn keep_awake_anywhere(reason: &str) -> KeptAwakeAnywhere {
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let reason = reason.to_owned();
    let _ = std::thread::Builder::new()
        .name("utter-awake".into())
        .spawn(move || {
            let _held = keep_awake(&reason);
            // Returns once the sender is dropped.
            let _ = stopped.recv();
        });
    KeptAwakeAnywhere { _stop: stop }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hold_made_on_one_thread_can_be_dropped_on_another() {
        let held = keep_awake_anywhere("utter-platform test");
        std::thread::spawn(move || drop(held))
            .join()
            .expect("dropped on another thread");
    }
}
