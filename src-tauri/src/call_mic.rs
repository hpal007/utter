//! Tracks whether you are muted in the call app while a meeting records. The app's mute control
//! is read every 250 ms and your side is held out of the recording while muted; when the control
//! cannot be read, the meeting shows a warning and your side is recorded throughout.

use std::sync::Arc;
use std::time::Duration;

use tauri::{AppHandle, Manager};
use utter_core::meetings::call_mute::{CallMic, MuteChange, MuteFollow};
use utter_platform::context::CallMicReader;
use utter_platform::meeting::host_now;

use crate::calls::{Call, Calls};
use crate::meeting::Meetings;

/// How often the call's mute control is read while a meeting records.
const READ_EVERY: Duration = Duration::from_millis(250);
/// How often to check for a recording meeting with a call while none is tracked.
const IDLE_EVERY: Duration = Duration::from_millis(500);

/// The call whose mute control is being tracked.
struct TrackedCall {
    call: Call,
    /// When the meeting it is tracked for started recording, on the host clock.
    since: f64,
    reader: CallMicReader,
    follow: MuteFollow,
    /// Whether the controls seen when no mute control was found have been logged.
    logged_unread: bool,
    /// The mute controls last logged as disagreeing, so a disagreement is logged once.
    logged_disagreeing: Vec<String>,
}

/// Starts tracking on its own thread for the app's lifetime.
pub fn start(app: AppHandle) {
    let spawned = std::thread::Builder::new()
        .name("utter-call-mic".into())
        .spawn(move || {
            let mut followed: Option<TrackedCall> = None;
            loop {
                let meetings = app.state::<Arc<Meetings>>();
                let since = meetings.recording_since();
                let call = since.and_then(|_| app.state::<Arc<Calls>>().current());
                let (Some(call), Some(since)) = (call, since) else {
                    if let Some(last) = followed.take() {
                        stop(&meetings, &last);
                    }
                    std::thread::sleep(IDLE_EVERY);
                    continue;
                };
                if followed
                    .as_ref()
                    .is_none_or(|f| f.call.id != call.id || f.since != since)
                {
                    if let Some(last) = followed.take() {
                        stop(&meetings, &last);
                    }
                    tracing::info!(app = %call.id, "following the call's microphone");
                    // Starts at Record, so a first reading of muted holds from Record.
                    followed = Some(TrackedCall {
                        reader: CallMicReader::new(&call.id),
                        follow: MuteFollow::new(since),
                        since,
                        call,
                        logged_unread: false,
                        logged_disagreeing: Vec::new(),
                    });
                }
                if let Some(followed) = followed.as_mut() {
                    read(&meetings, followed);
                }
                std::thread::sleep(READ_EVERY);
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "no thread to follow the call's microphone");
    }
}

/// Reads the call's mute control once and updates the hold and the warning.
fn read(meetings: &Meetings, followed: &mut TrackedCall) {
    let asked = host_now();
    let read = followed.reader.read();
    let answered = host_now();
    if let Some((elements, took)) = read.searched {
        if read.mic.is_some() {
            tracing::info!(
                app = %followed.call.id,
                elements,
                ms = took.as_millis() as u64,
                controls = ?read.matched,
                "the call's mute control found"
            );
        } else if !read.matched.is_empty() {
            if followed.logged_disagreeing != read.matched {
                tracing::info!(
                    app = %followed.call.id,
                    controls = ?read.matched,
                    "the call's mute controls disagree"
                );
                followed.logged_disagreeing = read.matched.clone();
            }
        } else if !followed.logged_unread {
            followed.logged_unread = true;
            tracing::info!(
                app = %followed.call.id,
                elements,
                ms = took.as_millis() as u64,
                seen = ?read.seen,
                "no mute control found in the call's app"
            );
        }
    }
    if let Some(change) = followed.follow.observe(read.mic, asked, answered) {
        match change {
            MuteChange::Muted { from } => tracing::info!(
                app = %followed.call.id,
                before_s = answered - from,
                "muted in the call; your side is held"
            ),
            MuteChange::Unmuted { .. } if read.mic == Some(CallMic::Open) => {
                tracing::info!(app = %followed.call.id, "unmuted in the call");
            }
            MuteChange::Unmuted { .. } => tracing::info!(
                app = %followed.call.id,
                "the call's mute control went unread; your side is recorded"
            ),
        }
        meetings.mic_holds().call_mic(change);
    }
    let warning = followed.follow.unreadable(answered).then(|| {
        format!(
            "Utter can't see whether you are muted in {}, so your side is recorded even while \
             you are.",
            followed.call.name
        )
    });
    meetings.set_call_mic_warning(warning);
}

/// Stops tracking the call: ends any mute hold and clears the warning.
fn stop(meetings: &Meetings, followed: &TrackedCall) {
    tracing::info!(app = %followed.call.id, "no longer following the call's microphone");
    meetings.mic_holds().call_gone();
    meetings.set_call_mic_warning(None);
}
