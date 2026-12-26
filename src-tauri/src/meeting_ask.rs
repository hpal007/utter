//! `meeting.ask`: a question asked while a meeting records, answered from its live lines so far
//! by the model chosen to write summaries. One question at a time; nothing is saved.

use std::sync::Arc;

use tauri::{AppHandle, Manager};
use utter_core::meetings::live_ask;

use crate::meeting::Meetings;
use crate::meeting_transcript::Writer;
use crate::settings::{MeetingSummarySource, SettingsStore};

/// The answer to `question` about the meeting recording now, or why there is none.
pub fn ask(app: &AppHandle, question: &str) -> Result<String, String> {
    let meetings = app.state::<Arc<Meetings>>();
    let id = meetings
        .recording_id()
        .ok_or("No meeting is recording. Ask works while one records.")?;
    let turns = meetings
        .live_hub()
        .kept(&id)
        .map(|kept| kept.turns)
        .unwrap_or_default();
    let settings = app.state::<Arc<SettingsStore>>().get();
    if settings.meeting_summary == MeetingSummarySource::Off {
        return Err("No summary model is chosen, and Ask uses it: \
                    `utter config set meeting_summary cloud` or `gemma-4-e4b`."
            .into());
    }
    let writer = Writer::new(app, &settings)?;
    // The call's time now, or the last line's when the live reader has stopped following it.
    let now = meetings
        .live_hub()
        .during_call(&id)
        .or_else(|| turns.last().map(|turn| turn.at))
        .unwrap_or_default();
    let asked = live_ask::question(question, &turns, now, &|prompt| writer.fits(prompt))?;
    let started = std::time::Instant::now();
    let reply = writer.ask(&asked.prompt).map_err(|error| error.to_string());
    tracing::info!(
        meeting = %id,
        lines = turns.len(),
        cut = asked.read_from.is_some(),
        ok = reply.is_ok(),
        ms = started.elapsed().as_millis() as u64,
        "a live question was answered"
    );
    live_ask::answer(&reply?, &asked)
}
