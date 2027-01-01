//! Call detection. Every 2 s the apps holding the microphone are read; a call app, a phone call,
//! or a browser showing a meeting room is offered for recording in the banner, and a recording
//! started during a call, from the offer or by hand, stops when the call's app lets go. Runs only
//! while `ask_to_record_calls` is on. On Windows a browser's meeting is found by its window's
//! title only, so only Google Meet, in the tab in front.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};
use utter_core::meetings::call_apps::{self, CallEndDebounce};
use utter_core::meetings::urls::meeting_in_window;
use utter_platform::permissions::{self, Permission, PermissionKind};

use crate::banner;
use crate::meeting::{Meetings, Refused};
use crate::overlay;
use crate::settings::SettingsStore;

/// How often the apps holding the microphone are read.
const SCAN_EVERY: Duration = Duration::from_secs(2);

/// A call app holding the microphone: its canonical id and display name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub id: String,
    pub name: String,
}

/// What the scanner remembers between scans.
#[derive(Debug, Default)]
struct ScanState {
    current: Option<Call>,
    /// Apps declined for the call in progress, until they let go of the microphone.
    declined: BTreeSet<String>,
    end: CallEndDebounce,
    /// Whether the current call was offered (shown, declined, or left to time out).
    offered: bool,
    /// Whether Allow was pressed for this call's refused recording: it is offered again once the
    /// microphone is on.
    waits_for_microphone: bool,
    /// Whether the current recording stops with the call: started while the call was in
    /// progress ([`Calls::recording_started`]), or by joining a calendar event's call link
    /// ([`Calls::stops_with_the_call`]).
    recording: bool,
    /// Whether the computer's sleep stopped the call's recording: the call, if it is still on, is
    /// offered again at the wake.
    slept: bool,
}

/// A call whose app has let go of the microphone.
#[derive(Debug, PartialEq, Eq)]
struct Ended {
    call: Call,
    /// Whether the call was offered, so its offer may still be up.
    offered: bool,
    /// Whether the current recording stops with it.
    stop: bool,
}

impl ScanState {
    /// Whether to offer the current call now, not yet offered; `microphone_off` is asked only when
    /// it matters.
    fn offers_now(&self, free: bool, microphone_off: impl FnOnce() -> bool) -> bool {
        !self.offered && free && !(self.waits_for_microphone && microphone_off())
    }

    /// Takes in who holds the microphone and whether a meeting records; returns the current call
    /// once it has ended, forgetting it.
    fn observe(&mut self, holders: &BTreeSet<String>, recording: bool, now: f64) -> Option<Ended> {
        self.declined.retain(|id| holders.contains(id));
        if !recording {
            self.recording = false;
        }
        let holding = holders.contains(&self.current.as_ref()?.id);
        if !self.end.observe(holding, now) {
            return None;
        }
        let ended = std::mem::take(self);
        self.declined = ended.declined;
        Some(Ended {
            call: ended.current?,
            offered: ended.offered,
            stop: ended.recording,
        })
    }
}

/// The call detector the app keeps.
#[derive(Debug, Default)]
pub struct Calls {
    state: Mutex<ScanState>,
}

impl Calls {
    /// Starts scanning on its own thread for the app's lifetime.
    pub fn start(app: AppHandle) -> Arc<Self> {
        let calls = Arc::new(Self::default());
        let scanner = Arc::clone(&calls);
        let spawned = std::thread::Builder::new()
            .name("utter-calls".into())
            .spawn(move || {
                let began = Instant::now();
                loop {
                    std::thread::sleep(SCAN_EVERY);
                    scanner.scan(&app, began.elapsed().as_secs_f64());
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "no thread for call detection");
        }
        calls
    }

    /// The call in progress, for naming a meeting and for stopping its recording with the call.
    pub fn current(&self) -> Option<Call> {
        self.lock().current.clone()
    }

    /// Record pressed on the offer: records the call, stopping when its app lets go.
    pub fn record(&self, app: &AppHandle) -> Result<(), Refused> {
        crate::meeting::start(app, None)?;
        overlay::withdraw_call_offer(app);
        Ok(())
    }

    /// A recording just started, with `call` in progress when it was asked for: it stops when that
    /// call ends. With no call (a meeting in the room), no later call's end stops it. True when the
    /// call ended meanwhile, so the recording is to stop now.
    #[must_use]
    pub fn recording_started(&self, call: Option<&Call>) -> bool {
        let mut state = self.lock();
        state.recording = call.is_some() && state.current.as_ref() == call;
        call.is_some() && !state.recording
    }

    /// The recording just started by joining a calendar event's call link stops when that call
    /// ends, as one started during a call does: the call it joins may be detected only after.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn stops_with_the_call(&self) {
        self.lock().recording = true;
    }

    /// Allow pressed on a refused recording: the call, if it is still on by then, is offered again
    /// once the microphone is.
    pub fn offer_once_allowed(&self) {
        let mut state = self.lock();
        if state.current.is_some() {
            state.offered = false;
            state.waits_for_microphone = true;
        }
    }

    /// The computer is going to sleep, which stops the recording.
    pub fn sleeping(&self) {
        let mut state = self.lock();
        state.slept = state.current.is_some() && state.recording;
    }

    /// The computer woke: the call whose recording its sleep stopped is offered again, once.
    pub fn woke(&self) {
        let mut state = self.lock();
        if std::mem::take(&mut state.slept) {
            state.offered = false;
        }
    }

    /// The cross on the offer: the app is not offered again until it lets go of the microphone.
    pub fn decline(&self, app: &AppHandle) {
        self.decline_current();
        overlay::withdraw_call_offer(app);
    }

    /// Marks the current call's app declined, taking the lock once.
    fn decline_current(&self) {
        let mut state = self.lock();
        if let Some(call) = state.current.clone() {
            tracing::info!(app = %call.id, "call declined");
            state.declined.insert(call.id);
        }
    }

    fn lock(&self) -> MutexGuard<'_, ScanState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn scan(&self, app: &AppHandle, now: f64) {
        let asking = app.state::<Arc<SettingsStore>>().get().ask_to_record_calls;
        if !asking {
            // Turning the offer off never ends a recording.
            let had = std::mem::take(&mut *self.lock());
            if had.offered {
                overlay::withdraw_call_offer(app);
            }
            if had.current.is_some() {
                overlay::withdraw_refusal(app);
            }
            return;
        }
        let holders: BTreeSet<String> = utter_platform::meeting::microphone_holders()
            .iter()
            .map(|id| call_apps::canonical_id(id))
            .collect();
        let mut state = self.lock();
        // Read under the lock, so a start that marks its recording to stop with the call
        // (`recording_started`, `stops_with_the_call`) is seen together with that mark.
        let recording = app.state::<Arc<Meetings>>().is_recording();
        if let Some(ended) = state.observe(&holders, recording, now) {
            drop(state);
            tracing::info!(app = %ended.call.id, "call ended");
            if ended.offered {
                overlay::withdraw_call_offer(app);
            }
            overlay::withdraw_refusal(app);
            if ended.stop {
                call_ended(app, &ended.call);
            }
            return;
        }
        if let Some(call) = state.current.clone() {
            let microphone_off =
                || permissions::status(PermissionKind::Microphone) == Permission::Denied;
            if state.offers_now(!recording && overlay::idle(), microphone_off) {
                state.offered = true;
                state.waits_for_microphone = false;
                drop(state);
                overlay::offer_call(app, &call.name);
            }
            return;
        }
        let declined = state.declined.clone();
        // A browser's windows can take a while to read.
        drop(state);
        let Some(call) = find_call(&holders, &declined) else {
            return;
        };
        tracing::info!(app = %call.id, name = %call.name, "call detected");
        let mut state = self.lock();
        state.current = Some(call.clone());
        state.end.reset();
        state.offered = !recording && overlay::idle();
        let offer = state.offered;
        drop(state);
        if offer {
            overlay::offer_call(app, &call.name);
        }
    }
}

/// The first holder that is a call: an app that is always a call, or a browser with a window
/// showing a meeting room (named for the meeting service).
fn find_call(holders: &BTreeSet<String>, declined: &BTreeSet<String>) -> Option<Call> {
    for id in holders.iter().filter(|id| !declined.contains(*id)) {
        if call_apps::always_a_call(id) {
            let name = call_apps::display_name(id)
                .map_or_else(|| call_apps::fallback_name(id), str::to_owned);
            return Some(Call {
                id: id.clone(),
                name,
            });
        }
        if call_apps::is_browser(id) {
            let found = utter_platform::context::browser_windows(id)
                .iter()
                .find_map(|w| meeting_in_window(w.address.as_deref(), w.title.as_deref()));
            if let Some(found) = found {
                return Some(Call {
                    id: id.clone(),
                    name: found.service.to_owned(),
                });
            }
        }
    }
    None
}

/// The call app let go while its recording ran: stops the recording and shows a notice.
fn call_ended(app: &AppHandle, call: &Call) {
    let meetings = app.state::<Arc<Meetings>>();
    if let Err(error) = meetings.stop() {
        tracing::warn!(%error, "the call's recording did not stop cleanly");
    }
    banner::show(
        app,
        banner::Words {
            headline: "Meeting stopped".into(),
            detail: format!("The {} call ended.", call.name),
            opens: None,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn teams() -> Call {
        Call {
            id: "com.microsoft.teams2".into(),
            name: "Microsoft Teams".into(),
        }
    }

    /// Lets the current call's app go of the microphone while a meeting records, and says
    /// whether the recording stops.
    fn stops_at_the_end(calls: &Calls) -> bool {
        let mut state = calls.lock();
        assert_eq!(state.observe(&BTreeSet::new(), true, 10.0), None);
        let ended = state.observe(&BTreeSet::new(), true, 12.0);
        ended.expect("the call ended").stop
    }

    #[test]
    fn a_call_refused_for_the_microphone_is_offered_again_once_it_is_on() {
        let calls = Calls::default();
        // With no call on there is nothing to offer.
        calls.offer_once_allowed();
        assert!(!calls.lock().waits_for_microphone);
        *calls.lock() = ScanState {
            current: Some(teams()),
            offered: true,
            ..ScanState::default()
        };
        assert!(!calls.lock().offers_now(true, || false), "offered once");
        calls.offer_once_allowed();
        assert!(!calls.lock().offers_now(true, || true), "still off");
        assert!(!calls.lock().offers_now(false, || false), "not free");
        assert!(calls.lock().offers_now(true, || false));
    }

    #[test]
    fn a_call_whose_recording_sleep_stopped_is_offered_once_more() {
        let calls = Calls::default();
        *calls.lock() = ScanState {
            current: Some(teams()),
            offered: true,
            ..ScanState::default()
        };
        let offers = || calls.lock().offers_now(true, || false);
        // A call that was not being recorded stays as it was answered.
        calls.sleeping();
        calls.woke();
        assert!(!offers());
        calls.lock().recording = true;
        calls.sleeping();
        assert!(!offers(), "not before the wake");
        calls.woke();
        assert!(offers());
        calls.lock().offered = true;
        calls.woke();
        assert!(!offers(), "once");
    }

    #[test]
    fn a_recording_started_during_a_call_stops_with_it() {
        let calls = Calls::default();
        calls.lock().current = Some(teams());
        assert!(!calls.recording_started(calls.current().as_ref()));
        assert!(stops_at_the_end(&calls));
    }

    #[test]
    fn a_recording_started_with_no_call_outlasts_a_later_one() {
        let calls = Calls::default();
        // Left by a recording that stopped since the last scan.
        calls.lock().recording = true;
        assert!(!calls.recording_started(None));
        calls.lock().current = Some(teams());
        assert!(!stops_at_the_end(&calls));
    }

    #[test]
    fn a_call_that_ends_as_its_recording_starts_stops_it() {
        assert!(Calls::default().recording_started(Some(&teams())));
    }

    /// Declining reads and updates the state under one lock; taking it twice deadlocked, as an
    /// `if let` scrutinee's guard lives through the block.
    #[test]
    fn declining_marks_the_call_without_deadlocking() {
        let calls = Calls::default();
        calls.lock().current = Some(Call {
            id: "us.zoom.xos".into(),
            name: "Zoom".into(),
        });
        let (done, finished) = std::sync::mpsc::channel();
        let calls = Arc::new(calls);
        let decliner = Arc::clone(&calls);
        std::thread::spawn(move || {
            decliner.decline_current();
            let _ = done.send(());
        });
        assert!(
            finished.recv_timeout(Duration::from_secs(5)).is_ok(),
            "decline deadlocked"
        );
        assert!(calls.lock().declined.contains("us.zoom.xos"));
    }
}
