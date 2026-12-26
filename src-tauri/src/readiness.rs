//! Whether Utter can dictate right now while nothing records: ready, paused, a speech model
//! loading, or a problem that stops a dictation from starting. The menu bar menu's first line
//! shows it, and the window opens at launch when there is a problem.

use crate::commands::Models;
use crate::hotkey::HotkeyService;
use crate::settings::SettingsStore;
use std::sync::Arc;
use tauri::{AppHandle, Manager};
use utter_engines::{asr, models};
use utter_platform::permissions::{self, Permission, PermissionKind};

/// Whether Utter can dictate now, and why not when it cannot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Readiness {
    Ready,
    /// A speech model is loading for a dictation, a Retry or a meeting.
    Loading,
    /// Shortcuts or pasting are held back and resume on their own: secure input is on, or a
    /// shortcut is being captured.
    Paused(String),
    /// A dictation would not start: the keys are not heard, no speech model is chosen or
    /// downloaded, or the microphone is off.
    Problem(String),
}

/// The current readiness, most pressing first: a problem, then a load, then a pause.
pub(crate) fn now(app: &AppHandle) -> Readiness {
    if let Some(problem) = problem(app) {
        return Readiness::Problem(problem);
    }
    if app
        .try_state::<Arc<asr::Shared>>()
        .is_some_and(|speech| speech.loading())
    {
        return Readiness::Loading;
    }
    if utter_platform::context::secure_input() {
        let holder = utter_platform::context::secure_input_holder().and_then(|app| app.name);
        return Readiness::Paused(match holder {
            Some(name) => format!("Paused: {name} holds secure input"),
            None => "Paused: secure input is on".into(),
        });
    }
    if app
        .try_state::<Arc<HotkeyService>>()
        .is_some_and(|hotkeys| hotkeys.capturing_shortcut())
    {
        return Readiness::Paused("Paused: a shortcut is being recorded".into());
    }
    Readiness::Ready
}

/// What would stop a dictation now, in the words its notice uses (`Worker::begin`).
pub(crate) fn problem(app: &AppHandle) -> Option<String> {
    if let Some(hotkeys) = app.try_state::<Arc<HotkeyService>>()
        && let (false, problem) = hotkeys.status()
    {
        return Some(problem.unwrap_or_else(|| "Utter is not listening for keys".into()));
    }
    let settings = app.try_state::<Arc<SettingsStore>>()?.get();
    let Some(chosen) = settings.model.as_deref().and_then(models::spec) else {
        return Some("Choose a speech model".into());
    };
    let dir = &app.try_state::<Arc<Models>>()?.dir;
    let spec = models::for_dictation(dir, chosen, &settings.language);
    if !models::is_installed(dir, spec) {
        return Some("The speech model is not downloaded".into());
    }
    if permissions::status(PermissionKind::Microphone) == Permission::Denied {
        return Some("Microphone access is off".into());
    }
    None
}
