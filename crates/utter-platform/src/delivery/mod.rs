//! Delivers dictated text into the focused field by clipboard paste, then puts the user's
//! clipboard back (reference/guides/os-integration.md, "Putting text into the field", steps 2–5
//! and 7).

use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
use macos as os;
#[cfg(windows)]
use windows as os;

/// Other OSes: every call fails without touching anything.
#[cfg(not(any(target_os = "macos", windows)))]
mod os {
    use super::DeliveryError;
    use std::time::Duration;

    pub(super) struct Snapshot;
    pub(super) struct Written;
    pub(super) struct PasteChord;

    impl Snapshot {
        pub(super) fn format_count(&self) -> usize {
            0
        }
    }

    impl PasteChord {
        pub(super) fn for_current_layout() -> Self {
            Self
        }
        pub(super) fn send(&self, _hold: Duration) -> Result<(), DeliveryError> {
            Err(unsupported())
        }
    }

    fn unsupported() -> DeliveryError {
        DeliveryError::Clipboard("not supported on this OS".into())
    }

    pub(super) fn check_ready() -> Result<(), DeliveryError> {
        Err(unsupported())
    }
    pub(super) fn save_and_write(_text: &str) -> Result<(Snapshot, Written), DeliveryError> {
        Err(unsupported())
    }
    pub(super) fn modifiers_held() -> bool {
        false
    }
    pub(super) fn send_return() -> Result<(), DeliveryError> {
        Err(unsupported())
    }
    pub(super) fn restore_if_ours(_snapshot: &Snapshot, _written: &Written, _text: &str) {}
    pub(super) fn clipboard_text() -> Option<String> {
        None
    }
}

/// The outcome of a paste.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PasteReport {
    /// How many clipboard formats were saved to put back later.
    pub saved_formats: usize,
    /// When the paste chord was sent; the words appear from about then.
    #[serde(skip)]
    pub sent: Instant,
}

#[derive(Debug, thiserror::Error)]
pub enum DeliveryError {
    #[error("Utter needs Accessibility access to paste")]
    AccessibilityNotGranted,
    #[error("the clipboard could not be used: {0}")]
    Clipboard(String),
    #[error("the paste keystroke could not be sent, and the words are on the clipboard: {0}")]
    Keystroke(String),
}

/// Stamped on every key event Utter posts (`eventSourceUserData` on macOS, `dwExtraInfo` on
/// Windows): "UTTR".
pub const SYNTHETIC_EVENT_MARK: i64 = 0x5554_5452;

/// How long the pasted text stays on the clipboard before the saved contents are restored.
const RESTORE_DELAY: Duration = Duration::from_millis(1000);
/// How long the modifier stays down after V, for apps that poll key state.
const MODIFIER_HOLD: Duration = Duration::from_millis(100);
/// The wait for the shortcut's keys to be released: 24 polls 25 ms apart, then 30 ms more.
const RELEASE_POLL: Duration = Duration::from_millis(25);
const RELEASE_POLLS: u32 = 24;
const AFTER_RELEASE: Duration = Duration::from_millis(30);

/// Held for a whole paste, Return or restore, so they never interleave.
static DELIVERY: Mutex<()> = Mutex::new(());
/// The clipboard restore still pending from the last paste.
static PENDING: Mutex<Option<Arc<PendingRestore>>> = Mutex::new(None);
/// When the last paste chord was sent; an app may read the clipboard for a while after it.
static LAST_PASTE: Mutex<Option<Instant>> = Mutex::new(None);

/// Saves every clipboard format, writes `text` marked to stay out of clipboard history, waits
/// until no modifier is held, sends the paste chord, and returns. One second later, on its own
/// thread, it puts the saved clipboard back if the clipboard still holds `text`. Blocking:
/// call off the main thread.
///
/// A restore still pending from an earlier paste runs first, so the snapshot is the user's own
/// clipboard. `text` is pasted as given (adding a trailing space after `.!?` is the caller's job).
pub fn paste(text: &str) -> Result<PasteReport, DeliveryError> {
    let _turn = DELIVERY.lock().unwrap_or_else(PoisonError::into_inner);
    settle_pending();
    os::check_ready()?;
    let (snapshot, written) = os::save_and_write(text)?;
    let saved_formats = snapshot.format_count();
    let chord = os::PasteChord::for_current_layout();
    wait_for_modifiers_up();
    let owned = text.to_owned();
    let restore: Box<dyn FnOnce() + Send> =
        Box::new(move || os::restore_if_ours(&snapshot, &written, &owned));
    // If the keystroke fails, no restore is scheduled: the words stay on the clipboard so they
    // are not lost.
    let sent = Instant::now();
    chord.send(MODIFIER_HOLD)?;
    *LAST_PASTE.lock().unwrap_or_else(PoisonError::into_inner) = Some(sent);
    schedule_restore(restore);
    tracing::debug!(saved_formats, chars = text.chars().count(), "pasted");
    Ok(PasteReport {
        saved_formats,
        sent,
    })
}

/// Puts `text` on the clipboard, marked to stay out of clipboard history, and leaves it there;
/// used when the words are offered instead of pasted. If a paste was sent less than a second
/// ago, waits until that second is up first, as an app may read the clipboard late. Blocking:
/// call off the main thread.
pub fn copy(text: &str) -> Result<(), DeliveryError> {
    loop {
        let turn = DELIVERY.lock().unwrap_or_else(PoisonError::into_inner);
        let wait = LAST_PASTE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .map_or(Duration::ZERO, |sent| {
                RESTORE_DELAY.saturating_sub(sent.elapsed())
            });
        if wait.is_zero() {
            settle_pending();
            let copied = os::save_and_write(text).map(|_| ());
            drop(turn);
            return copied;
        }
        drop(turn);
        thread::sleep(wait);
    }
}

/// Restores the clipboard the last paste replaced now rather than when its timer fires; for
/// quitting, when the timer's thread would not outlive the app. Blocking.
pub fn restore_now() {
    let _turn = DELIVERY.lock().unwrap_or_else(PoisonError::into_inner);
    settle_pending();
}

/// Leaves the last paste's words on the clipboard by dropping its pending restore, for a paste
/// that did not reach the field. `false` when that restore already ran. Blocking.
pub fn keep_pasted() -> bool {
    let _turn = DELIVERY.lock().unwrap_or_else(PoisonError::into_inner);
    let pending = PENDING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    pending.is_some_and(|pending| {
        pending
            .work
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .is_some()
    })
}

/// The text on the clipboard now, if any (Words' "Add the copied word"). Blocking.
pub fn clipboard_text() -> Option<String> {
    os::clipboard_text()
}

/// Sends one Return, marked like the paste chord, once no modifier is held (the spoken
/// "press enter" after a paste). Blocking: call off the main thread.
pub fn press_return() -> Result<(), DeliveryError> {
    let _turn = DELIVERY.lock().unwrap_or_else(PoisonError::into_inner);
    os::check_ready()?;
    wait_for_modifiers_up();
    os::send_return()
}

/// Waits for the user to release every modifier, so the chord is not read as, say,
/// Right Alt + Ctrl+V (os-integration.md, pitfall 7).
fn wait_for_modifiers_up() {
    for _ in 0..RELEASE_POLLS {
        if !os::modifiers_held() {
            break;
        }
        thread::sleep(RELEASE_POLL);
    }
    thread::sleep(AFTER_RELEASE);
}

/// A restore that runs at most once, from its timer or from the next paste.
struct PendingRestore {
    work: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl PendingRestore {
    fn run(&self) {
        let work = self
            .work
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(work) = work {
            work();
        }
    }
}

/// Makes `work` the pending restore and runs it after [`RESTORE_DELAY`] on its own thread.
fn schedule_restore(work: Box<dyn FnOnce() + Send>) {
    let pending = Arc::new(PendingRestore {
        work: Mutex::new(Some(work)),
    });
    *PENDING.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&pending));
    let timer = Arc::clone(&pending);
    let spawned = thread::Builder::new()
        .name("utter-clipboard-restore".into())
        .spawn(move || {
            thread::sleep(RESTORE_DELAY);
            let _turn = DELIVERY.lock().unwrap_or_else(PoisonError::into_inner);
            timer.run();
            let mut slot = PENDING.lock().unwrap_or_else(PoisonError::into_inner);
            if slot
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &timer))
            {
                *slot = None;
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "no restore thread; restoring the clipboard now");
        pending.run();
    }
}

/// Runs the pending restore, if any, now.
fn settle_pending() {
    let previous = PENDING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some(previous) = previous {
        previous.run();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// The pending restore is process-wide, so tests that schedule one take turns.
    static TURN: Mutex<()> = Mutex::new(());

    /// A restore pending at quit runs at once, and only once.
    #[test]
    fn a_restore_owed_at_quit_runs_now() {
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        let restored = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = Arc::clone(&restored);
        schedule_restore(Box::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }));
        restore_now();
        assert_eq!(restored.load(Ordering::SeqCst), 1);
        thread::sleep(RESTORE_DELAY + Duration::from_millis(200));
        assert_eq!(restored.load(Ordering::SeqCst), 1);
    }

    /// A kept paste's pending restore never runs, and only the first keep finds one.
    #[test]
    fn a_kept_paste_is_not_restored() {
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        let restored = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&restored);
        schedule_restore(Box::new(move || flag.store(true, Ordering::SeqCst)));
        assert!(keep_pasted());
        assert!(!keep_pasted());
        thread::sleep(RESTORE_DELAY + Duration::from_millis(200));
        assert!(!restored.load(Ordering::SeqCst));
    }
}
