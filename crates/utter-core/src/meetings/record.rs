//! One meeting's record, saved as JSON beside its audio: what capture fills (including the live
//! lines and notes `utter meeting live` follows) and what the transcript and write-up add.
//! Written as pretty JSON with sorted keys, ISO 8601 dates to the second and no key for what is
//! unset; read back leniently.

use std::collections::{BTreeMap, HashMap};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::capture_rules::CaptureGap;
use super::live::LiveCallTurn;
use super::naming::{self, Invitee};
use super::notes::{NoteLine, SaidLine};
use super::screen_names::ScreenSpan;
use super::stage::{MeetingStage, MeetingStageRun};
use super::stamp::date_from_stamp;
use super::summary::{MeetingSummary, MeetingWriteUp};
use super::tasks::{self, ActionItem};
use super::transcript::{
    self, DictatedSpan, LabeledTurn, YOU_LABEL, lines_by_speaker, speaker_name,
};
use crate::pretty_json;
use crate::time::{iso8601, parse_iso8601};
use crate::unicode_text::canonically_equal;

/// What a meeting's summary failure says while its summary is being written: the record is
/// written before the summary stage, so a quit then leaves a reason.
pub const SUMMARY_UNDER_WAY: &str = "it is being written now.";
/// What it says once a launch finds the summary was never finished.
pub const SUMMARY_CUT_SHORT: &str =
    "Utter quit before it was written; `utter meeting transcribe` writes it again.";

/// Where a meeting is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Recording,
    Transcribing,
    Done,
    Failed,
}

/// What is being made of a meeting now, while its write-up is unfinished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InProgress {
    /// Transcribed, then written up.
    Transcript,
    /// Transcribed, its summary being written.
    Summary,
}

impl InProgress {
    /// What it says, as the write-up and its Markdown show it.
    pub fn text(self) -> &'static str {
        match self {
            Self::Transcript => "Being transcribed and written up.",
            Self::Summary => "The summary is being written.",
        }
    }
}

/// Where a meeting's audio came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Call,
    File,
    Recovered,
}

/// One meeting: the fields capture writes.
#[derive(Debug, Clone, PartialEq)]
pub struct MeetingRecord {
    pub id: String,
    pub title: String,
    /// True until a title describing the meeting replaces the stand-in.
    pub title_is_placeholder: bool,
    pub source: Source,
    pub app_name: Option<String>,
    /// The app the call was in, where `app_name` is the call itself.
    pub app_bundle_id: Option<String>,
    /// Unix seconds.
    pub started_at: i64,
    /// Unix seconds.
    pub ended_at: Option<i64>,
    pub status: Status,
    pub duration_seconds: Option<f64>,
    pub failure: Option<String>,
    /// What each stage ran on this meeting, in order; not written when empty.
    pub stages: Vec<MeetingStageRun>,
    /// The two halves of a recorded call.
    pub mic_file_name: Option<String>,
    pub system_file_name: Option<String>,
    /// When its two halves were deleted for being older than the setting keeps meeting audio,
    /// Unix seconds; the rest of the record stays.
    pub audio_deleted_at: Option<i64>,
    /// Where either half holds silence for audio that never arrived; not written when empty.
    pub capture_gaps: Vec<CaptureGap>,
    /// Seconds the far side's first sample came after your first, for diagnosis only.
    pub capture_start_offset: Option<f64>,
    /// True when the summary model wrote the title.
    pub title_is_from_model: Option<bool>,
    /// A plain transcript, where no turns were told apart.
    pub transcript_text: Option<String>,
    /// The finished, labelled turns.
    pub speaker_turns: Option<Vec<LabeledTurn>>,
    pub speaker_count: Option<u32>,
    /// What the transcript's stages said about it, shown above it.
    pub notice: Option<String>,
    /// The recognition model's label, e.g. "Nemotron 3.5".
    pub engine: Option<String>,
    /// The person's own notes; kept as read.
    pub notes: Option<String>,
    /// The notes' lines, each with when it was first typed.
    pub note_lines: Option<Vec<NoteLine>>,
    /// The lines read live while recording; written even when empty.
    pub live_turns: Vec<LiveCallTurn>,
    /// The model that read the live lines.
    pub live_model_id: Option<String>,
    /// When you dictated during the meeting; written only when any.
    pub dictated: Vec<DictatedSpan>,
    pub summary: Option<MeetingSummary>,
    /// Why the summary stage failed.
    pub summary_failure: Option<String>,
    /// Names given to speakers, by label ("1", "2").
    pub speaker_names: Option<BTreeMap<String, String>>,
    /// Who the call window showed talking on the far side while recording.
    pub screen_talk: Option<Vec<ScreenSpan>>,
    /// Names the call window gave far-side speakers, by label.
    pub screen_names: Option<BTreeMap<String, String>>,
    /// The others invited to the calendar event it was recorded in; written only when any.
    pub invited: Vec<Invitee>,
    /// The id of the folder it is filed in ([`super::folders`]).
    pub folder: Option<String>,
    /// The identifier every occurrence of the calendar event it was recorded in shares.
    pub calendar_series: Option<String>,
}

impl MeetingRecord {
    /// A call starting now: a stand-in title, recording.
    pub fn new_call(id: String, started_at: i64) -> Self {
        Self {
            id,
            title: placeholder_title(Source::Call, None, None),
            title_is_placeholder: true,
            source: Source::Call,
            app_name: None,
            app_bundle_id: None,
            started_at,
            ended_at: None,
            status: Status::Recording,
            duration_seconds: None,
            failure: None,
            stages: Vec::new(),
            mic_file_name: None,
            system_file_name: None,
            audio_deleted_at: None,
            capture_gaps: Vec::new(),
            capture_start_offset: None,
            title_is_from_model: None,
            transcript_text: None,
            speaker_turns: None,
            speaker_count: None,
            notice: None,
            engine: None,
            notes: None,
            note_lines: None,
            live_turns: Vec::new(),
            live_model_id: None,
            dictated: Vec::new(),
            summary: None,
            summary_failure: None,
            speaker_names: None,
            screen_talk: None,
            screen_names: None,
            invited: Vec::new(),
            folder: None,
            calendar_series: None,
        }
    }

    /// The record as JSON: pretty, keys sorted, `liveTurns` always present, nothing unset
    /// written.
    pub fn to_json(&self) -> String {
        let mut map = Map::new();
        let mut put = |key: &str, value: Value| {
            map.insert(key.to_owned(), value);
        };
        put("id", Value::from(self.id.as_str()));
        put("title", Value::from(self.title.as_str()));
        put("titleIsPlaceholder", Value::from(self.title_is_placeholder));
        put("source", to_value(&self.source));
        put("startedAt", Value::from(iso8601(self.started_at)));
        put("status", to_value(&self.status));
        put("liveTurns", to_value(&self.live_turns));
        if let Some(name) = &self.app_name {
            put("appName", Value::from(name.as_str()));
        }
        if let Some(id) = &self.app_bundle_id {
            put("appBundleID", Value::from(id.as_str()));
        }
        if let Some(ended) = self.ended_at {
            put("endedAt", Value::from(iso8601(ended)));
        }
        if let Some(deleted) = self.audio_deleted_at {
            put("audioDeletedAt", Value::from(iso8601(deleted)));
        }
        if let Some(seconds) = self.duration_seconds {
            put("durationSeconds", Value::from(seconds));
        }
        if let Some(failure) = &self.failure {
            put("failure", Value::from(failure.as_str()));
        }
        if !self.stages.is_empty() {
            put("stages", to_value(&self.stages));
        }
        if let Some(name) = &self.mic_file_name {
            put("micFileName", Value::from(name.as_str()));
        }
        if let Some(name) = &self.system_file_name {
            put("systemFileName", Value::from(name.as_str()));
        }
        if !self.capture_gaps.is_empty() {
            put("captureGaps", to_value(&self.capture_gaps));
        }
        if let Some(offset) = self.capture_start_offset {
            put("captureStartOffset", Value::from(offset));
        }
        if let Some(flag) = self.title_is_from_model {
            put("titleIsFromModel", Value::from(flag));
        }
        let text = |value: &Option<String>| value.as_deref().map(Value::from);
        for (key, value) in [
            ("transcriptText", text(&self.transcript_text)),
            ("notice", text(&self.notice)),
            ("engine", text(&self.engine)),
            ("notes", text(&self.notes)),
            ("liveModelID", text(&self.live_model_id)),
            ("noteLines", self.note_lines.as_ref().map(to_value)),
            (
                "dictated",
                (!self.dictated.is_empty()).then(|| to_value(&self.dictated)),
            ),
            ("summaryFailure", text(&self.summary_failure)),
            ("folder", text(&self.folder)),
            ("calendarSeries", text(&self.calendar_series)),
            ("speakerTurns", self.speaker_turns.as_ref().map(to_value)),
            ("speakerCount", self.speaker_count.map(Value::from)),
            ("summary", self.summary.as_ref().map(to_value)),
            ("speakerNames", self.speaker_names.as_ref().map(to_value)),
            ("screenTalk", self.screen_talk.as_ref().map(to_value)),
            ("screenNames", self.screen_names.as_ref().map(to_value)),
            (
                "invited",
                (!self.invited.is_empty()).then(|| to_value(&self.invited)),
            ),
        ] {
            if let Some(value) = value {
                put(key, value);
            }
        }
        pretty_json::to_string(&Value::Object(map))
    }

    /// A saved record, read leniently: a value of the wrong kind is as if missing, an unreadable
    /// list entry is left out, and only a file with no id or no start time fails. Fields this
    /// record does not hold are ignored.
    pub fn from_json(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        let fields = value.as_object()?;
        let string = |key: &str| fields.get(key).and_then(Value::as_str).map(str::to_owned);
        let date = |key: &str| {
            fields
                .get(key)
                .and_then(Value::as_str)
                .and_then(parse_iso8601)
        };
        let id = string("id")?;
        let source = lossy::<Source>(fields, "source").unwrap_or(if id.starts_with("file-") {
            Source::File
        } else {
            Source::Call
        });
        let app_name = string("appName");
        let started_at = date("startedAt").or_else(|| date_from_stamp(&id))?;
        let saved_title = string("title").filter(|t| !t.is_empty());
        let mut failure = string("failure");
        let status_name = string("status");
        let status = match status_name.as_deref().and_then(lossy_str::<Status>) {
            Some(status) => status,
            None => {
                // Failed, so Transcribe Again is offered and the audio is kept.
                failure = failure.or_else(|| {
                    Some(format!(
                        "Saved by another version of the app, with a status this one does not know ({}).",
                        status_name.as_deref().unwrap_or("none")
                    ))
                });
                Status::Failed
            }
        };
        let mut record = Self {
            title_is_placeholder: fields
                .get("titleIsPlaceholder")
                .and_then(Value::as_bool)
                // A title with no placeholder flag counts as typed.
                .unwrap_or(saved_title.is_none()),
            title: saved_title
                .unwrap_or_else(|| placeholder_title(source, app_name.as_deref(), None)),
            source,
            app_bundle_id: string("appBundleID"),
            app_name,
            started_at,
            ended_at: date("endedAt"),
            status,
            duration_seconds: fields.get("durationSeconds").and_then(Value::as_f64),
            failure,
            stages: lossy_list(fields, "stages"),
            mic_file_name: string("micFileName"),
            system_file_name: string("systemFileName"),
            audio_deleted_at: date("audioDeletedAt"),
            capture_gaps: lossy_list(fields, "captureGaps"),
            capture_start_offset: fields.get("captureStartOffset").and_then(Value::as_f64),
            title_is_from_model: fields.get("titleIsFromModel").and_then(Value::as_bool),
            transcript_text: string("transcriptText"),
            speaker_turns: fields
                .get("speakerTurns")
                .and_then(Value::as_array)
                .map(|_| lossy_list(fields, "speakerTurns")),
            speaker_count: lossy(fields, "speakerCount"),
            notice: string("notice"),
            engine: string("engine"),
            notes: string("notes"),
            note_lines: fields
                .get("noteLines")
                .and_then(Value::as_array)
                .map(|_| lossy_list(fields, "noteLines")),
            live_turns: lossy_list(fields, "liveTurns"),
            live_model_id: string("liveModelID"),
            dictated: lossy_list(fields, "dictated"),
            summary: lossy(fields, "summary"),
            summary_failure: string("summaryFailure"),
            speaker_names: lossy(fields, "speakerNames"),
            screen_talk: lossy(fields, "screenTalk"),
            screen_names: lossy(fields, "screenNames"),
            invited: lossy_list(fields, "invited"),
            folder: string("folder").filter(|f| !f.is_empty()),
            calendar_series: string("calendarSeries").filter(|s| !s.is_empty()),
            id,
        };
        naming::drop_recognised(&mut record, &recognised(fields));
        Some(record)
    }

    /// The finished transcript as `[mm:ss] Name: text` lines, or else the plain one, or empty.
    pub fn text(&self) -> String {
        match &self.speaker_turns {
            Some(turns) if !turns.is_empty() => transcript::render(turns, &self.names()),
            _ => self.transcript_text.clone().unwrap_or_default(),
        }
    }

    /// The transcript a summary is written from: [`text`](Self::text) without the turns said
    /// while dictating, which were meant for another app, not the call.
    pub fn summary_text(&self) -> String {
        match &self.speaker_turns {
            Some(turns) if !turns.is_empty() => {
                transcript::render(&transcript::for_summary(turns), &self.names())
            }
            _ => self.text(),
        }
    }

    /// The summary's action items under each person who owns them, as the Markdown shows them:
    /// You first, then the others as they first own one, those owned by no one last; none
    /// without a summary.
    pub fn task_groups(&self) -> Vec<(Option<String>, Vec<&ActionItem>)> {
        let mut groups: Vec<(Option<String>, Vec<&ActionItem>)> = Vec::new();
        for item in self.summary.iter().flat_map(|s| &s.action_items) {
            match groups.iter_mut().find(|(owner, _)| *owner == item.owner) {
                Some((_, items)) => items.push(item),
                None => groups.push((item.owner.clone(), vec![item])),
            }
        }
        // Stable: You first, no one last, the rest as they came.
        groups.sort_by_key(|(owner, _)| match owner.as_deref() {
            Some("You") => 0,
            Some(_) => 1,
            None => 2,
        });
        groups
    }

    /// The speakers a task's owner may be, as the summary names them: You, then each far-side
    /// speaker by name or as Speaker N, in order of first speaking.
    pub fn task_owners(&self) -> Vec<String> {
        let names = self.names();
        let mut owners = vec!["You".to_owned()];
        owners.extend(
            lines_by_speaker(self.speaker_turns.as_deref().unwrap_or_default())
                .into_iter()
                .filter(|(label, _)| *label != YOU_LABEL)
                .map(|(label, _)| speaker_name(label, &names)),
        );
        owners
    }

    /// The given names by label.
    pub fn names(&self) -> HashMap<u32, String> {
        self.speaker_names
            .iter()
            .flatten()
            .filter_map(|(key, name)| Some((key.parse().ok()?, name.clone())))
            .collect()
    }

    /// The last transcription's runs in place of the ones before, echo cancelling kept in front.
    pub fn set_pipeline_stages(&mut self, runs: Vec<MeetingStageRun>) {
        self.stages.retain(|run| run.stage == MeetingStage::Echo);
        self.stages.extend(runs);
    }

    /// A pipeline stage's run in place of the one it had, or after the others when it had none.
    pub fn set_stage(&mut self, run: MeetingStageRun) {
        match self.stages.iter_mut().find(|r| r.stage == run.stage) {
            Some(had) => *had = run,
            None => self.stages.push(run),
        }
    }

    /// The summary stage's run in place of the last one.
    pub fn set_summary_stage(&mut self, run: MeetingStageRun) {
        self.stages.retain(|r| r.stage != MeetingStage::Summary);
        self.stages.push(run);
    }

    /// Whether a write-up may set the title: a stand-in, or one the model wrote; a typed one is
    /// kept.
    pub fn title_may_be_written(&self) -> bool {
        self.title_is_placeholder || self.title_is_from_model == Some(true)
    }

    /// Saves what the summary stage wrote, a new action item that says the same as one ticked
    /// before ticked too; what it did not write is left alone.
    pub fn apply(&mut self, write_up: &MeetingWriteUp) {
        if let Some(title) = &write_up.title
            && self.title_may_be_written()
        {
            self.title.clone_from(title);
            self.title_is_placeholder = false;
            self.title_is_from_model = Some(true);
        }
        if let Some(summary) = &write_up.summary {
            // A task ticked before it was written up again stays ticked.
            let had = self.summary.take().map(|had| had.action_items);
            let mut summary = summary.clone();
            if let Some(had) = had {
                summary.action_items = tasks::keep_done(&had, summary.action_items);
            }
            self.summary = Some(summary);
        }
        if let (Some(written), Some(lines)) = (&write_up.notes, &mut self.note_lines) {
            // Only onto a line still as it was when it was filled in.
            for line in lines.iter_mut() {
                // Words from an earlier write-up stay until new ones are written.
                let had = line.filled.take();
                line.filled = written
                    .iter()
                    .find(|w| canonically_equal(&w.text, &line.text) && w.at == line.at)
                    .and_then(|w| w.filled.clone().or(had));
            }
        }
    }

    /// What is being made of it now, while it is transcribed or its summary written; `None`
    /// once its write-up is done or failed. A launch settles a record left either way.
    pub fn in_progress(&self) -> Option<InProgress> {
        match self.status {
            Status::Transcribing => Some(InProgress::Transcript),
            Status::Done if self.summary_failure.as_deref() == Some(SUMMARY_UNDER_WAY) => {
                Some(InProgress::Summary)
            }
            _ => None,
        }
    }

    /// What was said, in order: the finished turns with the speakers' names, the dictated left
    /// out as the summary leaves them, or else the live lines when the model that
    /// transcribed the call read them.
    pub fn said_lines(&self) -> Vec<SaidLine> {
        if let Some(turns) = self.speaker_turns.as_ref().filter(|t| !t.is_empty()) {
            let names = self.names();
            return transcript::for_summary(turns)
                .iter()
                .map(|turn| SaidLine {
                    at: turn.start,
                    end: turn.end,
                    speaker: transcript::speaker_name(turn.label, &names),
                    text: turn.text.clone(),
                })
                .collect();
        }
        if !self.live_lines_are_meeting_model() {
            return Vec::new();
        }
        let mut live: Vec<&LiveCallTurn> = self.live_turns.iter().collect();
        live.sort_by(|a, b| a.at.total_cmp(&b.at));
        live.into_iter()
            .map(|turn| SaidLine {
                at: turn.at,
                end: turn.at,
                speaker: turn.side.label().to_owned(),
                text: turn.text.clone(),
            })
            .collect()
    }

    /// Whether the live lines were read by the model the last transcription ran.
    fn live_lines_are_meeting_model(&self) -> bool {
        let recognition = self
            .stages
            .iter()
            .rev()
            .find(|run| run.stage == MeetingStage::Recognition);
        match (&self.live_model_id, recognition) {
            (Some(live), Some(run)) => *live == run.model.id,
            _ => false,
        }
    }

    /// The record as a new launch finds it: one left recording or transcribing is failed, with
    /// why, and one left writing its summary says the summary was cut short. One with no end
    /// ends when its audio was last written (`audio_last_written`, Unix seconds), else at its
    /// last live line, else where it started, never at this launch.
    #[must_use]
    pub fn settled(mut self, audio_last_written: Option<i64>) -> Self {
        let was_recording = match self.status {
            Status::Recording => true,
            Status::Transcribing => false,
            Status::Done | Status::Failed => {
                if self.summary_failure.as_deref() == Some(SUMMARY_UNDER_WAY) {
                    self.summary_failure = Some(SUMMARY_CUT_SHORT.to_owned());
                }
                return self;
            }
        };
        self.status = Status::Failed;
        self.failure = Some(
            if was_recording {
                "Utter quit while this call was being recorded."
            } else {
                "Utter quit before the transcript was finished."
            }
            .to_owned(),
        );
        let last_line = self
            .live_turns
            .iter()
            .map(|turn| turn.at)
            .fold(None, |max: Option<f64>, at| {
                Some(max.map_or(at, |m| m.max(at)))
            })
            .map(|at| self.started_at + at as i64);
        self.ended_at = self
            .ended_at
            .or(audio_last_written)
            .or(last_line)
            .or(Some(self.started_at));
        self
    }

    /// Forgets the summary, its failure, the filled-in notes and the summary stage's run; the title and the notes' times stay.
    pub fn clear_write_up(&mut self) {
        self.summary = None;
        self.summary_failure = None;
        for line in self.note_lines.iter_mut().flatten() {
            line.filled = None;
        }
        self.stages.retain(|r| r.stage != MeetingStage::Summary);
    }
}

/// The stand-in title for a meeting without a name of its own: a dropped file's name without
/// its extension, "<app> call" for a call ("Meeting" with no app), "Recovered call" for one
/// found after a crash.
pub fn placeholder_title(
    source: Source,
    app_name: Option<&str>,
    file_name: Option<&str>,
) -> String {
    match source {
        Source::File => {
            let base = file_name.map(without_extension).unwrap_or_default();
            if base.is_empty() {
                "Recording".to_owned()
            } else {
                base.to_owned()
            }
        }
        // A recording with no call app is a meeting.
        Source::Call => app_name.map_or_else(|| "Meeting".to_owned(), |app| format!("{app} call")),
        Source::Recovered => "Recovered call".to_owned(),
    }
}

/// `name` without its last `.extension`; a name that only starts with a dot keeps it.
fn without_extension(name: &str) -> &str {
    match name.rfind('.') {
        Some(dot) if dot > 0 => &name[..dot],
        _ => name,
    }
}

fn to_value<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

fn lossy<T: DeserializeOwned>(fields: &Map<String, Value>, key: &str) -> Option<T> {
    serde_json::from_value(fields.get(key)?.clone()).ok()
}

fn lossy_str<T: DeserializeOwned>(name: &str) -> Option<T> {
    serde_json::from_value(Value::from(name)).ok()
}

/// The entries of the map at `key` whose values read, or `None` when there is no map.
/// The speakers voice memory named in a record saved before Utter stopped keeping voices
/// (`speakerVoices`, how `recognised`), each label with the name it gave.
fn recognised(fields: &Map<String, Value>) -> Vec<(String, String)> {
    let Some(links) = fields.get("speakerVoices").and_then(Value::as_object) else {
        return Vec::new();
    };
    links
        .iter()
        .filter(|(_, link)| link.get("how").and_then(Value::as_str) == Some("recognised"))
        .filter_map(|(label, link)| {
            let name = link.get("name")?.as_str()?;
            Some((label.clone(), name.to_owned()))
        })
        .collect()
}

/// The entries of the list at `key` that read, or none when there is no list.
fn lossy_list<T: DeserializeOwned>(fields: &Map<String, Value>, key: &str) -> Vec<T> {
    fields
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| serde_json::from_value(item.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::super::capture_rules::CallSide;
    use super::super::stage::{MeetingModel, MeetingStage, MeetingStageRun, Outcome};
    use super::*;

    /// Whether any note has filled-in words to show.
    fn has_filled_notes(record: &MeetingRecord) -> bool {
        record
            .note_lines
            .iter()
            .flatten()
            .any(|line| line.filled.is_some())
    }

    #[test]
    fn a_record_left_recording_or_transcribing_is_settled_as_failed() {
        let mut recording = MeetingRecord::new_call("m".into(), 1_000);
        recording.live_turns.push(LiveCallTurn {
            id: 0,
            side: CallSide::You,
            text: "Hi.".into(),
            at: 42.5,
            name: None,
        });
        let settled = recording.clone().settled(None);
        assert_eq!(settled.status, Status::Failed);
        assert_eq!(
            settled.failure.as_deref(),
            Some("Utter quit while this call was being recorded.")
        );
        assert_eq!(settled.ended_at, Some(1_042), "at its last live line");
        assert_eq!(recording.clone().settled(Some(1_100)).ended_at, Some(1_100));

        let mut transcribing = MeetingRecord::new_call("m".into(), 1_000);
        transcribing.status = Status::Transcribing;
        transcribing.ended_at = Some(1_060);
        let settled = transcribing.settled(Some(1_100));
        assert_eq!(
            settled.failure.as_deref(),
            Some("Utter quit before the transcript was finished.")
        );
        assert_eq!(settled.ended_at, Some(1_060), "an end it had is kept");

        let mut done = MeetingRecord::new_call("m".into(), 1_000);
        done.status = Status::Done;
        assert_eq!(done.clone().settled(Some(5)), done);

        // Quit while its summary was being written: done, and the summary says why it is not.
        done.summary_failure = Some(SUMMARY_UNDER_WAY.into());
        let settled = done.clone().settled(None);
        assert_eq!(settled.status, Status::Done);
        assert_eq!(settled.summary_failure.as_deref(), Some(SUMMARY_CUT_SHORT));
    }

    #[test]
    fn a_meeting_is_being_written_up_while_transcribed_and_while_its_summary_is_written() {
        let mut record = MeetingRecord::new_call("m".into(), 1_000);
        assert_eq!(record.in_progress(), None, "still recording");
        record.status = Status::Transcribing;
        assert_eq!(record.in_progress(), Some(InProgress::Transcript));
        record.status = Status::Done;
        record.summary_failure = Some(SUMMARY_UNDER_WAY.into());
        assert_eq!(record.in_progress(), Some(InProgress::Summary));
        record.summary_failure = Some(SUMMARY_CUT_SHORT.into());
        assert_eq!(record.in_progress(), None);
        record.summary_failure = None;
        assert_eq!(record.in_progress(), None);
        record.status = Status::Failed;
        assert_eq!(record.in_progress(), None);
    }

    fn keys(json: &str) -> Vec<String> {
        let value: Value = serde_json::from_str(json).unwrap();
        value.as_object().unwrap().keys().cloned().collect()
    }

    #[test]
    fn dictated_spans_are_kept_only_when_there_are_any() {
        let mut record = MeetingRecord::new_call("2026-10-16T12-30-12Z-5CF4".into(), 0);
        assert!(!record.to_json().contains("\"dictated\""));
        record.dictated = vec![DictatedSpan {
            start: 12.5,
            end: 16.0,
        }];
        let json = record.to_json();
        assert!(json.contains("\"dictated\""), "{json}");
        assert_eq!(
            MeetingRecord::from_json(&json).unwrap().dictated,
            record.dictated
        );
    }

    #[test]
    fn the_folder_and_series_are_kept_only_when_set() {
        let mut record = MeetingRecord::new_call("2026-10-16T12-30-12Z-5CF4".into(), 0);
        let json = record.to_json();
        assert!(!json.contains("\"folder\"") && !json.contains("calendarSeries"));
        // A record from before folders reads with neither.
        let old = MeetingRecord::from_json(&json).unwrap();
        assert_eq!((old.folder, old.calendar_series), (None, None));
        record.folder = Some("f-1a2b3c".into());
        record.calendar_series = Some("ABC:123".into());
        let read = MeetingRecord::from_json(&record.to_json()).unwrap();
        assert_eq!(read, record);
    }

    #[test]
    fn a_new_call_is_recording_under_a_stand_in_title() {
        let record = MeetingRecord::new_call("2026-09-23T05-31-02Z-A1B2".to_owned(), 0);
        assert_eq!(record.title, "Meeting");
        assert!(record.title_is_placeholder);
        assert_eq!(record.status, Status::Recording);
        assert_eq!(record.source, Source::Call);
        assert_eq!(
            placeholder_title(Source::Call, Some("Teams"), None),
            "Teams call"
        );
        assert_eq!(
            placeholder_title(Source::File, None, Some("standup.m4a")),
            "standup"
        );
        assert_eq!(placeholder_title(Source::File, None, None), "Recording");
        assert_eq!(
            placeholder_title(Source::Recovered, None, None),
            "Recovered call"
        );
    }

    #[test]
    fn a_fresh_record_writes_only_what_is_set() {
        let record = MeetingRecord::new_call("2026-09-23T05-31-02Z-A1B2".to_owned(), 1_790_141_462);
        let json = record.to_json();
        assert_eq!(
            json,
            concat!(
                "{\n",
                "  \"id\" : \"2026-09-23T05-31-02Z-A1B2\",\n",
                "  \"liveTurns\" : [\n\n  ],\n",
                "  \"source\" : \"call\",\n",
                "  \"startedAt\" : \"2026-09-23T05:31:02Z\",\n",
                "  \"status\" : \"recording\",\n",
                "  \"title\" : \"Meeting\",\n",
                "  \"titleIsPlaceholder\" : true\n",
                "}"
            )
        );
        assert_eq!(MeetingRecord::from_json(&json), Some(record));
    }

    /// With every field capture fills.
    #[test]
    fn gaps_and_the_offset_are_kept_on_the_record() {
        let mut record = MeetingRecord::new_call("g".to_owned(), 1_800_000_000);
        record.status = Status::Done;
        record.app_name = Some("Microsoft Teams".to_owned());
        record.app_bundle_id = Some("com.microsoft.teams2".to_owned());
        record.ended_at = Some(1_800_000_600);
        record.duration_seconds = Some(600.0);
        record.failure = Some("the disk is full".to_owned());
        record.stages = vec![
            MeetingStageRun::echo(true, true, &[(1.0, 2.0)], &[]),
            MeetingStageRun::pass_through(MeetingStage::Noise),
        ];
        record.mic_file_name = Some("mic-g.wav".to_owned());
        record.system_file_name = Some("system-g.wav".to_owned());
        record.capture_gaps = vec![CaptureGap::new(CallSide::Them, 1.0, 2.0, "the tap stopped")];
        record.capture_start_offset = Some(0.021);
        let json = record.to_json();
        assert_eq!(
            keys(&json),
            [
                "appBundleID",
                "appName",
                "captureGaps",
                "captureStartOffset",
                "durationSeconds",
                "endedAt",
                "failure",
                "id",
                "liveTurns",
                "micFileName",
                "source",
                "stages",
                "startedAt",
                "status",
                "systemFileName",
                "title",
                "titleIsPlaceholder",
            ]
        );
        assert!(json.contains("\"captureStartOffset\" : 0.021"));
        assert!(json.contains("\"endedAt\" : \"2027-01-15T08:10:00Z\""));
        assert_eq!(MeetingRecord::from_json(&json), Some(record.clone()));

        record.capture_gaps.clear();
        record.capture_start_offset = None;
        let plain = record.to_json();
        assert!(!plain.contains("captureGaps"), "no gaps, no key");
        assert_eq!(MeetingRecord::from_json(&plain), Some(record));
    }

    /// A meeting whose audio was deleted says when, and reads it back.
    #[test]
    fn audio_deleted_is_kept_on_the_record() {
        let mut record = MeetingRecord::new_call("a".to_owned(), 1_800_000_000);
        record.status = Status::Done;
        record.audio_deleted_at = Some(1_800_000_600);
        let json = record.to_json();
        assert!(json.contains("\"audioDeletedAt\" : \"2027-01-15T08:10:00Z\""));
        assert_eq!(MeetingRecord::from_json(&json), Some(record));
    }

    /// What the transcript and the write-up add: their keys, read back, rendered with names,
    /// and a write-up applied only over a title it may change.
    #[test]
    fn the_transcript_and_write_up_are_kept_on_the_record() {
        use super::super::summary::{MeetingSummary, MeetingWriteUp};
        use super::super::transcript::TurnTrack;
        let mut record = MeetingRecord::new_call("t".to_owned(), 1_800_000_000);
        record.status = Status::Done;
        let turn = |label: u32, id: &str, start: f64, text: &str, track| LabeledTurn {
            label,
            speaker_id: id.to_owned(),
            start,
            end: start + 2.0,
            text: text.to_owned(),
            track,
            source: None,
        };
        record.speaker_turns = Some(vec![
            turn(0, "you", 1.0, "Shall we start?", TurnTrack::You),
            turn(1, "them", 4.5, "Yes.", TurnTrack::Them),
        ]);
        record.speaker_count = Some(2);
        record.engine = Some("Nemotron 3.5".to_owned());
        record.notice = Some("Everyone on the far side is Speaker 1.".to_owned());
        record.speaker_names = Some(BTreeMap::from([("1".to_owned(), "Asha".to_owned())]));
        let json = record.to_json();
        for key in [
            "speakerTurns",
            "speakerCount",
            "engine",
            "notice",
            "speakerNames",
        ] {
            assert!(keys(&json).contains(&key.to_owned()), "{key}");
        }
        assert!(!json.contains("summary"), "no summary, no key");
        assert_eq!(MeetingRecord::from_json(&json), Some(record.clone()));
        assert_eq!(
            record.text(),
            "[00:01] You: Shall we start?\n[00:04] Asha: Yes."
        );

        let write_up = MeetingWriteUp {
            title: Some("Kickoff".to_owned()),
            summary: Some(MeetingSummary {
                points: vec!["Started".to_owned()],
                action_items: vec![],
                gist: None,
                ..MeetingSummary::default()
            }),
            notes: None,
        };
        record.apply(&write_up);
        assert_eq!(record.title, "Kickoff");
        assert_eq!(record.title_is_from_model, Some(true));
        let json = record.to_json();
        assert!(json.contains("\"actionItems\" : [\n\n    ]"));
        assert_eq!(MeetingRecord::from_json(&json), Some(record.clone()));

        // A typed title stays.
        record.title = "Mine".to_owned();
        record.title_is_from_model = None;
        record.apply(&write_up);
        assert_eq!(record.title, "Mine");
        record.clear_write_up();
        assert_eq!(record.summary, None);
    }

    /// The live lines, their model and the timed notes, as capture writes them through.
    #[test]
    fn live_lines_and_notes_are_kept_on_the_record() {
        use super::super::live::LiveTranscript;
        let mut record = MeetingRecord::new_call("l".to_owned(), 1_800_000_000);
        let mut live = LiveTranscript::default();
        live.commit(CallSide::You, "Shall we start?", 1.5);
        live.commit(CallSide::Them, "Yes.", 4.0);
        record.live_turns = live.turns;
        record.live_model_id = Some("nemotron-3.5-1120ms".to_owned());
        record.notes = Some("ship friday".to_owned());
        record.note_lines = Some(vec![NoteLine {
            text: "ship friday".to_owned(),
            at: Some(12.0),
            filled: None,
        }]);
        let json = record.to_json();
        assert!(json.contains(concat!(
            "  \"liveTurns\" : [\n",
            "    {\n",
            "      \"at\" : 1.5,\n",
            "      \"id\" : 0,\n",
            "      \"side\" : \"you\",\n",
            "      \"text\" : \"Shall we start?\"\n",
            "    },\n"
        )));
        assert!(json.contains("\"liveModelID\" : \"nemotron-3.5-1120ms\""));
        assert!(json.contains("\"noteLines\" : [\n    {\n      \"at\" : 12,\n"));
        assert_eq!(MeetingRecord::from_json(&json), Some(record));
    }

    #[test]
    fn an_older_record_loses_the_names_voice_memory_gave() {
        let record = MeetingRecord::from_json(
            r#"{"id": "2026-10-18T10-00-00Z-AAAA", "startedAt": "2026-10-18T10:00:00Z",
                "speakerNames": {"1": "Asha", "2": "Rahul", "3": "Meera"},
                "speakerVoices": {
                  "1": {"person": "p1", "name": "Asha", "how": "named"},
                  "2": {"person": "p2", "name": "Rahul", "how": "recognised", "score": 0.93},
                  "3": {"person": "p3", "name": "Kiran", "how": "suggested", "score": 0.8}},
                "speakerSuggestions": {"4": "Priya"}}"#,
        )
        .unwrap();
        let names: Vec<(u32, String)> = record
            .names()
            .into_iter()
            .collect::<BTreeMap<_, _>>()
            .into_iter()
            .collect();
        assert_eq!(names, [(1, "Asha".to_owned()), (3, "Meera".to_owned())]);
        let saved = record.to_json();
        assert!(!saved.contains("speakerVoices") && !saved.contains("speakerSuggestions"));
    }

    #[test]
    fn reading_is_lenient() {
        assert_eq!(MeetingRecord::from_json("{}"), None);
        assert_eq!(MeetingRecord::from_json(r#"{"id": "x"}"#), None);
        // No start time, but the id is a stamp; an unknown status is a failure.
        let record = MeetingRecord::from_json(
            r#"{"id": "2025-09-05T10-30-00Z-AB12", "status": "paused", "title": "Standup",
                "stages": [{"stage": "echo"}, {"stage": "noise", "outcome": "passThrough",
                "model": {"id": "none", "label": "Not built yet", "place": "thisMac"}}],
                "durationSeconds": "long", "liveTurns": [{"id": 0}]}"#,
        )
        .unwrap();
        assert_eq!(record.started_at, 1_757_068_200);
        assert_eq!(record.status, Status::Failed);
        assert_eq!(
            record.failure.as_deref(),
            Some(
                "Saved by another version of the app, with a status this one does not know (paused)."
            )
        );
        assert_eq!(record.title, "Standup");
        assert!(
            !record.title_is_placeholder,
            "a title with no flag was typed"
        );
        assert_eq!(record.stages.len(), 1);
        assert_eq!(record.duration_seconds, None);
        let file = MeetingRecord::from_json(
            r#"{"id": "file-1", "startedAt": "2026-10-01T10:00:00Z", "status": "done"}"#,
        )
        .unwrap();
        assert_eq!(file.source, Source::File);
        assert_eq!(file.title, "Recording");
        assert!(file.title_is_placeholder);
    }

    fn noted() -> MeetingRecord {
        let mut record = MeetingRecord::new_call("m".to_owned(), 0);
        record.note_lines = Some(
            [("launch fri", Some(12.0)), ("typed after", None)]
                .map(|(text, at)| NoteLine {
                    text: text.to_owned(),
                    at,
                    filled: None,
                })
                .to_vec(),
        );
        record
    }

    #[test]
    fn a_write_up_lands_only_on_unchanged_lines() {
        let mut written = noted().note_lines.unwrap();
        written[0].filled = Some("The launch moves to Friday.".to_owned());
        let mut record = noted();
        record.apply(&MeetingWriteUp {
            notes: Some(written.clone()),
            ..MeetingWriteUp::default()
        });
        assert!(has_filled_notes(&record));
        let mut edited = noted();
        // Edited while the run was out.
        edited.note_lines.as_mut().unwrap()[0].text = "launch fri 9am".to_owned();
        edited.apply(&MeetingWriteUp {
            notes: Some(written),
            ..MeetingWriteUp::default()
        });
        assert!(
            !has_filled_notes(&edited),
            "no words written for its old text"
        );
        record.apply(&MeetingWriteUp {
            title: Some("Launch Review".to_owned()),
            ..MeetingWriteUp::default()
        });
        assert!(
            has_filled_notes(&record),
            "a write-up without notes leaves them alone"
        );
    }

    #[test]
    fn transcribe_again_forgets_filled_in_words() {
        let mut record = noted();
        record.note_lines.as_mut().unwrap()[0].filled = Some("The launch moves.".to_owned());
        record.clear_write_up();
        assert!(!has_filled_notes(&record));
        assert_eq!(
            record.note_lines.unwrap()[0].at,
            Some(12.0),
            "the times stay"
        );
    }

    /// The finished turns are what was said; without them, the live lines only when the model
    /// that transcribed the call read them.
    #[test]
    fn said_lines_are_the_turns_or_the_meeting_models_live_lines() {
        let mut record = MeetingRecord::new_call("m".to_owned(), 0);
        record.live_turns = vec![LiveCallTurn {
            id: 0,
            side: CallSide::Them,
            text: "hello".to_owned(),
            at: 4.0,
            name: None,
        }];
        record.live_model_id = Some("nemotron".to_owned());
        assert!(record.said_lines().is_empty(), "no transcription yet");
        let mut run = MeetingStageRun::new(
            MeetingStage::Recognition,
            MeetingModel::pass_through(),
            Outcome::Ran,
        );
        run.model.id = "nemotron".to_owned();
        record.stages = vec![run];
        assert_eq!(
            record.said_lines(),
            [SaidLine {
                at: 4.0,
                end: 4.0,
                speaker: "Them".to_owned(),
                text: "hello".to_owned()
            }]
        );
    }
}
