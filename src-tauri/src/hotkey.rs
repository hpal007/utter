//! The app's key listener: listens for the Hold and Toggle shortcuts, Return and Escape and
//! forwards them to dictation. Retries every few seconds until Accessibility is granted (rather
//! than falling back to another backend), rebinds when Settings change, and captures a new
//! shortcut for `utter keys capture`.

use crate::dictation::{Command, Dictation};
use crate::learning::Learning;
use crate::settings::{Settings, SettingsExt};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tauri::AppHandle;
use utter_core::shortcuts::Role;
use utter_core::shortcuts::matcher::ShortcutEvent;
use utter_platform::hotkey::{self, Config, HotkeyError, HotkeyEvent, KeyListener, Recorded};

/// How often a listener that could not start is tried again.
const RETRY: Duration = Duration::from_secs(2);

/// Owns the key listener and its configuration.
#[derive(Debug)]
pub struct HotkeyService {
    app: AppHandle,
    dictation: Dictation,
    learning: Arc<Learning>,
    inner: Mutex<Inner>,
    /// Whether `utter keys capture` is capturing a shortcut; shortcuts do nothing meanwhile.
    capturing: Arc<AtomicBool>,
}

#[derive(Debug)]
struct Inner {
    config: Config,
    listener: Option<KeyListener>,
    /// Why the listener is not running, shown in Settings.
    problem: Option<String>,
    /// A retry thread is already running.
    retrying: bool,
}

/// The listener configuration for the shortcuts in `settings`.
pub fn configuration(settings: &Settings) -> Config {
    Config {
        hold: settings.binding(Role::Hold),
        toggle: settings.binding(Role::Toggle),
        note: settings.binding(Role::Note),
    }
}

impl HotkeyService {
    /// Starts listening for the keys `settings` ask for.
    pub fn start(
        app: AppHandle,
        dictation: Dictation,
        learning: Arc<Learning>,
        settings: &Settings,
    ) -> Arc<Self> {
        let config = configuration(settings);
        let service = Arc::new(Self {
            app,
            dictation,
            learning,
            inner: Mutex::new(Inner {
                config,
                listener: None,
                problem: None,
                retrying: false,
            }),
            capturing: Arc::new(AtomicBool::new(false)),
        });
        service.try_start();
        service
    }

    /// Whether the keys are being listened for, and if not, why.
    pub fn status(&self) -> (bool, Option<String>) {
        let inner = self.lock();
        (inner.listener.is_some(), inner.problem.clone())
    }

    /// Captures a shortcut for `utter keys capture`; shortcuts do nothing meanwhile.
    pub fn capture_shortcut(
        &self,
        on_update: impl Fn(Recorded) + Send + 'static,
    ) -> Result<(), String> {
        // Secure input lets only modifier changes through, so a capture would keep just the
        // modifiers.
        if utter_platform::context::secure_input() {
            let holder = utter_platform::context::secure_input_holder().and_then(|app| app.name);
            return Err(match holder {
                Some(name) => format!(
                    "{name} holds secure input, so the keys cannot be heard. Leave its password field or turn off its Secure Keyboard Entry, then try again."
                ),
                None => "Secure input is on, so the keys cannot be heard. Leave the password field that holds it, then try again.".into(),
            });
        }
        let inner = self.lock();
        let Some(listener) = inner.listener.as_ref() else {
            return Err(inner
                .problem
                .clone()
                .unwrap_or_else(|| "Utter is not listening for keys.".into()));
        };
        self.capturing.store(true, Ordering::SeqCst);
        crate::tray::nudge();
        let capturing = Arc::clone(&self.capturing);
        listener.record(move |recorded| {
            if matches!(recorded, Recorded::Finished(_)) {
                capturing.store(false, Ordering::SeqCst);
                crate::tray::nudge();
            }
            on_update(recorded);
        });
        Ok(())
    }

    /// Whether a shortcut is being captured now.
    pub fn capturing_shortcut(&self) -> bool {
        self.capturing.load(Ordering::SeqCst)
    }

    /// Ends a shortcut capture, keeping what it has when `save`.
    pub fn stop_capture(&self, save: bool) {
        self.capturing.store(false, Ordering::SeqCst);
        crate::tray::nudge();
        if let Some(listener) = self.lock().listener.as_ref() {
            listener.stop_recording(save);
        }
    }

    /// Switches the listener to the shortcuts in `settings`, starting it if it is not running.
    pub fn rebind(self: &Arc<Self>, settings: &Settings) {
        let config = configuration(settings);
        let mut inner = self.lock();
        inner.config = config.clone();
        match inner.listener.as_ref() {
            Some(listener) => listener.set_config(config),
            None => {
                drop(inner);
                self.try_start();
            }
        }
    }

    /// Starts the listener unless it runs; on a missing Accessibility grant, spawns one retry
    /// thread.
    fn try_start(self: &Arc<Self>) {
        let mut inner = self.lock();
        if inner.listener.is_some() {
            return;
        }
        let dictation = self.dictation.clone();
        let learning = Arc::clone(&self.learning);
        let app = self.app.clone();
        let started = KeyListener::start(inner.config.clone(), move |event| match event {
            // The note pop-up's key opens or hides it; it is no dictation key.
            HotkeyEvent::Shortcut {
                event: ShortcutEvent::NoteActivated,
                ..
            } => crate::note_window::toggle_from_key(),
            HotkeyEvent::Shortcut {
                event: ShortcutEvent::NoteDeactivated,
                ..
            } => {}
            HotkeyEvent::Shortcut { event, at } => dictation.send(Command::Key { event, at }),
            HotkeyEvent::Return => learning.note_return(),
            HotkeyEvent::Escape { .. } => dictation.send(Command::Escape),
            HotkeyEvent::Answer { yes } => crate::overlay::answer(&app, yes),
        });
        match started {
            Ok(listener) => {
                tracing::info!(
                    hold = %inner.config.hold.display_name(hotkey::OS),
                    "keys listening"
                );
                inner.listener = Some(listener);
                inner.problem = None;
            }
            Err(error) => {
                if inner.problem.as_deref() != Some(&error.to_string()) {
                    tracing::warn!(%error, "keys not listening");
                }
                inner.problem = Some(error.to_string());
                if matches!(error, HotkeyError::AccessibilityNotGranted) && !inner.retrying {
                    inner.retrying = true;
                    let service = Arc::clone(self);
                    std::thread::spawn(move || service.retry_until_started());
                }
            }
        }
    }

    /// Tries to start the listener every [`RETRY`] until it runs.
    fn retry_until_started(self: Arc<Self>) {
        loop {
            std::thread::sleep(RETRY);
            self.try_start();
            let mut inner = self.lock();
            if inner.listener.is_some() {
                inner.retrying = false;
                return;
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        lock(&self.inner)
    }
}

/// Locks `mutex`, ignoring poisoning: the guarded state stays valid if a holder panicked.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
