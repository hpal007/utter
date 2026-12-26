//! The holds that keep your side out of a meeting's recording (an open dictation microphone, a
//! mute in the call app), shared by the app and the recorder for the app's lifetime so a
//! dictation that began before the meeting is still held.

use std::sync::{Mutex, MutexGuard, PoisonError};

use utter_core::meetings::call_mute::MuteChange;
use utter_core::meetings::held::{DICTATION_AFTER, DICTATION_BEFORE, HoldReason, Holds};

use super::host_now;

/// The holds, on the host clock.
#[derive(Debug, Default)]
pub struct MicHolds {
    holds: Mutex<Holds>,
}

impl MicHolds {
    /// Records that a dictation's microphone opened (`true`) or closed.
    pub fn dictation(&self, open: bool) {
        let now = host_now();
        let mut holds = self.lock();
        if open {
            holds.begin(HoldReason::Dictating, now - DICTATION_BEFORE);
        } else {
            holds.end(HoldReason::Dictating, now + DICTATION_AFTER);
        }
    }

    /// Records a mute or unmute in the call app.
    pub fn call_mic(&self, change: MuteChange) {
        let mut holds = self.lock();
        match change {
            MuteChange::Muted { from } => holds.begin(HoldReason::CallMuted, from),
            MuteChange::Unmuted { at } => holds.end(HoldReason::CallMuted, at),
        }
    }

    /// The call is no longer tracked, so any mute in it ends now.
    pub fn call_gone(&self) {
        self.lock().end(HoldReason::CallMuted, host_now());
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, Holds> {
        self.holds.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
