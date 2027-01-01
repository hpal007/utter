//! Recording a meeting: starts and stops the recorder, writes both halves and the meeting record
//! into the meetings folder, then hands off to `meeting_transcript` for the transcript and
//! write-up on its own thread. While recording, each side is transcribed live for `utter meeting
//! live` and the window (`meeting_live`). Also keeps notes written before a call, and recovers meetings a crash left unfinished. Meeting
//! audio stays on this computer; only a cloud summary (`meeting_summary` = `cloud`) sends the
//! transcript out.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use utter_core::meetings::call_window::CallReading;
use utter_core::meetings::live_names::LiveNames;
use utter_core::meetings::record::placeholder_title;
use utter_core::meetings::screen_names::ScreenTalk;
use utter_core::meetings::tasks::ActionItem;
use utter_core::meetings::{MeetingRecord, Source, Status, format_timestamp, meeting_stamp, stamp};
use utter_engines::aec::{AecError, EchoCanceller};
use utter_engines::diarizer;
use utter_engines::vad;
use utter_platform::audio::AudioError;
use utter_platform::meeting::{
    EchoCancel, EchoStats, MeetingRecorder, MicHolds, MicLevel, RecorderOptions, RecordingSummary,
};
use utter_platform::permissions::{self, Permission, PermissionKind};

use crate::calls::Calls;
use crate::control::DownloadFailed;
use crate::meeting_live::{self, Hub, LiveRecordData};
use crate::settings::{SettingsExt, SettingsStore};
use utter_common::protocol::{Fix, LiveEvent};

/// File in the meetings folder holding notes written before a call, with the calendar event
/// they were written for, until a meeting records.
const NEXT_NOTES: &str = "next-meeting-notes.json";
/// How long before its calendar event a recording meeting takes the notes written for it; one
/// recorded earlier leaves them waiting.
pub(crate) const EARLY_MS: i64 = 15 * 60_000;
/// A meeting's failure when its recorder did not stop cleanly.
const STOP_FAILED: &str = "The recording ended with an error.";

/// The failure a recorded meeting's record carries until its transcript is made, in case Utter
/// quits first. Shown after "Not transcribed: " in the window, `utter` and the Markdown.
pub(crate) fn not_transcribed(id: &str) -> String {
    format!(
        "Utter quit before it could be. Both halves are kept; `utter meeting transcribe {id}` \
         transcribes it."
    )
}

/// The failure of a meeting rebuilt from its audio because its record did not read; shown after
/// "Not transcribed: ".
fn rebuilt_reason(id: &str) -> String {
    format!(
        "Its record did not read, so it was rebuilt from its audio. `utter meeting transcribe \
         {id}` transcribes it."
    )
}

/// Suffix of a temporary file being written, before it is renamed over the real one.
const WRITING_SUFFIX: &str = ".writing";

/// Meeting state: the folder, the recording in progress, and the last one's result.
#[derive(Debug)]
pub struct Meetings {
    dir: PathBuf,
    models: PathBuf,
    active: Mutex<Option<ActiveMeeting>>,
    last: Mutex<Option<MeetingResult>>,
    downloading: AtomicBool,
    /// A meeting is stopping and its live lines and notes are not saved yet; no new one may start,
    /// or it would take over the live hub.
    stopping: AtomicBool,
    /// The app, used to transcribe a kept meeting after Stop and to run live transcription; set
    /// once at setup.
    app: std::sync::OnceLock<tauri::AppHandle>,
    /// The live hub `meeting.live` follows.
    live: Arc<Hub>,
    /// When your side is held out of the recording, for the app's lifetime.
    mic_holds: Arc<MicHolds>,
    /// Why your mute state in the call cannot be tracked, while it cannot.
    call_mic_warning: Mutex<Option<String>>,
    /// Who the call window showed talking, for the recording that started at that host time:
    /// as spans for naming voices after the call, and every reading for naming live lines.
    screen_talk: Mutex<Option<(f64, ScreenTalk, LiveNames)>>,
    /// What the computer's sleep did to a meeting, shown when it wakes.
    sleep_notice: Mutex<Option<String>>,
    /// The stopped meeting waiting for Keep or Discard, if any.
    asking: crate::meeting_keep::Asking,
    /// The meetings deleted and not in the Trash yet.
    deleting: crate::meeting_delete::Deleting,
}

/// What Stop does with the meeting once its record is finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterStop {
    /// Writes it up, first asking Keep or Discard when it is short or silent.
    Ask,
    /// Writes it up.
    WriteUp,
    /// Keeps it, not written up: Utter is quitting.
    Keep,
}

/// Gap between two reads of what is playing before a meeting pauses it, so a notification
/// chime is not mistaken for music.
const PLAYING_HOLDS_FOR: std::time::Duration = std::time::Duration::from_millis(400);

/// Pauses, on its own thread, the apps playing sound as a meeting starts that are not the call;
/// the thread returns what it paused. Only Windows lists what plays, so elsewhere it is nothing.
fn pause_what_plays() -> Option<std::thread::JoinHandle<Vec<String>>> {
    use utter_core::meetings::media;
    use utter_platform::{media as playback, meeting::microphone_holders};
    std::thread::Builder::new()
        .name("utter-pause-media".into())
        .spawn(|| {
            let first = playback::playing();
            if first.is_empty() {
                return Vec::new();
            }
            std::thread::sleep(PLAYING_HOLDS_FOR);
            let still: Vec<String> = playback::playing()
                .into_iter()
                .filter(|app| first.contains(app))
                .collect();
            let apps = media::to_pause(&still, &microphone_holders());
            if apps.is_empty() {
                return Vec::new();
            }
            // Windows sessions are addressed by the ids `playing` returned, not canonical ones.
            let asked: Vec<String> = still
                .into_iter()
                .filter(|id| apps.contains(&utter_core::meetings::call_apps::canonical_id(id)))
                .collect();
            if playback::pause(&asked) {
                tracing::info!(?apps, "paused what was playing for the meeting");
                asked
            } else {
                Vec::new()
            }
        })
        .inspect_err(|error| tracing::warn!(%error, "what plays was not paused"))
        .ok()
}

/// Resumes what the meeting paused as it started, unless something else is playing now, which
/// means the person started it.
fn play_again(paused: Option<std::thread::JoinHandle<Vec<String>>>) {
    use utter_core::meetings::media;
    use utter_platform::{media as playback, meeting::microphone_holders};
    let Some(paused) = paused.and_then(|thread| thread.join().ok()) else {
        return;
    };
    let playing_now = media::to_pause(&playback::playing(), &microphone_holders());
    if media::may_resume(&paused, &playing_now) {
        tracing::info!(?paused, "playing again what the meeting paused");
        playback::play(&paused);
    }
}

/// How long quitting waits for a meeting already stopping.
const QUIT_STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
/// How long going to sleep waits for a meeting to stop.
const SLEEP_STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
/// Shown when the computer wakes, for a meeting its sleep stopped.
const STOPPED_FOR_SLEEP: &str = "The meeting stopped as it went to sleep, and is being written up.";
/// Shown when the computer wakes, for a write-up its sleep paused.
const WRITE_UP_SLEPT: &str = "A meeting's write-up paused while it slept, and goes on now.";

#[derive(Debug)]
struct ActiveMeeting {
    recorder: MeetingRecorder,
    record: MeetingRecord,
    /// The live reader thread, which ends once the recorder closes its audio channel.
    reader: Option<std::thread::JoinHandle<()>>,
    /// The calendar event of the notes it took from before the call, so they can wait for it
    /// again if the meeting is discarded.
    notes_event: Option<NotesEvent>,
    /// Keeps the computer from idle sleep while recording.
    _awake: utter_platform::awake::KeptAwakeAnywhere,
    /// The thread pausing playing media; it returns what it paused.
    paused: Option<std::thread::JoinHandle<Vec<String>>>,
    /// The meeting a quit kept that this recording continues, joined into it at Stop.
    continues: Option<String>,
}

/// The recording meeting: its title, seconds so far and each side's level.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordingPanel {
    pub title: String,
    pub seconds: f64,
    pub you: f32,
    pub them: f32,
}

/// What `utter meeting status` shows.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct MeetingStatus {
    /// Seconds recorded so far; `None` when nothing is recording.
    pub recording_seconds: Option<f64>,
    pub speech_detection_installed: bool,
    pub speaker_separation_installed: bool,
    pub last: Option<MeetingResult>,
    /// Where the halves are written.
    pub folder: String,
    /// The call whose app holds the microphone now, as call detection names it.
    pub call: Option<String>,
    /// Notes written before a call, for the next meeting that records.
    pub next_notes: Vec<String>,
    /// The calendar event those notes were written for; `None` for notes not tied to an event.
    pub next_notes_for: Option<NotesEvent>,
}

/// Sent to the windows as a meeting starts or stops recording, however it was asked to, for the
/// clock on the Meetings tab.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
pub struct MeetingRecording {
    /// Seconds recorded so far; `None` once it has stopped.
    pub seconds: Option<f64>,
}

/// The calendar event that notes written before a call are for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct NotesEvent {
    /// The occurrence's id, as `calendar.next` names it.
    pub id: String,
    pub title: String,
    /// Unix milliseconds.
    #[specta(type = specta_typescript::Number)]
    pub start_ms: f64,
    #[specta(type = specta_typescript::Number)]
    pub end_ms: f64,
}

impl From<utter_common::protocol::CalendarEvent> for NotesEvent {
    fn from(event: utter_common::protocol::CalendarEvent) -> Self {
        Self {
            id: event.id,
            title: event.title,
            start_ms: event.start_ms as f64,
            end_ms: event.end_ms as f64,
        }
    }
}

/// What `next-meeting-notes.json` holds: the notes and the event they are for.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NextNotes {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    event: Option<NotesEvent>,
    notes: Vec<String>,
}

/// `next-meeting-notes.json` as written now, or in its older form of the notes alone.
#[derive(Deserialize)]
#[serde(untagged)]
enum NextNotesFile {
    WithEvent(NextNotes),
    NotesOnly(Vec<String>),
}

/// Splits the waiting notes for a meeting starting at `now_ms` into (taken, the calendar event
/// the meeting is named after, left waiting). Notes wait while their event is more than
/// [`EARLY_MS`] away, so an earlier call does not take them; otherwise the meeting takes them,
/// including notes for an event that passed unrecorded. The meeting is named after their event
/// when it records from [`EARLY_MS`] before that event until its end.
fn split_notes_at_start(
    next: NextNotes,
    now_ms: i64,
) -> (NextNotes, Option<NotesEvent>, NextNotes) {
    let now = now_ms as f64;
    let early = EARLY_MS as f64;
    match &next.event {
        Some(event) if now < event.start_ms - early => (NextNotes::default(), None, next),
        _ => {
            let named = next.event.clone().filter(|event| now <= event.end_ms);
            (next, named, NextNotes::default())
        }
    }
}

/// `next` with the note `text`, written at `now_ms` for `event` (the event the page shows). The
/// notes move to `event`, unless they already wait for another event not over yet.
fn with_note(mut next: NextNotes, text: &str, event: Option<NotesEvent>, now_ms: i64) -> NextNotes {
    let their_own = next
        .event
        .as_ref()
        .is_some_and(|own| !next.notes.is_empty() && own.end_ms > now_ms as f64);
    next.notes.push(text.to_owned());
    if event.is_some() && !their_own {
        next.event = event;
    }
    next
}

/// `event` at the times the calendar has for it now, in case it was rescheduled: the occurrence
/// of the same event identifier nearest the one the notes were written for.
fn as_rescheduled(event: NotesEvent, now_ms: i64) -> NotesEvent {
    let Some((identifier, _)) = event.id.rsplit_once('@') else {
        return event;
    };
    let found = crate::calendar::known_events(now_ms - EARLY_MS, now_ms + 7 * 86_400_000);
    nearest_occurrence(
        event.clone(),
        identifier,
        found
            .iter()
            .map(|e| (e.id.as_str(), e.title.as_str(), e.start_ms, e.end_ms)),
    )
    .unwrap_or(event)
}

/// The occurrence of `identifier` among `events` (id, title, start, end) whose start is nearest
/// `event`'s.
fn nearest_occurrence<'a>(
    event: NotesEvent,
    identifier: &str,
    events: impl Iterator<Item = (&'a str, &'a str, i64, i64)>,
) -> Option<NotesEvent> {
    events
        .filter(|(id, ..)| {
            id.rsplit_once('@')
                .is_some_and(|(own, _)| own == identifier)
        })
        .min_by(|a, b| {
            let away = |start: i64| (start as f64 - event.start_ms).abs();
            away(a.2).total_cmp(&away(b.2))
        })
        .map(|(id, title, start, end)| NotesEvent {
            id: id.to_owned(),
            title: title.trim().to_owned(),
            start_ms: start as f64,
            end_ms: end as f64,
        })
}

/// How the last recording went, in plain lines.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct MeetingResult {
    pub stamp: String,
    pub kept: bool,
    pub lines: Vec<String>,
}

impl Meetings {
    /// Downloads the speech-detection model for `utter models pull`, one download at a time.
    pub(crate) fn pull_speech_detection(
        &self,
        report: &mut dyn FnMut(u64, u64),
        cancel: &AtomicBool,
    ) -> Result<(), DownloadFailed> {
        if self.downloading.swap(true, Ordering::SeqCst) {
            return Err(DownloadFailed::Busy);
        }
        let result = vad::download(&self.models, report, cancel)
            .map(drop)
            .map_err(DownloadFailed::Model);
        self.downloading.store(false, Ordering::SeqCst);
        result
    }

    /// Downloads the speaker-separation model for `utter models pull`, one download at a time.
    pub(crate) fn pull_speaker_separation(
        &self,
        report: &mut dyn FnMut(u64, u64),
        cancel: &AtomicBool,
    ) -> Result<(), DownloadFailed> {
        if self.downloading.swap(true, Ordering::SeqCst) {
            return Err(DownloadFailed::Busy);
        }
        let result =
            diarizer::download(&self.models, report, cancel).map_err(DownloadFailed::Model);
        self.downloading.store(false, Ordering::SeqCst);
        result
    }

    pub fn new(data_dir: &Path, models: &Path) -> Self {
        let dir = data_dir.join("meetings");
        settle_left_over(&dir);
        Self {
            dir,
            models: models.to_owned(),
            active: Mutex::new(None),
            last: Mutex::new(None),
            downloading: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            app: std::sync::OnceLock::new(),
            live: Arc::new(Hub::default()),
            mic_holds: Arc::new(MicHolds::default()),
            call_mic_warning: Mutex::new(None),
            screen_talk: Mutex::new(None),
            sleep_notice: Mutex::new(None),
            asking: crate::meeting_keep::Asking::default(),
            deleting: crate::meeting_delete::Deleting::default(),
        }
    }

    /// Called as the computer goes to sleep: a recording meeting is stopped and kept, and its
    /// write-up runs after the wake (as does one already under way); a notice is shown at the
    /// wake. Stop runs on its own thread and is waited for up to `SLEEP_STOP_WAIT`, since the OS
    /// gives the app only seconds.
    pub fn sleeping(self: &Arc<Self>) {
        if lock(&self.active).is_none() {
            if crate::meeting_transcript::any_transcribing() {
                *lock(&self.sleep_notice) = Some(WRITE_UP_SLEPT.into());
            }
            return;
        }
        tracing::info!(
            "the computer is going to sleep mid-meeting; the recording is stopped and kept"
        );
        // What the meeting paused stays paused; resuming it at sleep would surprise the person at
        // the wake.
        if let Some(active) = lock(&self.active).as_mut() {
            active.paused = None;
        }
        if let Some(calls) = self.calls() {
            calls.sleeping();
        }
        let (done, stopped) = std::sync::mpsc::channel();
        let meetings = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("utter-sleep-stop".into())
            .spawn(move || {
                // Written up without asking Keep or Discard: nobody is there to answer.
                let said = match meetings.stop_and(AfterStop::WriteUp) {
                    Ok(_) => Some(STOPPED_FOR_SLEEP.to_owned()),
                    // Stopped meanwhile by the person: no notice.
                    Err(_) => None,
                };
                *lock(&meetings.sleep_notice) = said;
                let _ = done.send(());
            });
        match spawned {
            Ok(_) => {
                if stopped.recv_timeout(SLEEP_STOP_WAIT).is_err() {
                    tracing::warn!("the meeting was still stopping as the computer went to sleep");
                }
            }
            Err(error) => tracing::error!(%error, "no thread to stop the meeting before sleep"),
        }
    }

    /// The call detector, once the app keeps it.
    fn calls(&self) -> Option<Arc<Calls>> {
        let calls = tauri::Manager::try_state::<Arc<Calls>>(self.app.get()?)?;
        Some(Arc::clone(&calls))
    }

    /// Called as the computer wakes: shows once what its sleep did to a meeting.
    pub fn woke(&self) {
        if let Some(calls) = self.calls() {
            calls.woke();
        }
        let Some(detail) = lock(&self.sleep_notice).take() else {
            return;
        };
        if let Some(app) = self.app.get() {
            crate::banner::show(
                app,
                crate::banner::Words {
                    headline: "This computer slept".into(),
                    detail,
                    opens: None,
                },
            );
        }
    }

    /// The live hub `meeting.live` follows.
    pub fn live_hub(&self) -> &Hub {
        &self.live
    }

    /// Current warnings about the recording; empty when nothing records.
    pub fn warnings(&self) -> Vec<String> {
        let Some(mut warnings) = lock(&self.active)
            .as_ref()
            .map(|active| active.recorder.warnings())
        else {
            return Vec::new();
        };
        warnings.extend(lock(&self.call_mic_warning).clone());
        warnings
    }

    /// The holds that keep your side out of the recording.
    pub fn mic_holds(&self) -> &Arc<MicHolds> {
        &self.mic_holds
    }

    /// A reading of the call window for the recording that started at `since` (host clock),
    /// taken `at` seconds after Record; `None` when the window could not be read.
    pub fn screen_reading(&self, since: f64, at: f64, reading: Option<CallReading>) {
        let mut talk = lock(&self.screen_talk);
        if talk.as_ref().is_none_or(|(s, _, _)| *s != since) {
            *talk = Some((since, ScreenTalk::default(), LiveNames::default()));
        }
        if let Some((_, talk, names)) = talk.as_mut() {
            talk.push(
                at,
                reading
                    .as_ref()
                    .and_then(CallReading::far_speaker)
                    .as_deref(),
            );
            names.push(at, reading);
        }
    }

    /// Who the call window showed saying a far-side live line from `start` to `end` seconds
    /// after Record, when it clearly showed one person; `None` for "Them".
    pub fn live_name(&self, start: f64, end: f64) -> Option<String> {
        lock(&self.screen_talk)
            .as_ref()
            .and_then(|(_, _, names)| names.name_for(start, end))
    }

    /// Where a far-side live line whose words start at `words` (seconds after Record) is cut
    /// into one piece per person the call window showed: each piece's first word.
    pub fn live_turns(&self, words: &[f64]) -> Vec<usize> {
        lock(&self.screen_talk)
            .as_ref()
            .map_or_else(|| vec![0], |(_, _, names)| names.turns(words))
    }

    /// Sets why your mute state in the call cannot be tracked, or clears it with `None`.
    pub fn set_call_mic_warning(&self, warning: Option<String>) {
        *lock(&self.call_mic_warning) = warning;
    }

    /// Adds a line to the recording meeting's notes (`meeting.note`). With none recording, keeps
    /// it for the next meeting, moving the waiting notes to `event` (the event the Meeting page
    /// shows) unless they wait for another event not over yet.
    pub(crate) fn note(&self, text: &str, event: Option<NotesEvent>) -> Result<(), String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("The note is empty.".into());
        }
        // The lock is held across the file's read and write, so a meeting starting in between
        // cannot take the notes and then find them written back.
        let active = lock(&self.active);
        match active.as_ref().map(|active| active.record.id.clone()) {
            Some(id) => self.live.publish(
                &id,
                LiveEvent::Note {
                    text: text.to_owned(),
                    at: None,
                },
            ),
            None => {
                let next = with_note(self.next_notes(), text, event, crate::history::now_ms());
                self.keep_next_notes(&next)?;
            }
        }
        Ok(())
    }

    /// Adds a line to the notes of the meeting `id`, typed on its live view
    /// (`meeting.note_for`). Accepted while it records and is written up; refused once its
    /// write-up has ended, so it is never filed with another meeting.
    pub(crate) fn note_for(&self, id: &str, text: &str) -> Result<(), String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("The note is empty.".into());
        }
        let _active = lock(&self.active);
        if !self.live.take_note(id, text.to_owned()) {
            return Err(
                "This meeting's write-up is done, so its notes are closed; a note written now \
                 waits for the next meeting."
                    .into(),
            );
        }
        Ok(())
    }

    /// Removes the last note kept for the next meeting (`meeting.note_undo`) and returns the rest.
    pub(crate) fn note_undo(&self) -> Result<Vec<String>, String> {
        let active = lock(&self.active);
        if active.is_some() {
            return Err("A meeting is recording; its notes stay with it.".into());
        }
        let mut next = self.next_notes();
        if next.notes.pop().is_none() {
            return Err("No note is waiting for the next meeting.".into());
        }
        self.keep_next_notes(&next)?;
        Ok(next.notes)
    }

    /// The notes written before a call, in order, and their event; empty when the file is
    /// missing or unreadable.
    fn next_notes(&self) -> NextNotes {
        let file = std::fs::read_to_string(self.dir.join(NEXT_NOTES))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok());
        match file {
            Some(NextNotesFile::WithEvent(next)) => next,
            Some(NextNotesFile::NotesOnly(notes)) => NextNotes { event: None, notes },
            None => NextNotes::default(),
        }
    }

    /// Saves `next` for the next meeting; with no notes, removes the file (and its event).
    fn keep_next_notes(&self, next: &NextNotes) -> Result<(), String> {
        let path = self.dir.join(NEXT_NOTES);
        if next.notes.is_empty() {
            return match std::fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    Err(format!("The notes were not saved: {error}"))
                }
                _ => Ok(()),
            };
        }
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let text = serde_json::to_string_pretty(next).map_err(|e| e.to_string())?;
        write_whole(&path, &text).map_err(|e| format!("The notes were not saved: {e}"))
    }

    /// The meeting `id` was discarded: the notes it took from before the call, and any typed
    /// during it, wait for the next meeting again, for `event`. True when there were any.
    fn put_notes_back(&self, id: &str, event: Option<NotesEvent>) -> bool {
        let Some(notes) = self.live.kept(id).and_then(|kept| kept.notes) else {
            return false;
        };
        let _active = lock(&self.active);
        let mut next = self.next_notes();
        let mut back: Vec<String> = notes.lines().map(str::to_owned).collect();
        back.append(&mut next.notes);
        next.notes = back;
        if next.event.is_none() {
            next.event = event;
        }
        match self.keep_next_notes(&next) {
            Ok(()) => true,
            Err(error) => {
                tracing::error!(%error, "a discarded meeting's notes were not put back");
                false
            }
        }
    }

    /// Discards the stopped meeting `asked` (Discard on the overlay): its files go to the Trash
    /// by `trash`, and its notes wait for the next meeting again. An error, with the meeting
    /// left whole, when its record could not be moved or it is being written up.
    pub(crate) fn discard(
        &self,
        asked: &crate::meeting_keep::Asked,
        trash: impl Fn(&Path) -> Result<(), String>,
    ) -> Result<(), String> {
        let id = &asked.id;
        let stayed = crate::meeting_transcript::unless_written_up(
            id,
            crate::meeting_delete::BEING_WRITTEN_UP,
            || crate::meeting_delete::to_trash(&self.dir, id, trash),
        )?;
        let mut lines = vec![format!(
            "Discarded: moved to the {}.",
            utter_platform::trash::NAME
        )];
        if !stayed.is_empty() {
            lines.push(format!(
                "{} stayed in the meetings folder.",
                stayed.join(" and ")
            ));
        }
        if self.put_notes_back(id, asked.notes_event.clone()) {
            lines.push("Its notes wait for the next meeting.".into());
        }
        self.live.publish(
            id,
            LiveEvent::Failed {
                reason: lines.join(" "),
            },
        );
        self.live.written_up(id);
        tracing::info!(meeting = %id, "meeting discarded");
        *lock(&self.last) = Some(MeetingResult {
            stamp: id.clone(),
            kept: false,
            lines,
        });
        Ok(())
    }

    /// Writes the live lines and notes into the record of the meeting `id`, while it records.
    pub(crate) fn save_live(&self, id: &str, kept: &LiveRecordData) {
        let mut active = lock(&self.active);
        let Some(active) = active.as_mut().filter(|a| a.record.id == id) else {
            return;
        };
        copy_live_into(&mut active.record, kept);
        write_record(&self.dir, &active.record);
    }

    /// Gives the app handle used to transcribe a kept meeting after Stop.
    pub fn transcribe_with(&self, app: tauri::AppHandle) {
        let _ = self.app.set(app);
    }

    /// Where the meetings are kept.
    pub fn folder(&self) -> &Path {
        &self.dir
    }

    /// Where the models are kept.
    pub fn models(&self) -> &Path {
        &self.models
    }

    /// The recording meeting: title, seconds so far and each side's level; `None` when none
    /// records.
    pub fn live(&self) -> Option<RecordingPanel> {
        lock(&self.active).as_ref().map(|active| RecordingPanel {
            title: active.record.title.clone(),
            seconds: active.recorder.elapsed(),
            you: active.recorder.levels().you(),
            them: active.recorder.levels().them(),
        })
    }

    /// The recorded meetings, newest first, read from their records on this thread. The one
    /// recording now is left out (the window shows it as its Now row), and so are those deleted
    /// and not in the Trash yet.
    pub fn rows(&self) -> Vec<MeetingRow> {
        let recording = lock(&self.active).as_ref().map(|a| a.record.id.clone());
        // Asked before the files are read: one moved to the Trash meanwhile is in neither.
        let deleted = self.deleting.ids();
        let mut rows = read_rows(&self.dir);
        rows.retain(|row| {
            recording.as_deref() != Some(row.id.as_str()) && !deleted.contains(&row.id)
        });
        rows.sort_by(|a, b| b.started_ms.total_cmp(&a.started_ms));
        // A folder id no folder has (one deleted by hand in the file) shows as no folder.
        let book = self
            .app
            .get()
            .and_then(|app| {
                tauri::Manager::state::<Arc<crate::folders::Folders>>(app)
                    .read()
                    .ok()
            })
            .unwrap_or_default();
        for row in &mut rows {
            row.folder_name = row
                .folder
                .as_deref()
                .and_then(|id| book.by_id(id))
                .map(|folder| folder.name.clone());
            if row.folder_name.is_none() {
                row.folder = None;
            }
        }
        rows
    }

    /// When the meeting recording now started, on the host clock; `None` when none records.
    pub fn recording_since(&self) -> Option<f64> {
        lock(&self.active)
            .as_ref()
            .map(|active| active.recorder.started_at())
    }

    /// The id of the meeting recording now; `None` when none records.
    pub fn recording_id(&self) -> Option<String> {
        lock(&self.active).as_ref().map(|a| a.record.id.clone())
    }

    /// Whether the meeting `id` is recording now, or one is stopping and its record not yet written.
    pub fn records_or_stops(&self, id: &str) -> bool {
        self.recording_id().as_deref() == Some(id) || self.stopping.load(Ordering::SeqCst)
    }

    /// Whether a meeting is recording; cheap, unlike [`Self::status`], which checks the
    /// speech-detection model's file.
    pub fn is_recording(&self) -> bool {
        lock(&self.active).is_some()
    }

    pub fn status(&self) -> MeetingStatus {
        let next = self.next_notes();
        MeetingStatus {
            recording_seconds: lock(&self.active).as_ref().map(|a| a.recorder.elapsed()),
            speech_detection_installed: vad::is_installed(&self.models),
            speaker_separation_installed: diarizer::is_installed(&self.models),
            last: lock(&self.last).clone().map(|last| self.as_now(last)),
            folder: self.dir.display().to_string(),
            call: None,
            next_notes: next.notes,
            next_notes_for: next.event,
        }
    }

    /// The last recording's lines plus where its transcript stands now (read from its record,
    /// since the lines are written at Stop and the transcript continues after).
    fn as_now(&self, mut last: MeetingResult) -> MeetingResult {
        if last.kept
            && let Ok(record) = crate::meeting_transcript::read_record(&self.dir, &last.stamp)
            && let Some(line) = transcript_line(&record)
        {
            last.lines.push(line);
        }
        last
    }

    /// Starts recording, filed under the call app `app_name` when there is one, and named
    /// `title` when one is given; the calendar event it is recorded in names it otherwise.
    pub(crate) fn start(
        &self,
        app_name: Option<String>,
        title: Option<String>,
    ) -> Result<(), Refused> {
        let mut active = lock(&self.active);
        if active.is_some() {
            return Err(Refused::plain("A meeting is already recording."));
        }
        if self.stopping.load(Ordering::SeqCst) {
            return Err(Refused::for_now("The last meeting is still stopping."));
        }
        std::fs::create_dir_all(&self.dir)
            .map_err(|error| Refused::for_now(format!("Its folder could not be made: {error}.")))?;
        let now = crate::history::now_ms() / 1000;
        let stamp = meeting_stamp(now, &crate::new_uuid()[..4]);
        let mut record = MeetingRecord::new_call(stamp.clone(), now);
        if let Some(name) = app_name {
            record.title = placeholder_title(Source::Call, Some(&name), None);
            record.app_name = Some(name);
        }
        // The notes from before the call that belong to this meeting, and the calendar event they
        // were written for (at its current times).
        let mut next = self.next_notes();
        next.event = next.event.map(|event| as_rescheduled(event, now * 1000));
        let (taken, named, waiting) = split_notes_at_start(next, now * 1000);
        if let Some(event) = &named
            && !event.title.is_empty()
        {
            // The calendar title was chosen by the person, so the write-up keeps it.
            record.title.clone_from(&event.title);
            record.title_is_placeholder = false;
        }
        if let Some(title) = title.map(|title| title.trim().to_owned())
            && !title.is_empty()
        {
            record.title = title;
            record.title_is_placeholder = false;
        }
        record.mic_file_name = Some(stamp::mic_file_name(&stamp));
        record.system_file_name = Some(stamp::system_file_name(&stamp));
        let (live, audio) = std::sync::mpsc::sync_channel(meeting_live::AUDIO_QUEUE_LEN);
        let echo: Option<Box<dyn EchoCancel>> = match EchoCanceller::new() {
            Ok(aec) => Some(Box::new(Aec(aec))),
            Err(error) => {
                tracing::error!(%error, "AEC3 could not start; the mic half is the raw microphone");
                None
            }
        };
        let settings = self
            .app
            .get()
            .map(|app| tauri::Manager::state::<Arc<SettingsStore>>(app).get())
            .unwrap_or_default();
        let recorder = MeetingRecorder::start(RecorderOptions {
            mic_file: self.dir.join(stamp::mic_file_name(&stamp)),
            system_file: self.dir.join(stamp::system_file_name(&stamp)),
            echo,
            live: self.app.get().is_some().then_some(live),
            microphone: settings.microphone(),
            mic_holds: Some(Arc::clone(&self.mic_holds)),
        })
        .map_err(|error| {
            tracing::error!(%error, "the meeting did not start");
            Refused::from(error)
        })?;
        // The calendar event it is recorded in, looked up once the recording runs: the invitees, to
        // name its speakers, and its title for a meeting with no name of its own.
        if let Some(event) =
            crate::calendar::recorded_in(now * 1000, named.as_ref().map(|e| e.id.as_str()))
        {
            if let Some(title) = event_title(&record, &event) {
                record.title = title;
                record.title_is_placeholder = false;
            }
            record.invited = event.invited;
            record.calendar_series = Some(event.series).filter(|s| !s.is_empty());
        }
        // The same call recorded again after Utter restarted: joined into its meeting at Stop.
        let continues = crate::meeting_continue::continued_by(
            &self.dir,
            &stamp,
            record.app_name.as_deref(),
            record.calendar_series.as_deref(),
            now,
        )
        .map(|earlier| earlier.id);
        if let Some(earlier) = &continues {
            tracing::info!(%stamp, %earlier, "this call continues the meeting a quit kept");
        }
        // A meeting in a series a folder takes in goes into that folder from the start.
        record.folder = self
            .app
            .get()
            .and_then(|app| crate::folders::at_start(app, record.calendar_series.as_deref()));
        write_record(&self.dir, &record);
        tracing::info!(%stamp, invited = record.invited.len(), "meeting recording started");
        if let Err(error) = self.keep_next_notes(&waiting) {
            tracing::warn!(%error, "the notes from before the call were not cleared");
        }
        self.live.begin(
            &stamp,
            &record.title,
            record.app_name.as_deref(),
            crate::answers::local_time(now * 1000),
            taken.notes,
            std::time::Duration::from_secs_f64(recorder.elapsed()),
        );
        let reader = self.app.get().and_then(|app| {
            meeting_live::spawn(
                app.clone(),
                Arc::clone(&self.live),
                stamp.clone(),
                audio,
                record.invited.clone(),
            )
            .inspect_err(|error| tracing::warn!(%error, "no thread for the live transcript"))
            .ok()
        });
        // Told while `active` is locked, so the windows hear starts and stops in their order.
        self.tell_recording(Some(recorder.elapsed()));
        *active = Some(ActiveMeeting {
            recorder,
            record,
            reader,
            notes_event: taken.event,
            _awake: utter_platform::awake::keep_awake_anywhere("Recording a meeting"),
            paused: pause_what_plays(),
            continues,
        });
        Ok(())
    }

    /// Tells the windows a meeting records, for `seconds` so far, or none does.
    fn tell_recording(&self, seconds: Option<f64>) {
        use tauri_specta::Event;
        if let Some(app) = self.app.get()
            && let Err(error) = (MeetingRecording { seconds }).emit(app)
        {
            tracing::warn!(%error, "the windows were not told of the recording");
        }
    }

    /// At quit: a meeting still recording is stopped and kept with its record finished, but not
    /// transcribed; one already stopping is waited for, up to `QUIT_STOP_WAIT`.
    pub fn close(&self) {
        if lock(&self.active).is_some() {
            tracing::info!("Utter is quitting mid-meeting; the recording is stopped and kept");
            let _ = self.stop_and(AfterStop::Keep);
            return;
        }
        // A Stop just before the quit is still saving the recording's end, its live lines and notes.
        let until = std::time::Instant::now() + QUIT_STOP_WAIT;
        while self.stopping.load(Ordering::SeqCst) {
            if std::time::Instant::now() >= until {
                tracing::warn!("Utter quit while the meeting was still stopping");
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Stops the recording, finishes its record, and transcribes it on its own thread; a short or
    /// silent one first asks Keep or Discard on the overlay (`meeting_keep`).
    pub(crate) fn stop(&self) -> Result<MeetingResult, String> {
        self.stop_and(AfterStop::Ask)
    }

    /// The stopped meeting waiting for Keep or Discard.
    pub(crate) fn asking(&self) -> &crate::meeting_keep::Asking {
        &self.asking
    }

    /// The meetings deleted and not in the Trash yet.
    pub(crate) fn deleting(&self) -> &crate::meeting_delete::Deleting {
        &self.deleting
    }

    /// Stops the recording and finishes its record, then does `after` with it.
    fn stop_and(&self, after: AfterStop) -> Result<MeetingResult, String> {
        let taken = {
            let mut active = lock(&self.active);
            let taken = active.take();
            if taken.is_some() {
                self.stopping.store(true, Ordering::SeqCst);
                self.tell_recording(None);
            }
            taken
        };
        let Some(ActiveMeeting {
            recorder,
            mut record,
            reader,
            notes_event,
            _awake,
            paused,
            continues,
        }) = taken
        else {
            return Err("No meeting is recording.".into());
        };
        let seconds = recorder.elapsed();
        let recorder_since = recorder.started_at();
        let summary = recorder.stop();
        play_again(paused);
        // The recorder closed the live audio channel, so the reader ends each side's last line.
        if let Some(reader) = reader
            && reader.join().is_err()
        {
            tracing::error!("the live transcript thread panicked");
        }
        if let Some(kept) = self.live.kept(&record.id) {
            copy_live_into(&mut record, &kept);
        }
        let mut id = record.id.clone();
        self.live.publish(
            &id,
            LiveEvent::Stopped {
                seconds: summary.as_ref().map_or(seconds, |s| s.seconds),
            },
        );
        let Some(summary) = summary else {
            // Mark the record failed rather than leave it "recording".
            record.status = Status::Failed;
            record.failure = Some(STOP_FAILED.into());
            write_record(&self.dir, &record);
            self.stopping.store(false, Ordering::SeqCst);
            self.live.publish(
                &id,
                LiveEvent::Failed {
                    reason: STOP_FAILED.into(),
                },
            );
            return Err(STOP_FAILED.into());
        };
        let screen = lock(&self.screen_talk)
            .take()
            .filter(|(since, _, _)| *since == recorder_since)
            .map(|(_, talk, _)| talk.finish())
            .filter(|spans| !spans.is_empty());
        if let Some(spans) = &screen {
            tracing::info!(
                spans = spans.len(),
                "who the call window showed talking, kept"
            );
        }
        record.screen_talk = screen;
        let mut result = self.finish(&mut record, &summary);
        // A part joined to its meeting is never asked about on its own: Discard would delete it all.
        let mut joined_to_earlier = false;
        // Nor is it joined to a meeting deleted since: it would go to the Trash with it.
        let continues = continues.filter(|earlier| !self.deleting.ids().contains(earlier));
        if let Some(earlier) = continues {
            match crate::meeting_continue::join(&self.dir, &earlier, record.clone(), &summary.log) {
                Ok(joined) => {
                    self.live.joined(&id, &joined);
                    let joined = joined.record;
                    result.lines.push(format!(
                        "Joined to the meeting it continues ({}), recorded before Utter restarted.",
                        joined.id
                    ));
                    result.stamp.clone_from(&joined.id);
                    id.clone_from(&joined.id);
                    record = joined;
                    joined_to_earlier = true;
                }
                Err(why) => {
                    tracing::warn!(why, %earlier, "the call was not joined to the meeting it continues");
                }
            }
        }
        // Its notes are saved with its record, so another meeting may take the hub.
        self.stopping.store(false, Ordering::SeqCst);
        if after != AfterStop::Keep
            && let Some(app) = self.app.get()
        {
            record.status = Status::Transcribing;
            record.failure = None;
            write_record(&self.dir, &record);
            // Stored without the transcript line, which `status` reads fresh from the record.
            *lock(&self.last) = Some(result.clone());
            result.lines.extend(transcript_line(&record));
            // Its write-up waits for Keep while the overlay asks.
            self.live.publish(&id, LiveEvent::Transcribing);
            match after {
                AfterStop::Ask if !joined_to_earlier => crate::meeting_keep::write_up_or_ask(
                    app.clone(),
                    record.id.clone(),
                    summary.seconds,
                    notes_event,
                ),
                _ => crate::meeting_transcript::spawn(app.clone(), record.id.clone()),
            }
            return Ok(result);
        }
        let reason = record
            .failure
            .clone()
            .unwrap_or_else(|| result.lines.join(" "));
        self.live.publish(&id, LiveEvent::Failed { reason });
        *lock(&self.last) = Some(result.clone());
        Ok(result)
    }

    /// Finishes the record. Speech detection is left to after Stop returns, so Stop returns as
    /// soon as the recorder has stopped.
    fn finish(&self, record: &mut MeetingRecord, summary: &RecordingSummary) -> MeetingResult {
        let stamp = record.id.clone();
        record.ended_at = Some(record.started_at + summary.seconds.round() as i64);
        record.duration_seconds = Some(summary.seconds);
        record.status = Status::Failed;
        record.failure = Some(not_transcribed(&record.id));
        record.stages = vec![summary.log.echo_run()];
        record.capture_gaps = summary.log.gaps();
        record.capture_start_offset = summary.log.start_offset();
        if !summary.system_kept {
            record.system_file_name = None;
        }
        write_record(&self.dir, record);

        let mut lines = vec![
            format!(
                "Recorded {}: your side {:.1} s, the far side {:.1} s.",
                format_timestamp(summary.seconds),
                summary.mic_seconds,
                summary.system_seconds
            ),
            echo_line(
                summary.echo,
                summary.echo_cut_db,
                summary.log.echo_cancelling,
            ),
        ];
        if let Some(level) = summary.mic_level {
            lines.push(mic_level_line(level));
        }
        if let Some((seconds, most)) = summary.mic_boost {
            lines.push(format!(
                "The call turned your microphone down, so your side was turned up for {} (by up \
                 to {most:.0} dB).",
                format_timestamp(seconds)
            ));
        }
        lines.extend(summary.log.gaps().iter().map(|g| g.text()));
        if let Some(note) = &record.stages[0].note {
            lines.push(format!("Echo cancelling: {note}."));
        }
        MeetingResult {
            stamp,
            kept: true,
            lines,
        }
    }
}

/// An open dictation microphone. Your side of a meeting recording now, or starting before it
/// closes, is held out of the recording until `end` is called or this is dropped.
pub struct Dictating {
    mic_holds: Option<Arc<MicHolds>>,
}

impl Dictating {
    pub fn start(app: &tauri::AppHandle) -> Self {
        use tauri::Manager;
        let holds = Arc::clone(&app.state::<Arc<Meetings>>().mic_holds);
        holds.dictation(true);
        Self {
            mic_holds: Some(holds),
        }
    }

    /// The dictation microphone closed.
    pub fn end(&mut self) {
        if let Some(holds) = self.mic_holds.take() {
            holds.dictation(false);
        }
    }
}

impl Drop for Dictating {
    fn drop(&mut self) {
        self.end();
    }
}

/// Copies the live lines, their model and the notes into `record`.
fn copy_live_into(record: &mut MeetingRecord, kept: &LiveRecordData) {
    record.live_turns.clone_from(&kept.turns);
    record.live_model_id.clone_from(&kept.model_id);
    record.notes.clone_from(&kept.notes);
    record.note_lines.clone_from(&kept.note_lines);
}

/// AEC3 as the recorder's canceller.
struct Aec(EchoCanceller);

impl EchoCancel for Aec {
    fn frame_samples(&self) -> usize {
        self.0.frame_samples()
    }

    fn render(&mut self, frame: &[i16]) -> Result<(), String> {
        self.0
            .analyze_render(frame)
            .map_err(|e: AecError| e.to_string())
    }

    fn capture(&mut self, frame: &mut [i16]) -> Result<(), String> {
        self.0.process_capture(frame).map_err(|e| e.to_string())
    }

    fn stats(&mut self) -> EchoStats {
        let s = self.0.stats();
        EchoStats {
            delay_ms: s.delay_ms,
            delay_median_ms: s.delay_median_ms,
            erl: s.erl,
            erle: s.erle,
            divergent_filter_fraction: s.divergent_filter_fraction,
            handed_over_s: s.handed_over_s,
        }
    }
}

fn echo_line(stats: Option<EchoStats>, cut: Option<f64>, cancelling: bool) -> String {
    if !cancelling {
        return "Echo cancelling was off: your side is the raw microphone.".into();
    }
    let number = |v: Option<f64>, unit: &str| {
        v.map_or_else(|| "none".to_owned(), |v| format!("{v:.1} {unit}"))
    };
    let stats = stats.unwrap_or_default();
    format!(
        "AEC3: delay {}, ERLE {}, ERL {}; your side taken down {} while the far side played.",
        stats
            .delay_ms
            .map_or_else(|| "none".to_owned(), |d| format!("{d} ms")),
        number(stats.erle, "dB"),
        number(stats.erl, "dB"),
        number(cut, "dB"),
    )
}

fn mic_level_line(level: MicLevel) -> String {
    match level.voice_db {
        Some(voice) => format!(
            "Your microphone before echo cancelling: voice {voice:.0} dB with the far side \
             silent, quiet between words {:.0} dB.",
            level.noise_db
        ),
        None => format!(
            "Your microphone before echo cancelling: quiet between words {:.0} dB; the far side \
             was heard throughout, so your voice was not measured on its own.",
            level.noise_db
        ),
    }
}

/// Where a kept meeting's transcript stands, as its record says.
fn transcript_line(record: &MeetingRecord) -> Option<String> {
    match record.status {
        Status::Recording => None,
        Status::Transcribing => Some(format!(
            "Transcribing now; `utter meeting show {}` shows it when done.",
            record.id
        )),
        Status::Done => Some(format!(
            "Transcribed; `utter meeting show {}` shows it.",
            record.id
        )),
        Status::Failed => record.failure.clone(),
    }
}

/// The calendar event's title for a meeting with only a placeholder title, when the event has
/// other invitees (so a block such as "Focus time" does not name a call).
fn event_title(record: &MeetingRecord, event: &crate::calendar::RecordedIn) -> Option<String> {
    (record.title_is_placeholder && !event.title.is_empty() && !event.invited.is_empty())
        .then(|| event.title.clone())
}

/// At launch, before any meeting can start: marks failed (with why) each record a quit, crash or
/// panic left recording or transcribing, so it can be transcribed again; one left writing its
/// summary says it was not written. An unreadable record is set aside, and every meeting whose
/// audio has no readable record is rebuilt from the audio, unless it was deleted.
fn settle_left_over(dir: &Path) {
    crate::meeting_continue::settle(dir);
    crate::meeting_delete::settle(dir);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    for name in &names {
        let path = dir.join(name);
        // A write a crash cut short; the file it was to replace is still intact.
        if name.ends_with(WRITING_SUFFIX) {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        if !name.ends_with(stamp::RECORD_SUFFIX) {
            continue;
        }
        let Some(record) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| MeetingRecord::from_json(&text))
        else {
            // Kept for inspection, out of the way of the record rebuilt below.
            let aside = dir.join(format!("{name}.unreadable"));
            match std::fs::rename(&path, &aside) {
                Ok(()) => {
                    tracing::error!(file = %aside.display(), "a meeting record did not read; set aside")
                }
                Err(error) => {
                    tracing::error!(%error, file = %path.display(), "a meeting record did not read")
                }
            }
            continue;
        };
        let last_written = matches!(record.status, Status::Recording | Status::Transcribing)
            .then(|| last_written(dir, &record))
            .flatten();
        let settled = record.clone().settled(last_written);
        if settled != record {
            tracing::warn!(meeting = %record.id, "a meeting left unfinished is marked failed");
            // Rewrite its Markdown too, which still says it is being transcribed.
            crate::meeting_transcript::written(dir, &settled);
        }
    }
    for name in &names {
        let Some(stamp) = name
            .strip_prefix(stamp::MIC_PREFIX)
            .and_then(|name| name.strip_suffix(stamp::HALF_SUFFIX))
        else {
            continue;
        };
        if dir.join(stamp::record_file_name(stamp)).exists()
            || crate::meeting_delete::is_deleted(dir, stamp)
        {
            continue;
        }
        match rebuilt(dir, stamp) {
            Some(record) => {
                tracing::warn!(meeting = %record.id, "a meeting with no record is rebuilt from its audio");
                write_record(dir, &record);
            }
            None => tracing::error!(
                meeting = stamp,
                "a meeting's audio has no record and does not read"
            ),
        }
    }
}

/// When `record`'s audio was last written, in Unix seconds.
fn last_written(dir: &Path, record: &MeetingRecord) -> Option<i64> {
    [&record.mic_file_name, &record.system_file_name]
        .into_iter()
        .flatten()
        .filter_map(|name| std::fs::metadata(dir.join(name)).ok()?.modified().ok())
        .filter_map(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|since| i64::try_from(since.as_secs()).unwrap_or(i64::MAX))
        .max()
}

/// Rebuilds the meeting `stamp`'s record from its halves, when its mic half reads: a recovered
/// call, marked failed with why, so `utter meeting transcribe` can transcribe it.
fn rebuilt(dir: &Path, stamp: &str) -> Option<MeetingRecord> {
    let mic = stamp::mic_file_name(stamp);
    let reader = hound::WavReader::open(dir.join(&mic)).ok()?;
    let seconds = f64::from(reader.duration()) / f64::from(reader.spec().sample_rate.max(1));
    let started_at = stamp::date_from_stamp(stamp)?;
    let mut record = MeetingRecord::new_call(stamp.to_owned(), started_at);
    record.source = Source::Recovered;
    record.title = placeholder_title(Source::Recovered, None, None);
    record.status = Status::Failed;
    record.failure = Some(rebuilt_reason(stamp));
    record.mic_file_name = Some(mic);
    let system = stamp::system_file_name(stamp);
    record.system_file_name = dir.join(&system).exists().then_some(system);
    record.duration_seconds = Some(seconds);
    record.ended_at = Some(started_at + seconds.round() as i64);
    Some(record)
}

fn write_record(dir: &Path, record: &MeetingRecord) {
    let path = dir.join(stamp::record_file_name(&record.id));
    if let Err(error) = crate::folders::write_record(&path, record) {
        tracing::error!(%error, file = %path.display(), "meeting record not written");
    }
}

/// Writes `contents` to `path` atomically: to a synced temporary file beside it, then renamed
/// over it, so a crash or power cut mid-write leaves the previous version intact.
pub(crate) fn write_whole(path: &Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::AtomicU64;
    // A unique temporary name per write, since the record is written from several threads.
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let mut writing = path.as_os_str().to_owned();
    writing.push(format!(
        ".{}{WRITING_SUFFIX}",
        WRITES.fetch_add(1, Ordering::Relaxed)
    ));
    let writing = PathBuf::from(writing);
    let written = std::fs::File::create(&writing).and_then(|mut file| {
        file.write_all(contents.as_bytes())?;
        file.sync_all()
    });
    match written.and_then(|()| std::fs::rename(&writing, path)) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(&writing);
            Err(error)
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a meeting is recording, Silero VAD's state, the last recording's result and the call
/// detected now.
pub fn status(app: &AppHandle) -> MeetingStatus {
    let mut status = app.state::<Arc<Meetings>>().status();
    status.call = call_name(app);
    status
}

/// The call in progress, as call detection names it.
fn call_name(app: &AppHandle) -> Option<String> {
    app.state::<Arc<Calls>>().current().map(|call| call.name)
}

/// Why a meeting did not start, in a sentence, and what sees to it where one button does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub why: String,
    pub fix: Option<Fix>,
}

impl Refused {
    /// Nothing to press: `why` is all there is to say.
    fn plain(why: &str) -> Self {
        Self {
            why: why.to_owned(),
            fix: None,
        }
    }

    /// Asking again may do: the way is clear by then, or what was missing is back.
    fn for_now(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            fix: Some(Fix::TryAgain),
        }
    }

    fn microphone_off() -> Self {
        Self {
            why: "Microphone access is off.".into(),
            fix: Some(Fix::AllowMicrophone),
        }
    }
}

impl From<AudioError> for Refused {
    fn from(error: AudioError) -> Self {
        match error {
            AudioError::PermissionDenied => Self::microphone_off(),
            AudioError::NoDevice | AudioError::DeviceNotFound(_) => {
                Self::for_now("No microphone is connected.")
            }
            AudioError::Stream(_) | AudioError::SystemAudio(_) => {
                Self::for_now("The microphone did not start.")
            }
        }
    }
}

/// Starts recording a meeting (the microphone and this computer's sound), named `title` when
/// one is given. Every start goes through here, so one made during a call stops when the call
/// ends. With the microphone turned off for Utter it does not start: macOS would record your side
/// as silence and say nothing. Blocking.
pub fn start(app: &AppHandle, title: Option<String>) -> Result<MeetingStatus, Refused> {
    if permissions::status(PermissionKind::Microphone) == Permission::Denied {
        return Err(Refused::microphone_off());
    }
    let calls = app.state::<Arc<Calls>>();
    let call = calls.current();
    let name = call.as_ref().map(|call| call.name.clone());
    app.state::<Arc<Meetings>>().start(name, title)?;
    let call_over = calls.recording_started(call.as_ref());
    crate::overlay::withdraw_refusal(app);
    if call_over {
        tracing::info!("the call ended as its recording started");
        return stop(app).map_err(Refused::for_now);
    }
    Ok(status(app))
}

/// Stops the meeting recording and reports how it went. Blocking.
pub fn stop(app: &AppHandle) -> Result<MeetingStatus, String> {
    let meetings = app.state::<Arc<Meetings>>();
    meetings.stop()?;
    Ok(meetings.status())
}

/// One meeting as `utter meeting list` and the Meeting page list it.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct MeetingRow {
    pub id: String,
    pub title: String,
    pub title_is_placeholder: bool,
    /// `call`, `file` or `recovered`.
    pub source: String,
    pub app_name: Option<String>,
    pub app_bundle_id: Option<String>,
    /// Unix milliseconds.
    #[specta(type = specta_typescript::Number)]
    pub started_ms: f64,
    pub duration_seconds: Option<f64>,
    /// `recording`, `transcribing`, `done` or `failed`.
    pub status: String,
    /// How many of its action items are yours and not ticked yet.
    pub action_items: u32,
    pub speakers: u32,
    /// The summary's gist, the list's line under the title; `None` before a summary and in one
    /// written before the summary wrote gists.
    pub gist: Option<String>,
    /// The id of the folder it is filed in, as its record says.
    pub folder: Option<String>,
    /// That folder's name, when a folder has the id: `utter meeting list` and MCP show it.
    pub folder_name: Option<String>,
}

/// Every `*.meeting.json` in `folder` that reads as a record; others are skipped.
fn read_rows(folder: &Path) -> Vec<MeetingRow> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".meeting.json"))
        })
        .filter_map(|path| {
            let text = std::fs::read_to_string(&path).ok()?;
            let value: serde_json::Value = serde_json::from_str(&text).ok()?;
            meeting_row(&value)
        })
        .collect()
}

/// How many of a summary's saved action items are yours and not ticked: a plain line (from
/// before items had parts) has no owner, so it is not.
fn open_items(items: Option<&serde_json::Value>) -> u32 {
    let items = items
        .and_then(|v| v.as_array())
        .map_or(&[][..], Vec::as_slice);
    items
        .iter()
        .filter(|item| ActionItem::deserialize(*item).is_ok_and(|item| item.open_for_you()))
        .count() as u32
}

fn meeting_row(value: &serde_json::Value) -> Option<MeetingRow> {
    let text = |key: &str| value.get(key).and_then(|v| v.as_str()).map(str::to_owned);
    let started = utter_core::time::parse_iso8601(&text("startedAt")?)?;
    Some(MeetingRow {
        id: text("id")?,
        title: text("title").unwrap_or_default(),
        title_is_placeholder: value
            .get("titleIsPlaceholder")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        source: text("source").unwrap_or_else(|| "call".into()),
        app_name: text("appName"),
        app_bundle_id: text("appBundleID"),
        started_ms: (started * 1000) as f64,
        duration_seconds: value.get("durationSeconds").and_then(|v| v.as_f64()),
        status: text("status").unwrap_or_else(|| "failed".into()),
        action_items: open_items(value.get("summary").and_then(|s| s.get("actionItems"))),
        speakers: value
            .get("speakerCount")
            .and_then(|v| v.as_u64())
            .map_or(0, |n| n as u32),
        gist: value
            .get("summary")
            .and_then(|s| s.get("gist"))
            .and_then(|g| g.as_str())
            .map(str::trim)
            .filter(|g| !g.is_empty())
            .map(str::to_owned),
        folder: text("folder").filter(|f| !f.is_empty()),
        folder_name: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each reason a microphone does not open is said plainly, with the button that sees to it.
    #[test]
    fn a_refusal_names_its_reason_and_its_fix() {
        let refused = Refused::from(AudioError::PermissionDenied);
        assert_eq!(refused, Refused::microphone_off());
        assert_eq!(refused.fix, Some(Fix::AllowMicrophone));
        for (error, why) in [
            (AudioError::NoDevice, "No microphone is connected."),
            (
                AudioError::DeviceNotFound("x".into()),
                "No microphone is connected.",
            ),
            (
                AudioError::Stream("x".into()),
                "The microphone did not start.",
            ),
        ] {
            assert_eq!(Refused::from(error), Refused::for_now(why));
        }
    }

    /// The row's line under the title is the summary's gist, and nothing without one: never
    /// the first point.
    #[test]
    fn a_row_shows_the_summarys_gist_and_no_point_in_its_place() {
        let row = |summary: serde_json::Value| {
            meeting_row(&serde_json::json!({
                "id": "a", "startedAt": "2026-11-30T09:00:00Z", "summary": summary,
            }))
            .expect("a row")
            .gist
        };
        assert_eq!(
            row(
                serde_json::json!({"points": ["A side detail."], "actionItems": [],
                                   "gist": "Class A visit frequency stays the same"})
            ),
            Some("Class A visit frequency stays the same".into())
        );
        assert_eq!(
            row(serde_json::json!({"points": ["A side detail."], "actionItems": []})),
            None
        );
        assert_eq!(row(serde_json::Value::Null), None);
    }

    /// A row's task count is of your action items not ticked yet: not another's, not an old
    /// plain line (it has no owner), not a ticked one.
    #[test]
    fn a_rows_task_count_is_of_your_open_items() {
        let row = meeting_row(&serde_json::json!({
            "id": "a", "startedAt": "2026-11-30T09:00:00Z",
            "summary": {"points": ["A point."], "actionItems": [
                "You: An old plain task",
                {"text": "Send it", "owner": "You"},
                {"text": "Review it", "owner": "You", "done": true},
                {"text": "Book it", "owner": "Asha"},
                {"text": "Call them", "owner": "Speaker 1"},
                {"text": "Pay it"},
            ]},
        }))
        .expect("a row");
        assert_eq!(row.action_items, 1);
    }

    /// The reasons follow "Not transcribed: " and name the meeting in the command to run.
    #[test]
    fn a_reason_not_transcribed_names_its_meeting_once() {
        let id = "2026-10-20T09-00-00Z-AAAA";
        for why in [not_transcribed(id), rebuilt_reason(id)] {
            assert!(!why.starts_with("Not transcribed"), "{why}");
            assert!(
                why.contains(&format!("`utter meeting transcribe {id}`")),
                "{why}"
            );
        }
    }

    #[test]
    fn a_note_with_no_meeting_waits_for_the_next_one_and_can_be_taken_back() {
        let dir = std::env::temp_dir().join(format!("utter-next-notes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let meetings = Meetings::new(&dir, &dir.join("models"));
        assert_eq!(meetings.status().next_notes, Vec::<String>::new());
        meetings.note("agenda: pricing", None).expect("kept");
        meetings.note("  ask about the beta  ", None).expect("kept");
        assert_eq!(meetings.note(" ", None), Err("The note is empty.".into()));
        assert_eq!(
            meetings.status().next_notes,
            vec![
                "agenda: pricing".to_owned(),
                "ask about the beta".to_owned()
            ]
        );
        assert_eq!(meetings.note_undo(), Ok(vec!["agenda: pricing".to_owned()]));
        assert_eq!(meetings.note_undo(), Ok(Vec::new()));
        assert!(
            !meetings.folder().join(NEXT_NOTES).exists(),
            "none left, no file"
        );
        assert_eq!(
            meetings.note_undo(),
            Err("No note is waiting for the next meeting.".into())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn review(start_ms: f64) -> NotesEvent {
        NotesEvent {
            id: "E1@1".into(),
            title: "Design review".into(),
            start_ms,
            end_ms: start_ms + 1_800_000.0,
        }
    }

    #[test]
    fn notes_are_kept_for_the_calendar_event_shown_and_a_notes_only_file_still_reads() {
        let dir = std::env::temp_dir().join(format!("utter-notes-for-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let meetings = Meetings::new(&dir, &dir.join("models"));
        std::fs::create_dir_all(meetings.folder()).expect("meetings folder");
        // The older file form: the notes alone, for no event.
        std::fs::write(meetings.folder().join(NEXT_NOTES), r#"["agenda"]"#).expect("written");
        assert_eq!(meetings.status().next_notes, ["agenda".to_owned()]);
        assert_eq!(meetings.status().next_notes_for, None);
        // A note for the event shown takes the one waiting with it.
        meetings
            .note("ask about the beta", Some(review(1.0)))
            .expect("kept");
        let status = meetings.status();
        assert_eq!(status.next_notes, ["agenda", "ask about the beta"]);
        assert_eq!(status.next_notes_for, Some(review(1.0)));
        // One with no calendar leaves them with their event.
        meetings.note("pricing", None).expect("kept");
        assert_eq!(meetings.status().next_notes_for, Some(review(1.0)));
        // Taking every note back drops the event too.
        for _ in 0..3 {
            meetings.note_undo().expect("taken back");
        }
        assert_eq!(meetings.status().next_notes_for, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_meeting_takes_the_notes_for_its_event_and_leaves_those_for_a_later_one() {
        let minute = 60_000.0;
        let start = 1_800_000_000_000.0;
        let next = |event: Option<NotesEvent>| NextNotes {
            event,
            notes: vec!["agenda".into()],
        };
        let at = |minutes: f64| (start + minutes * minute) as i64;
        // An hour early: a call recorded then leaves them for their meeting.
        let (taken, named, left) = split_notes_at_start(next(Some(review(start))), at(-60.0));
        assert!(taken.notes.is_empty() && named.is_none());
        assert_eq!(left, next(Some(review(start))));
        // Ten minutes early, or during it: taken with their event, and the meeting named after
        // it.
        for minutes in [-10.0, 0.0, 29.0] {
            let (taken, named, left) = split_notes_at_start(next(Some(review(start))), at(minutes));
            assert_eq!(taken, next(Some(review(start))));
            assert_eq!(named.map(|e| e.title).as_deref(), Some("Design review"));
            assert_eq!(left, NextNotes::default());
        }
        // Its event passed unrecorded: the next meeting takes them, under its own name.
        let (taken, named, _) = split_notes_at_start(next(Some(review(start))), at(90.0));
        assert_eq!((taken.notes.len(), named), (1, None));
        // Notes for no event go into whichever meeting records.
        let (taken, named, _) = split_notes_at_start(next(None), at(-600.0));
        assert_eq!((taken.notes.len(), named), (1, None));
    }

    /// Last night's notes for Board prep at 16:00; this morning the page names Board prep over
    /// them, though Standup at 09:30 is first on the calendar. A note sent with Standup's id
    /// stays with Board prep; once Board prep is over, a note for Standup takes them along.
    #[test]
    fn a_note_leaves_notes_waiting_for_their_own_event_with_it() {
        let hour = 3_600_000.0;
        let morning = 1_800_000_000_000.0;
        let event = |id: &str, title: &str, start: f64| NotesEvent {
            id: id.into(),
            title: title.into(),
            start_ms: start,
            end_ms: start + hour,
        };
        let board = event("B@1", "Board prep", morning + 6.0 * hour);
        let standup = event("S@1", "Standup", morning + 0.5 * hour);
        let waiting = NextNotes {
            event: Some(board.clone()),
            notes: vec!["numbers for Q3".into()],
        };
        let next = with_note(
            waiting.clone(),
            "ask about hiring",
            Some(standup.clone()),
            morning as i64,
        );
        assert_eq!(next.event, Some(board.clone()), "still Board prep's");
        assert_eq!(next.notes, ["numbers for Q3", "ask about hiring"]);
        // Board prep over and unrecorded: a note for Standup takes them to it.
        let next = with_note(
            waiting,
            "x",
            Some(standup.clone()),
            (morning + 8.0 * hour) as i64,
        );
        assert_eq!(next.event, Some(standup.clone()));
        // No notes yet: the note is for the event the page shows.
        let next = with_note(
            NextNotes::default(),
            "y",
            Some(standup.clone()),
            morning as i64,
        );
        assert_eq!(next.event, Some(standup));
    }

    /// Notes for an event that moved go with it to its new time; the occurrence nearest the
    /// one they were written for when it repeats.
    #[test]
    fn notes_follow_their_event_when_it_moves() {
        let written = NotesEvent {
            id: "E1@1000".into(),
            title: "Design review".into(),
            start_ms: 1_000.0,
            end_ms: 2_000.0,
        };
        let events = [
            ("E2@1500", "Other", 1_500, 2_500),
            ("E1@5000", " Design review ", 5_000, 6_000),
            ("E1@90000", "Design review", 90_000, 91_000),
        ];
        let moved = nearest_occurrence(written.clone(), "E1", events.into_iter()).expect("found");
        assert_eq!(moved.id, "E1@5000");
        assert_eq!((moved.start_ms, moved.end_ms), (5_000.0, 6_000.0));
        assert_eq!(moved.title, "Design review");
        assert_eq!(nearest_occurrence(written, "E9", events.into_iter()), None);
    }

    /// A discarded meeting puts the notes it took from before the call, and those typed during
    /// it, back for the next meeting, with their event.
    #[test]
    fn a_discarded_meeting_puts_its_notes_back() {
        let dir = std::env::temp_dir().join(format!("utter-notes-back-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let meetings = Meetings::new(&dir, &dir.join("models"));
        std::fs::create_dir_all(meetings.folder()).expect("meetings folder");
        meetings.live.begin(
            "m",
            "Call",
            None,
            String::new(),
            vec!["agenda".into()],
            std::time::Duration::ZERO,
        );
        meetings.live.publish(
            "m",
            LiveEvent::Note {
                text: "typed during it".into(),
                at: None,
            },
        );
        assert!(meetings.put_notes_back("m", Some(review(1.0))));
        let status = meetings.status();
        assert_eq!(status.next_notes, ["agenda", "typed during it"]);
        assert_eq!(status.next_notes_for, Some(review(1.0)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stopped meeting in `dir` with both halves, its live view holding a note.
    fn stopped_meeting(name: &str) -> (PathBuf, Meetings, crate::meeting_keep::Asked) {
        let dir = std::env::temp_dir().join(format!("utter-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let meetings = Meetings::new(&dir, &dir.join("models"));
        std::fs::create_dir_all(meetings.folder()).expect("meetings folder");
        let id = "2026-11-30T09-00-00Z-KEEP";
        let mut record = MeetingRecord::new_call(id.into(), 1_764_493_200);
        record.mic_file_name = Some(stamp::mic_file_name(id));
        record.system_file_name = Some(stamp::system_file_name(id));
        write_record(meetings.folder(), &record);
        for half in [stamp::mic_file_name(id), stamp::system_file_name(id)] {
            std::fs::write(meetings.folder().join(half), b"audio").expect("half");
        }
        meetings.live.begin(
            id,
            "Call",
            None,
            String::new(),
            vec!["agenda".into()],
            std::time::Duration::ZERO,
        );
        let asked = crate::meeting_keep::Asked {
            id: id.into(),
            notes_event: Some(review(1.0)),
        };
        (dir, meetings, asked)
    }

    /// Discard moves the meeting's record and halves to the Trash (a folder here), puts its notes
    /// back for the next meeting and says so.
    #[test]
    fn a_discarded_meeting_goes_to_the_trash_and_its_notes_wait() {
        let (dir, meetings, asked) = stopped_meeting("discard");
        let trash = dir.join("Trash");
        std::fs::create_dir_all(&trash).expect("trash");
        meetings
            .discard(&asked, |path| {
                std::fs::rename(path, trash.join(path.file_name().expect("name")))
                    .map_err(|e| e.to_string())
            })
            .expect("discarded");
        let left: Vec<_> = std::fs::read_dir(meetings.folder())
            .expect("folder")
            .flatten()
            .map(|e| e.file_name().into_string().expect("name"))
            .filter(|name| name != NEXT_NOTES)
            .collect();
        assert_eq!(left, Vec::<String>::new());
        assert_eq!(std::fs::read_dir(&trash).expect("trash").count(), 3);
        let status = meetings.status();
        assert_eq!(status.next_notes, ["agenda"]);
        assert_eq!(status.next_notes_for, Some(review(1.0)));
        let last = status.last.expect("last");
        assert!(!last.kept);
        assert_eq!(
            last.lines,
            [
                format!("Discarded: moved to the {}.", utter_platform::trash::NAME),
                "Its notes wait for the next meeting.".to_owned()
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A meeting whose record cannot go to the Trash is left whole, its notes with it.
    #[test]
    fn a_meeting_that_cannot_go_to_the_trash_is_left_whole() {
        let (dir, meetings, asked) = stopped_meeting("not-discarded");
        let refused = meetings.discard(&asked, |_| Err("the disk said no".into()));
        assert_eq!(
            refused,
            Err(format!(
                "It could not be moved to the {}: the disk said no",
                utter_platform::trash::NAME
            ))
        );
        assert_eq!(
            std::fs::read_dir(meetings.folder())
                .expect("folder")
                .count(),
            3
        );
        assert_eq!(meetings.status().next_notes, Vec::<String>::new());
        assert!(meetings.status().last.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A note typed on a meeting's live view after Stop goes with it while it is written up,
    /// and is refused once it is done, never filed with the next meeting.
    #[test]
    fn a_note_for_a_meeting_being_written_up_stays_with_it() {
        let dir = std::env::temp_dir().join(format!("utter-note-for-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let meetings = Meetings::new(&dir, &dir.join("models"));
        meetings.live.begin(
            "m",
            "Call",
            None,
            String::new(),
            Vec::new(),
            std::time::Duration::ZERO,
        );
        meetings
            .live
            .publish("m", LiveEvent::Stopped { seconds: 60.0 });
        meetings.live.publish("m", LiveEvent::Transcribing);
        meetings.note_for("m", "send the deck").expect("kept");
        let kept = meetings.live.kept("m").expect("followed");
        assert_eq!(kept.notes.as_deref(), Some("send the deck"));
        assert!(
            meetings.status().next_notes.is_empty(),
            "not the next meeting's"
        );
        meetings.live.publish(
            "m",
            LiveEvent::Done {
                markdown: String::new(),
            },
        );
        assert!(meetings.note_for("m", "too late").is_err());
        assert!(meetings.status().next_notes.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// At launch: a record that does not read is set aside and the meeting rebuilt from its
    /// audio, as is audio with no record; a write a crash cut short is cleared; a summary left
    /// being written says it was cut short.
    #[test]
    fn a_launch_recovers_what_a_crash_left() {
        let dir = std::env::temp_dir().join(format!("utter-settle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("folder");
        let half = |stamp: &str| {
            let spec = hound::WavSpec {
                channels: 1,
                sample_rate: 16_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut writer = hound::WavWriter::create(dir.join(stamp::mic_file_name(stamp)), spec)
                .expect("half");
            for _ in 0..32_000 {
                writer.write_sample(0i16).expect("sample");
            }
            writer.finalize().expect("closed");
        };
        let torn = "2026-10-17T09-00-00Z-AAAA";
        half(torn);
        std::fs::write(dir.join(stamp::record_file_name(torn)), "{\"id\": \"2026").expect("torn");
        let orphan = "2026-10-17T10-00-00Z-BBBB";
        half(orphan);
        let mut done = MeetingRecord::new_call("2026-10-17T11-00-00Z-CCCC".into(), 0);
        done.status = Status::Done;
        done.summary_failure = Some(utter_core::meetings::record::SUMMARY_UNDER_WAY.into());
        write_record(&dir, &done);
        let writing = dir.join(format!(
            "{}.3{WRITING_SUFFIX}",
            stamp::record_file_name(orphan)
        ));
        std::fs::write(&writing, "half").expect("cut short");

        settle_left_over(&dir);

        for stamp in [torn, orphan] {
            let record = crate::meeting_transcript::read_record(&dir, stamp).expect("rebuilt");
            assert_eq!(record.source, Source::Recovered);
            assert_eq!(record.status, Status::Failed);
            assert_eq!(record.failure, Some(rebuilt_reason(stamp)));
            assert_eq!(record.duration_seconds, Some(2.0));
            assert_eq!(record.system_file_name, None, "no far side was written");
        }
        assert!(
            dir.join(format!("{}.unreadable", stamp::record_file_name(torn)))
                .exists()
        );
        assert!(!writing.exists());
        let done = crate::meeting_transcript::read_record(&dir, &done.id).expect("read");
        assert_eq!(
            done.summary_failure.as_deref(),
            Some(utter_core::meetings::record::SUMMARY_CUT_SHORT)
        );
        // Its Markdown says so too, no longer that the summary is being written.
        let markdown =
            std::fs::read_to_string(dir.join(utter_core::meetings::markdown::file_name(&done.id)))
                .expect("Markdown written");
        assert!(!markdown.contains("being written"), "{markdown}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_meeting_with_only_a_stand_in_takes_the_name_of_an_event_with_others_in_it() {
        let invitee = || utter_core::meetings::naming::Invitee {
            name: "Asha".into(),
            address: None,
        };
        let event = |title: &str, invited| crate::calendar::RecordedIn {
            title: title.into(),
            series: String::new(),
            invited,
        };
        let call = MeetingRecord::new_call("2026-11-03T10-00-00Z-AAAA".into(), 0);
        assert_eq!(
            event_title(&call, &event("Pricing review", vec![invitee()])).as_deref(),
            Some("Pricing review")
        );
        // A block with no one else in it, an event with no name, or a meeting already named.
        assert_eq!(event_title(&call, &event("Focus time", Vec::new())), None);
        assert_eq!(event_title(&call, &event("", vec![invitee()])), None);
        let named = MeetingRecord {
            title: "Design sync".into(),
            title_is_placeholder: false,
            ..call
        };
        assert_eq!(
            event_title(&named, &event("Pricing review", vec![invitee()])),
            None
        );
    }

    #[test]
    fn the_last_meeting_says_where_its_transcript_stands_now() {
        let dir = std::env::temp_dir().join(format!("utter-meeting-last-{}", std::process::id()));
        let meetings = Meetings::new(&dir, &dir.join("models"));
        std::fs::create_dir_all(meetings.folder()).expect("meetings folder");
        let id = "2026-10-16T13-07-03Z-C73C".to_owned();
        let last = MeetingResult {
            stamp: id.clone(),
            kept: true,
            lines: vec!["Recorded 71 s.".into()],
        };
        let mut record = MeetingRecord::new_call(id.clone(), 0);
        let lines = |record: &MeetingRecord| {
            write_record(meetings.folder(), record);
            meetings.as_now(last.clone()).lines
        };

        record.status = Status::Transcribing;
        assert_eq!(
            lines(&record),
            [
                "Recorded 71 s.".to_owned(),
                format!("Transcribing now; `utter meeting show {id}` shows it when done.")
            ]
        );
        record.status = Status::Done;
        assert_eq!(
            lines(&record)[1],
            format!("Transcribed; `utter meeting show {id}` shows it.")
        );
        record.status = Status::Failed;
        record.failure = Some("No speech model is chosen.".into());
        assert_eq!(lines(&record)[1], "No speech model is chosen.");

        std::fs::remove_dir_all(&dir).expect("removed");
        assert_eq!(meetings.as_now(last.clone()).lines, last.lines);
    }
}
