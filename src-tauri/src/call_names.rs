//! Follows who the call app shows talking while a meeting records, so the far side's voices
//! can be named after the call. Only Microsoft Teams is read for now. The call's window is
//! copied out of Accessibility every 500 ms; each reading gives the one far-side person talking,
//! or nobody when it can't be told. Names stay on this computer: the log has counts only.

use std::sync::Arc;
use std::time::Duration;

use tauri::{AppHandle, Manager};
use utter_core::meetings::call_window::teams;
use utter_platform::context::CallWindowReader;
use utter_platform::meeting::host_now;

use crate::calls::Calls;
use crate::meeting::Meetings;

/// How often the call's window is read while a meeting records.
const READ_EVERY: Duration = Duration::from_millis(500);
/// How often to check for a recording meeting in a Teams call while none is followed.
const IDLE_EVERY: Duration = Duration::from_secs(1);

/// The call followed: its app, the recording it is for, and how its readings went.
struct Followed {
    app: String,
    since: f64,
    reader: CallWindowReader,
    readings: u32,
    named: u32,
    /// Whether a call window was ever found, and whether that was logged.
    window_seen: bool,
}

/// Starts following on its own thread for the app's lifetime.
pub fn start(app: AppHandle) {
    let spawned = std::thread::Builder::new()
        .name("utter-call-names".into())
        .spawn(move || {
            let mut followed: Option<Followed> = None;
            loop {
                let meetings = app.state::<Arc<Meetings>>();
                let since = meetings.recording_since();
                let call = since
                    .and_then(|_| app.state::<Arc<Calls>>().current())
                    .filter(|call| teams::APP_IDS.contains(&call.id.as_str()));
                let (Some(call), Some(since)) = (call, since) else {
                    if let Some(last) = followed.take() {
                        stopped(&last);
                    }
                    std::thread::sleep(IDLE_EVERY);
                    continue;
                };
                if followed
                    .as_ref()
                    .is_none_or(|f| f.app != call.id || f.since != since)
                {
                    if let Some(last) = followed.take() {
                        stopped(&last);
                    }
                    tracing::info!(app = %call.id, "following who the call shows talking");
                    followed = Some(Followed {
                        reader: CallWindowReader::new(&call.id),
                        app: call.id,
                        since,
                        readings: 0,
                        named: 0,
                        window_seen: false,
                    });
                }
                if let Some(followed) = followed.as_mut() {
                    read(&meetings, followed);
                }
                std::thread::sleep(READ_EVERY);
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "no thread to follow who the call shows talking");
    }
}

/// Reads the call's window once and passes who talks on to the meeting.
fn read(meetings: &Meetings, followed: &mut Followed) {
    let windows = followed.reader.read();
    // Taken once the window is read: the reading says what was on screen by then.
    let at = host_now() - followed.since;
    let reading = windows.as_deref().and_then(teams::read);
    if reading.is_some() && !followed.window_seen {
        followed.window_seen = true;
        tracing::info!(app = %followed.app, "the call's window found");
    }
    followed.readings += 1;
    if reading.as_ref().and_then(|r| r.far_speaker()).is_some() {
        followed.named += 1;
    }
    meetings.screen_reading(followed.since, at, reading);
}

fn stopped(followed: &Followed) {
    tracing::info!(
        app = %followed.app,
        readings = followed.readings,
        named = followed.named,
        window_seen = followed.window_seen,
        "stopped following who the call shows talking"
    );
}
