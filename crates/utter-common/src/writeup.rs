//! A meeting's write-up as the window's Meeting page and `utter mcp` show it: who spoke
//! and for how long, the summary and action items, the transcript by speaker, and the notes as
//! written and filled in. Built from the meeting record with `utter-core`'s own readers, so it
//! matches the Markdown file.

use serde::{Deserialize, Serialize};
use utter_core::meetings::capture_rules::CallSide;
use utter_core::meetings::record::{InProgress, MeetingRecord, Status};
use utter_core::meetings::stage::MeetingStage;
use utter_core::meetings::transcript::{YOU_LABEL, speaker_name};

/// One action item as the write-up shows it: its task, who does it (`None` when no one in the
/// call was named, and in an item saved before items said who), the day it is due as
/// `YYYY-MM-DD` when someone said one, and whether it is ticked.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub text: String,
    pub owner: Option<String>,
    pub due: Option<String>,
    pub done: bool,
}

/// One subject of the summary: its title and its points.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Topic {
    pub title: String,
    pub points: Vec<String>,
}

/// Why Gemma wrote a meeting's summary in Claude's place.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoodIn {
    /// What Claude Code said, in its words.
    pub why: String,
    /// Whether Claude Code is signed out or its sign-in expired, which signing in mends.
    pub signed_out: bool,
}

/// A meeting's write-up: what `meeting.writeup` answers.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WriteUp {
    pub id: String,
    pub title: String,
    /// The call's app, or the meeting's name when the call was in a browser.
    pub app_name: Option<String>,
    /// When it started, in Unix milliseconds.
    #[cfg_attr(feature = "specta", specta(type = specta_typescript::Number))]
    pub started_ms: f64,
    pub duration_seconds: Option<f64>,
    /// `recording`, `transcribing`, `done` or `failed`.
    pub status: String,
    /// Why it was not transcribed, when it failed.
    pub failure: Option<String>,
    /// What is in progress, while it is transcribed or its summary written; the other fields
    /// hold what is done so far.
    pub writing: Option<String>,
    /// The summary's outcome in a sentence or two; `None` in a summary written before
    /// summaries had one.
    pub headline: Option<String>,
    /// The subjects talked about, each with its points, in the order they came up.
    pub topics: Vec<Topic>,
    /// Points under no topic: those of a summary written before summaries had topics.
    pub points: Vec<String>,
    /// What the meeting decided.
    pub decisions: Vec<String>,
    /// The summary's action items in its order; `meeting.tick` names one by its place here.
    pub tasks: Vec<Task>,
    /// Why there is no summary, when there is none.
    pub no_summary: Option<String>,
    /// Why its summary was not written after the transcript was made: the model failed, or Utter
    /// quit while writing it. An earlier summary may still show.
    pub summary_failure: Option<String>,
    /// You first, then everyone in the order they first spoke.
    pub speakers: Vec<Speaker>,
    /// The other invitees of the calendar event it was recorded in, by name.
    pub invited: Vec<String>,
    /// The id of the folder it is filed in, as its record says; the window shows no folder for
    /// an id no folder has.
    #[serde(default)]
    pub folder: Option<String>,
    /// The calendar series it was recorded in, which a folder can take in.
    #[serde(default)]
    pub calendar_series: Option<String>,
    /// Why its audio cannot be played or transcribed again, when it was deleted.
    #[serde(default)]
    pub no_audio: Option<String>,
    /// On the Claude plan, why Gemma wrote its summary in Claude's place, when it did.
    #[serde(default)]
    pub stood_in: Option<StoodIn>,
    /// The final transcript.
    pub said: Vec<TranscriptLine>,
    /// The lines transcribed live, in order, while it is being transcribed and has no final
    /// transcript yet.
    pub live: Vec<LiveTranscriptLine>,
    pub notes: Vec<Note>,
    /// The write-up as Markdown, as `meeting.show` returns and the file beside the record holds.
    pub markdown: String,
}

/// One speaker: who, and how long they spoke.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Speaker {
    pub label: u32,
    pub name: String,
    #[cfg_attr(feature = "specta", specta(type = specta_typescript::Number))]
    pub seconds: f64,
}

/// A line of the final transcript: `at` seconds into the meeting.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptLine {
    #[cfg_attr(feature = "specta", specta(type = specta_typescript::Number))]
    pub at: f64,
    pub label: u32,
    pub text: String,
}

/// A line transcribed live: `at` seconds into the meeting, on your side or the far side.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveTranscriptLine {
    #[cfg_attr(feature = "specta", specta(type = specta_typescript::Number))]
    pub at: f64,
    pub you: bool,
    pub text: String,
}

/// A note: when it was written (`None` before the call), its text, and the text as filled in
/// from the call.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub at: Option<f64>,
    pub text: String,
    pub filled: Option<String>,
}

impl WriteUp {
    /// Builds the write-up of `record`, with its Markdown.
    pub fn of(record: &MeetingRecord, markdown: String) -> Self {
        let writing = record.in_progress();
        let summary = record.summary.clone().unwrap_or_default();
        let (points, tasks, no_summary) = match (&record.summary, &record.summary_failure) {
            (Some(summary), _) => (
                summary.points.clone(),
                summary
                    .action_items
                    .iter()
                    .map(|item| Task {
                        text: item.text.clone(),
                        owner: item.owner.clone(),
                        due: item.due.clone(),
                        done: item.done,
                    })
                    .collect(),
                None,
            ),
            // An earlier failure belongs to the summary this transcript replaces.
            (None, _) if writing == Some(InProgress::Transcript) => (
                Vec::new(),
                Vec::new(),
                Some("Written once the transcript is made.".to_owned()),
            ),
            (None, _) if writing == Some(InProgress::Summary) => (
                Vec::new(),
                Vec::new(),
                Some("Being written now.".to_owned()),
            ),
            (None, Some(why)) => (Vec::new(), Vec::new(), Some(format!("Not written: {why}"))),
            // Off, or the call too short to summarise: the record does not say which.
            (None, None) => (
                Vec::new(),
                Vec::new(),
                Some("No summary was written for this meeting.".to_owned()),
            ),
        };
        let turns = record.speaker_turns.as_deref().unwrap_or_default();
        Self {
            id: record.id.clone(),
            title: record.title.clone(),
            app_name: record.app_name.clone(),
            started_ms: record.started_at as f64 * 1000.0,
            duration_seconds: record.duration_seconds,
            status: match record.status {
                Status::Recording => "recording",
                Status::Transcribing => "transcribing",
                Status::Done => "done",
                Status::Failed => "failed",
            }
            .to_owned(),
            failure: (record.status == Status::Failed).then(|| {
                record
                    .failure
                    .clone()
                    .unwrap_or_else(|| "it did not finish".to_owned())
            }),
            writing: writing.map(|w| w.text().to_owned()),
            headline: summary.headline,
            topics: summary
                .topics
                .into_iter()
                .map(|topic| Topic {
                    title: topic.title,
                    points: topic.points,
                })
                .collect(),
            points,
            decisions: summary.decisions,
            tasks,
            no_summary,
            summary_failure: (record.status == Status::Done && writing.is_none())
                .then(|| record.summary_failure.clone())
                .flatten(),
            speakers: speakers(record),
            invited: record.invited.iter().map(|i| i.name.clone()).collect(),
            folder: record.folder.clone(),
            calendar_series: record.calendar_series.clone(),
            stood_in: (record.status == Status::Done && writing.is_none())
                .then(|| {
                    record
                        .stages
                        .iter()
                        .find(|run| run.stage == MeetingStage::Summary)
                })
                .flatten()
                .and_then(|run| run.stood_in.as_ref())
                .map(|stood_in| StoodIn {
                    why: stood_in.why.clone(),
                    signed_out: stood_in.signed_out,
                }),
            no_audio: record
                .audio_deleted_at
                .map(|_| utter_core::audio_retention::AUDIO_DELETED.to_owned()),
            said: turns
                .iter()
                .map(|turn| TranscriptLine {
                    at: turn.start,
                    label: turn.label,
                    text: turn.text.trim().to_owned(),
                })
                .collect(),
            live: if writing == Some(InProgress::Transcript) && turns.is_empty() {
                live(record)
            } else {
                Vec::new()
            },
            notes: record
                .note_lines
                .iter()
                .flatten()
                .map(|line| Note {
                    at: line.at,
                    text: line.text.clone(),
                    filled: line.filled.clone(),
                })
                .collect(),
            markdown,
        }
    }
}

/// The lines transcribed live, in time order.
fn live(record: &MeetingRecord) -> Vec<LiveTranscriptLine> {
    let mut lines: Vec<LiveTranscriptLine> = record
        .live_turns
        .iter()
        .map(|turn| LiveTranscriptLine {
            at: turn.at,
            you: turn.side == CallSide::You,
            text: turn.text.trim().to_owned(),
        })
        .collect();
    lines.sort_by(|a, b| a.at.total_cmp(&b.at));
    lines
}

/// Who spoke: you first, then everyone in order of first speaking, with how long each spoke.
fn speakers(record: &MeetingRecord) -> Vec<Speaker> {
    let names = record.names();
    let turns = record.speaker_turns.as_deref().unwrap_or_default();
    let mut order: Vec<u32> = Vec::new();
    for turn in turns {
        if !order.contains(&turn.label) {
            order.push(turn.label);
        }
    }
    order.sort_by_key(|label| *label != YOU_LABEL);
    order
        .into_iter()
        .map(|label| Speaker {
            label,
            name: speaker_name(label, &names),
            seconds: turns
                .iter()
                .filter(|turn| turn.label == label)
                .map(|turn| (turn.end - turn.start).max(0.0))
                .sum(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use utter_core::meetings::record::SUMMARY_UNDER_WAY;
    use utter_core::meetings::summary::MeetingSummary;

    fn record(json: &str) -> MeetingRecord {
        MeetingRecord::from_json(json).expect("a record")
    }

    #[test]
    fn you_come_first_then_each_speaker_as_they_first_spoke() {
        let record = record(
            r#"{"id":"m","title":"Pricing call","titleIsPlaceholder":false,"source":"call",
                "startedAt":"2026-10-16T13:07:03Z","status":"done","durationSeconds":95,
                "speakerTurns":[
                  {"label":2,"speakerID":"S2","start":0,"end":4,"text":" theek hai "},
                  {"label":0,"speakerID":"you","start":4,"end":10,"text":"so the lifetime one"},
                  {"label":1,"speakerID":"S1","start":10,"end":12,"text":"yes"},
                  {"label":2,"speakerID":"S2","start":12,"end":13,"text":"Friday"}]}"#,
        );
        let written = WriteUp::of(&record, "# Pricing call".into());
        let order: Vec<u32> = written.speakers.iter().map(|s| s.label).collect();
        assert_eq!(order, [YOU_LABEL, 2, 1]);
        assert_eq!(written.speakers[1].seconds, 5.0);
        assert_eq!(written.said[0].text, "theek hai");
        assert_eq!(written.status, "done");
        assert_eq!(written.failure, None);
        assert_eq!(
            written.no_summary.as_deref(),
            Some("No summary was written for this meeting.")
        );
    }

    #[test]
    fn the_speakers_are_named_and_those_invited_listed() {
        let record = record(
            r#"{"id":"m","title":"Call","titleIsPlaceholder":false,"source":"call",
                "startedAt":"2026-10-16T13:07:03Z","status":"done",
                "speakerTurns":[
                  {"label":1,"speakerID":"S1","start":0,"end":4,"text":"hi","track":"them"},
                  {"label":2,"speakerID":"S2","start":4,"end":14,"text":"hello","track":"them"}],
                "speakerNames":{"1":"Asha"},
                "invited":[{"name":"Rahul Mehta","address":"rahul@example.com"}]}"#,
        );
        let written = WriteUp::of(&record, String::new());
        let names: Vec<&str> = written.speakers.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Asha", "Speaker 2"]);
        assert_eq!(written.invited, ["Rahul Mehta"]);
    }

    /// While being transcribed, it says so in place of a summary and shows the live lines;
    /// once the transcript is made, it says the summary is being written until it arrives.
    #[test]
    fn a_meeting_being_written_up_says_so_and_shows_what_is_done_so_far() {
        let transcribing = record(
            r#"{"id":"m","title":"Teams call","titleIsPlaceholder":true,"source":"call",
                "startedAt":"2026-10-19T05:55:41Z","status":"transcribing",
                "summaryFailure":"the provider was down",
                "liveTurns":[
                  {"id":1,"side":"them","text":"Can you hear me?","at":4.5},
                  {"id":0,"side":"you","text":" Morning. ","at":1.0}]}"#,
        );
        let written = WriteUp::of(&transcribing, String::new());
        assert_eq!(written.status, "transcribing");
        assert_eq!(
            written.writing.as_deref(),
            Some("Being transcribed and written up.")
        );
        assert_eq!(
            written.no_summary.as_deref(),
            Some("Written once the transcript is made."),
            "not the failure from before"
        );
        assert_eq!(written.failure, None);
        assert!(written.said.is_empty());
        let live: Vec<(f64, bool, &str)> = written
            .live
            .iter()
            .map(|line| (line.at, line.you, line.text.as_str()))
            .collect();
        assert_eq!(
            live,
            [(1.0, true, "Morning."), (4.5, false, "Can you hear me?")]
        );

        // Transcribed again: the transcript from before shows, not the live lines.
        let mut again = transcribing.clone();
        again.speaker_turns = Some(
            serde_json::from_str(
                r#"[{"label":1,"speakerID":"S1","start":4,"end":6,"text":"Can you hear me?"}]"#,
            )
            .expect("turns"),
        );
        let written = WriteUp::of(&again, String::new());
        assert_eq!(written.said.len(), 1);
        assert!(written.live.is_empty());

        let mut summarising = again;
        summarising.status = Status::Done;
        summarising.summary_failure = Some(SUMMARY_UNDER_WAY.into());
        let written = WriteUp::of(&summarising, String::new());
        assert_eq!(
            written.writing.as_deref(),
            Some("The summary is being written.")
        );
        assert_eq!(written.no_summary.as_deref(), Some("Being written now."));
        assert!(written.live.is_empty());

        // Its summary landed, its title and the rest still to come.
        summarising.summary = Some(MeetingSummary {
            points: vec!["The launch moves to Friday.".into()],
            action_items: vec![
                serde_json::from_value(serde_json::json!("Asha sends the deck."))
                    .expect("a plain item"),
            ],
            gist: None,
            ..MeetingSummary::default()
        });
        let written = WriteUp::of(&summarising, String::new());
        assert_eq!(written.points, ["The launch moves to Friday."]);
        assert_eq!(
            written.tasks,
            [Task {
                text: "Asha sends the deck.".into(),
                owner: None,
                due: None,
                done: false,
            }]
        );
        assert_eq!(written.no_summary, None);
        assert!(written.writing.is_some());

        summarising.summary_failure = None;
        assert_eq!(WriteUp::of(&summarising, String::new()).writing, None);
    }

    #[test]
    fn a_failed_meeting_says_why() {
        let record = record(
            r#"{"id":"m","title":"Call","titleIsPlaceholder":true,"source":"call",
                "startedAt":"2026-10-16T13:07:03Z","status":"failed"}"#,
        );
        let written = WriteUp::of(&record, String::new());
        assert_eq!(written.failure.as_deref(), Some("it did not finish"));
        assert!(written.speakers.is_empty());
    }

    /// A meeting Utter quit before it was transcribed, or before its summary was written (with
    /// an earlier summary or none), says what failed, so the page offers to transcribe it again;
    /// one being written up, one complete, and one with no summary requested say nothing.
    #[test]
    fn a_meeting_cut_short_says_what_failed() {
        use utter_core::meetings::record::SUMMARY_CUT_SHORT;
        let call = |status: &str, summary_failure: Option<&str>| {
            let mut call = record(&format!(
                r#"{{"id":"m","title":"Call","source":"call","startedAt":"2026-10-19T05:55:41Z",
                    "status":"{status}"}}"#
            ));
            call.summary_failure = summary_failure.map(str::to_owned);
            call
        };
        let wants = |record: &MeetingRecord| {
            let written = WriteUp::of(record, String::new());
            written.failure.is_some() || written.summary_failure.is_some()
        };
        let mut quit = call("failed", None);
        quit.failure = Some("Utter quit before the transcript was finished.".into());
        assert!(wants(&quit));
        let cut_short = call("done", Some(SUMMARY_CUT_SHORT));
        let written = WriteUp::of(&cut_short, String::new());
        assert_eq!(written.summary_failure.as_deref(), Some(SUMMARY_CUT_SHORT));
        let mut kept = cut_short.clone();
        kept.summary = Some(MeetingSummary {
            points: vec!["Ship Friday.".into()],
            action_items: Vec::new(),
            gist: None,
            ..MeetingSummary::default()
        });
        assert!(
            wants(&kept),
            "a summary from before shows, the new one was not written"
        );
        assert!(!wants(&call("transcribing", None)));
        assert!(!wants(&call("done", Some(SUMMARY_UNDER_WAY))));
        assert!(!wants(&call("done", None)));
    }
}
