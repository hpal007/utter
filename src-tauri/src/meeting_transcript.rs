//! Transcribes and writes up a kept meeting after it stops, on a thread of its own: where people
//! spoke (Silero VAD), who (you, and the far side's voices by the diarizer), their words (the
//! meeting model, several turns at once, with turns in the wrong alphabet read again as English),
//! turns in Devanagari rewritten in Roman letters, and the title, summary and action items (the
//! cloud provider, Gemma 4 E4B on this computer or Claude Code on the person's Claude plan, as
//! `meeting_summary` says). One meeting's
//! speech stages run at a time and one meeting's summary at a time, so the next meeting's speech
//! is read while this one's summary is written. The record and its Markdown are written after
//! each step, and idle sleep is held off from Stop to the end of the write-up.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};
use utter_core::audio_retention::AUDIO_DELETED;
use utter_core::dictionary::export;
use utter_core::meetings::markdown;
use utter_core::meetings::naming;
use utter_core::meetings::record::SUMMARY_UNDER_WAY;
use utter_core::meetings::screen_names;
use utter_core::meetings::slicing::{self, NEMOTRON_LIMIT};
use utter_core::meetings::speaker_activity;
use utter_core::meetings::stage::StoodIn;
use utter_core::meetings::summary::{self, SummaryError, WriteUpSource};
use utter_core::meetings::transcript::{self, DiarizedTurn, TranscribedTurn, TurnTrack};
use utter_core::meetings::{
    MeetingModel, MeetingModelPlace, MeetingRecord, MeetingStage, MeetingStageRun, Outcome, Status,
    stamp,
};
use utter_core::meetings::{echo, roman, script};
use utter_core::models::engine_label;
use utter_core::providers;
use utter_engines::{
    asr, cleanup, diarizer, helper, models, process_tree, qwen_words, summary_model, vad,
};
use utter_platform::secrets;

use utter_common::protocol;
use utter_common::writeup::WriteUp;

use crate::dictionary::DictionaryStore;
use crate::history_actions::this_computer;
use crate::meeting::Meetings;
use crate::meeting_live::Hub;
use crate::settings::{MeetingSummarySource, MeetingWordsModel, Settings, SettingsStore};

/// Held while one meeting runs its speech stages, first come first served.
static ONE_TRANSCRIPT: Mutex<()> = Mutex::new(());
/// Held while one meeting's Roman-letter rewrite and summary are written. It is taken once
/// `ONE_TRANSCRIPT` is let go, so the next meeting's speech stages run on the CPU meanwhile.
static ONE_SUMMARY: Mutex<()> = Mutex::new(());
/// The meetings being transcribed or written up now. Only the transcript writes such a record
/// until it is done, so naming their speakers waits for them. At most two: one in its speech
/// stages, one in its summary.
static TRANSCRIBING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Whether the meeting `id` is being transcribed or written up now.
pub(crate) fn is_transcribing(id: &str) -> bool {
    TRANSCRIBING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .any(|being| being == id)
}

/// Whether any meeting is being transcribed or written up now: its record is held by its
/// transcript.
pub(crate) fn any_transcribing() -> bool {
    !TRANSCRIBING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_empty()
}

/// Marks a meeting as being transcribed until it is dropped, however the transcript ends.
struct Transcribing(String);

impl Transcribing {
    fn mark(id: &str) -> Self {
        TRANSCRIBING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(id.to_owned());
        Self(id.to_owned())
    }
}

impl Drop for Transcribing {
    fn drop(&mut self) {
        let mut being = TRANSCRIBING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = being.iter().position(|id| *id == self.0) {
            being.remove(at);
        }
    }
}

/// Held while a record is written here, so the one the quit writes is the last.
static WRITE_UPS: Mutex<WriteUps> = Mutex::new(WriteUps {
    asked: Vec::new(),
    quitting: false,
});

/// The meetings whose transcripts were asked for and have not ended, and whether Utter is
/// quitting.
#[derive(Debug)]
struct WriteUps {
    /// The one being transcribed first, then those waiting for it.
    asked: Vec<String>,
    /// Utter is quitting: the records say so, and nothing more is written to them.
    quitting: bool,
}

impl WriteUps {
    /// Writes `record` and its Markdown, unless Utter is quitting.
    fn write(&self, dir: &Path, record: &MeetingRecord) {
        if self.quitting {
            tracing::info!(meeting = %record.id, "not written: Utter is quitting");
            return;
        }
        written(dir, record);
    }

    /// At quit: each meeting asked for says how far it got, as the next launch would settle it
    /// (a transcript under way or waiting failed, a summary under way not written), and from then
    /// on no record is written here. Their threads are not waited for, so quitting is quick.
    fn quit(&mut self, dir: &Path) {
        self.quitting = true;
        for id in &self.asked {
            let Ok(record) = read_record(dir, id) else {
                continue;
            };
            let settled = record.clone().settled(None);
            if settled != record {
                tracing::info!(meeting = %id, "Utter quit while the meeting was written up");
                written(dir, &settled);
            }
        }
    }
}

/// Runs `change` on the meeting `id` unless it is being transcribed or written up, or waits to
/// be, which is refused with `refused`; no transcript of it can be asked for until `change`
/// returns.
pub(crate) fn unless_written_up<T>(
    id: &str,
    refused: &str,
    change: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let write_ups = write_ups();
    if write_ups.asked.iter().any(|asked| asked == id) || is_transcribing(id) {
        return Err(refused.to_owned());
    }
    let changed = change();
    drop(write_ups);
    changed
}

/// A meeting's record held by one transcript, from when it is asked for until it ends, or by a
/// call being joined into it ([`crate::meeting_continue::join`]).
pub(crate) struct Asked(String);

impl Asked {
    /// Holds the meeting `id`; `None` while it is already held.
    pub(crate) fn hold(id: &str) -> Option<Self> {
        let mut write_ups = write_ups();
        if write_ups.asked.iter().any(|asked| asked == id) {
            return None;
        }
        write_ups.asked.push(id.to_owned());
        Some(Self(id.to_owned()))
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        let mut write_ups = write_ups();
        if let Some(at) = write_ups.asked.iter().position(|id| *id == self.0) {
            write_ups.asked.remove(at);
        }
    }
}

fn write_ups() -> std::sync::MutexGuard<'static, WriteUps> {
    WRITE_UPS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// At quit, before the summary's helper is stopped under it: what was being transcribed or
/// written up says Utter quit, and nothing is written to a record here after.
pub fn quit(app: &AppHandle) {
    write_ups().quit(app.state::<Arc<Meetings>>().folder());
}

/// How long one summary request may take.
const SUMMARY_TIMEOUT: Duration = Duration::from_secs(120);
/// Tokens a cloud model's reply may take beyond what the request asks for: a reasoning model's
/// thinking counts against `max_tokens`.
const CLOUD_REASONING_ROOM: u32 = 4_096;

/// How long the meeting summary's helper may take to load Gemma.
const GEMMA_LOAD_LIMIT: Duration = Duration::from_secs(90);
/// The meeting summary's helper is stopped after this long unused, unless a meeting records.
const GEMMA_IDLE_STOP: Duration = Duration::from_secs(60);
/// How often an idle meeting summary helper is looked for.
const GEMMA_IDLE_CHECK: Duration = Duration::from_secs(10);

/// The meeting summary's own `llama-server` helper, separate from cleanup's: Gemma's memory is
/// held only while summaries are written, and a summary never unloads dictation's model.
#[derive(Debug)]
pub struct SummaryHelper {
    helper: Mutex<helper::Helper>,
    /// The helper's pid file and binary, to stop it at quit while a request holds `helper`.
    pid_file: std::path::PathBuf,
    binary: std::path::PathBuf,
    /// Utter is quitting: no request starts the helper again, to be left running after it.
    exiting: Arc<AtomicBool>,
}

impl SummaryHelper {
    /// The helper `cleanup` runs, with its own pid file in `data_dir`; starts the idle check,
    /// which leaves it running while `recording`: a question asked during the call then finds
    /// Gemma loaded, and so does the write-up after it.
    pub fn new(
        resource_dir: Option<&Path>,
        data_dir: &Path,
        recording: impl Fn() -> bool + Send + 'static,
    ) -> Arc<Self> {
        let binary = crate::cleanup::helper_binary(resource_dir);
        let pid_file = data_dir.join("meeting-summary-helper.pid");
        let process = helper::Helper::named(
            "meeting summary",
            GEMMA_LOAD_LIMIT,
            binary.clone(),
            pid_file.clone(),
        );
        // Shared with the helper, so a request waiting for Gemma to load sees the quit too.
        let exiting = process.quit_flag();
        let helper = Arc::new(Self {
            helper: Mutex::new(process),
            pid_file,
            binary,
            exiting,
        });
        let idle = Arc::clone(&helper);
        let spawned = std::thread::Builder::new()
            .name("utter-summary-idle".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(GEMMA_IDLE_CHECK);
                    if !recording() {
                        idle.lock().stop_if_idle(GEMMA_IDLE_STOP);
                    }
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "the meeting summary idle check could not start");
        }
        helper
    }

    /// At quit: stops the helper, and the summary's next request finds Utter quitting and does
    /// not start it again.
    pub fn quit(&self) {
        self.exiting.store(true, Ordering::SeqCst);
        self.stop();
    }

    /// Stops the helper without waiting for a summary being written (up to minutes), as when
    /// Gemma is removed; the next summary starts it again.
    pub fn stop(&self) {
        match self.helper.try_lock() {
            Ok(mut helper) => helper.stop(),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner().stop(),
            Err(std::sync::TryLockError::WouldBlock) => {
                helper::stop_by_pid_file(&self.pid_file, &self.binary);
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, helper::Helper> {
        self.helper.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Transcribes the meeting `id` after Stop, on a thread of its own.
pub fn spawn(app: AppHandle, id: String) {
    // Held already: the transcript asked for first reads the record as it is now.
    let Some(asked) = Asked::hold(&id) else {
        tracing::info!(meeting = %id, "the meeting's transcript was already asked for");
        return;
    };
    let spawned = on_own_thread(app, asked, |app, id, ran| {
        if let Err(error) = ran {
            tracing::error!(%error, meeting = %id, "meeting not transcribed");
            // Whoever follows it live is told, not left waiting.
            app.state::<Arc<Meetings>>()
                .live_hub()
                .publish(id, protocol::LiveEvent::Failed { reason: error });
        }
    });
    if let Err(error) = spawned {
        tracing::error!(%error, "no thread for the meeting's transcript");
    }
}

/// Runs the transcript `asked` for on a thread of its own and hands `ended` how it went; one
/// that panicked is told to its record and followers instead.
fn on_own_thread(
    app: AppHandle,
    asked: Asked,
    ended: impl FnOnce(&AppHandle, &str, Result<MeetingRecord, String>) + Send + 'static,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("utter-meeting-transcript".into())
        .spawn(move || {
            let id = asked.0.clone();
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&app, asked))) {
                Ok(ran) => ended(&app, &id, ran),
                Err(_) => panicked(&app, &id),
            }
        })
        .map(drop)
}

/// Why a transcript ended without saying how: its thread panicked.
const PANICKED: &str = "Utter stopped partway through the transcript.";

/// The transcript thread panicked: the record says so rather than "transcribing" for good, and
/// whoever follows it live is told. A transcript already done stays done, its summary failed.
fn panicked(app: &AppHandle, id: &str) {
    tracing::error!(meeting = %id, "the meeting's transcript thread panicked");
    let meetings = app.state::<Arc<Meetings>>();
    let dir = meetings.folder();
    let record = read_record(dir, id).ok();
    let ended = match record {
        Some(mut record) if record.status == Status::Done => {
            record.summary_failure = Some("Utter stopped partway through it.".into());
            write(dir, &record);
            protocol::LiveEvent::Done {
                markdown: markdown::markdown(&record, &started_local_time(&record)),
            }
        }
        record => {
            let reason = PANICKED.to_owned();
            if let Some(mut record) = record {
                record.status = Status::Failed;
                record.failure = Some(reason.clone());
                write(dir, &record);
            }
            protocol::LiveEvent::Failed { reason }
        }
    };
    meetings.live_hub().publish(id, ended);
}

/// Transcribes the meeting `id` and writes its write-up, waiting for one running first. An
/// error is about the record itself; what went wrong in a stage is on the record.
fn run(app: &AppHandle, asked: Asked) -> Result<MeetingRecord, String> {
    let id = asked.0.as_str();
    // Idle sleep would stop it while it waits its turn or runs unattended.
    let _awake = utter_platform::awake::keep_awake("Writing up a meeting");
    let one_at_a_time = ONE_TRANSCRIPT
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let meetings = app.state::<Arc<Meetings>>();
    let dir = meetings.folder().to_owned();
    let _transcribing = Transcribing::mark(id);
    let mut record = read_record(&dir, id)?;
    if record.status == Status::Recording {
        if meetings.records_or_stops(id) {
            return Err("The meeting is still recording.".into());
        }
        // Its record could not be written when it stopped, as on a full disk.
        record = record.settled(None);
    }
    if record.audio_deleted_at.is_some() {
        return Err(AUDIO_DELETED.into());
    }
    let settings = app.state::<Arc<SettingsStore>>().get();
    // The write-up from before stays until this transcript is made.
    record.status = Status::Transcribing;
    record.failure = None;
    write(&dir, &record);
    tracing::info!(meeting = %id, "meeting transcription started");

    let speech = app.state::<Arc<asr::Shared>>();
    // The Words and the names of those invited, for the speech model to listen for.
    let terms = app
        .state::<Arc<DictionaryStore>>()
        .meeting_hotword_terms(&record.invited);
    let mut runs = Vec::new();
    let qwen = app.state::<Arc<crate::meeting_words::WordsHelper>>();
    let made = transcribe(
        &dir,
        meetings.models(),
        &speech,
        &settings,
        &terms,
        Some(&qwen),
        &mut record,
        &mut runs,
    );
    if let Err(why) = &made {
        tracing::warn!(meeting = %id, why, "meeting transcription failed");
    }
    transcribed(&mut record, made, runs);
    // The next meeting's speech stages may start; this one's summary waits for the one before.
    drop(one_at_a_time);
    let hub = meetings.live_hub();
    take_later_notes(hub, &mut record);
    if record.status == Status::Done {
        // Written before the summary, so a quit while it is written leaves why it is missing.
        record.summary_failure = Some(SUMMARY_UNDER_WAY.into());
        write(&dir, &record);
        let _one_summary_at_a_time = ONE_SUMMARY.lock().unwrap_or_else(PoisonError::into_inner);
        in_roman(app, &dir, &settings, &mut record);
        let terms = summary::vocabulary_with_invitees(vocabulary(app), &record.invited);
        write_up(app, &dir, &settings, &terms, &mut record);
    } else {
        write(&dir, &record);
    }
    tracing::info!(meeting = %id, status = ?record.status, "meeting transcription ended");
    // Whoever follows it live is told how it ended.
    let ended = match &record.failure {
        Some(reason) if record.status == Status::Failed => protocol::LiveEvent::Failed {
            reason: reason.clone(),
        },
        _ => protocol::LiveEvent::Done {
            markdown: markdown::markdown(&record, &started_local_time(&record)),
        },
    };
    hub.publish(id, ended);
    // A note typed after the last look, before the end was told, is kept too.
    if take_later_notes(hub, &mut record) {
        write(&dir, &record);
    }
    hub.written_up(id);
    Ok(record)
}

/// How the transcript went, into `record`: done, its write-up made again from here, the summary and
/// filled-in notes from before kept until new ones are written; or failed with why and the runs so far, the
/// write-up from before kept whole.
fn transcribed(record: &mut MeetingRecord, made: Result<(), String>, runs: Vec<MeetingStageRun>) {
    match made {
        Ok(()) => {
            let (summary, notes) = (record.summary.take(), record.note_lines.clone());
            record.clear_write_up();
            (record.summary, record.note_lines) = (summary, notes);
            record.status = Status::Done;
            record.failure = None;
        }
        Err(why) => {
            record.set_pipeline_stages(runs);
            record.status = Status::Failed;
            record.failure = Some(why);
        }
    }
}

/// The notes typed on the meeting's live view since it stopped into `record`: the hub keeps
/// them until its write-up has ended, even once another meeting has begun. Lines
/// already filled in keep their words. True when any came.
fn take_later_notes(hub: &Hub, record: &mut MeetingRecord) -> bool {
    let Some(kept) = hub
        .kept(&record.id)
        .filter(|kept| kept.notes != record.notes)
    else {
        return false;
    };
    let mut lines = kept.note_lines.unwrap_or_default();
    for line in &mut lines {
        line.filled = record
            .note_lines
            .iter()
            .flatten()
            .find(|had| had.text == line.text && had.at == line.at)
            .and_then(|had| had.filled.clone());
    }
    record.notes = kept.notes;
    record.note_lines = (!lines.is_empty()).then_some(lines);
    true
}

/// The meeting `id` names, a unique start of one, or the newest when none is given; as the
/// record, and the Markdown written beside it.
pub fn show(app: &AppHandle, id: Option<&str>) -> Result<protocol::Meeting, String> {
    let meetings = app.state::<Arc<Meetings>>();
    let dir = meetings.folder();
    let record = read_record(dir, &resolve(dir, id)?)?;
    let mut meeting = to_protocol(&record);
    meeting.folder = crate::folders::name_of(app, record.folder.as_deref());
    Ok(meeting)
}

/// The meeting `id` names, written up as the window shows it.
pub fn writeup(app: &AppHandle, id: Option<&str>) -> Result<WriteUp, String> {
    let meetings = app.state::<Arc<Meetings>>();
    let dir = meetings.folder();
    let record = read_record(dir, &resolve(dir, id)?)?;
    let markdown = markdown::markdown(&record, &started_local_time(&record));
    Ok(WriteUp::of(&record, markdown))
}

/// Where the meeting `id` names keeps its two halves, for the window to play: each path that is
/// on disk, and let through the asset protocol, whose scope holds nothing else of the meetings'
/// folder. A meeting still recording has no finished halves yet.
pub fn audio(app: &AppHandle, id: &str) -> Result<protocol::MeetingAudio, String> {
    let meetings = app.state::<Arc<Meetings>>();
    let dir = meetings.folder();
    let id = resolve(dir, Some(id))?;
    let record = read_record(dir, &id)?;
    if record.status == Status::Recording && meetings.records_or_stops(&id) {
        return Err("It is still recording; it plays once it stops.".into());
    }
    if record.audio_deleted_at.is_some() {
        return Err(AUDIO_DELETED.into());
    }
    let playable = |name: &Option<String>| -> Option<String> {
        let path = dir.join(name.as_deref()?);
        if !path.is_file() {
            return None;
        }
        if let Err(error) = app.asset_protocol_scope().allow_file(&path) {
            tracing::warn!(%error, "the window cannot play a meeting's recording");
            return None;
        }
        Some(path.display().to_string())
    };
    Ok(protocol::MeetingAudio {
        mic: playable(&record.mic_file_name),
        system: playable(&record.system_file_name),
        id,
    })
}

/// Transcribes the meeting `id` names again and writes it up on the transcript's own thread,
/// waiting for both (`utter meeting transcribe`, the window's Transcribe Again).
pub fn transcribe_again(app: &AppHandle, id: Option<&str>) -> Result<protocol::Meeting, String> {
    let meetings = app.state::<Arc<Meetings>>();
    let id = resolve(meetings.folder(), id)?;
    // Two transcripts of one meeting would write over each other's record.
    let asked = Asked::hold(&id)
        .ok_or("This meeting is being written up; transcribe it again once it is done.")?;
    // Whoever has it transcribed keeps it.
    crate::meeting_keep::withdraw(app, &id);
    let (tell, told) = std::sync::mpsc::channel();
    on_own_thread(app.clone(), asked, move |_, _, ran| {
        let _ = tell.send(ran);
    })
    .map_err(|error| format!("The transcript could not start: {error}."))?;
    // Nothing is told when it panicked; its record says so.
    told.recv()
        .unwrap_or_else(|_| Err(PANICKED.to_owned()))
        .map(|record| to_protocol(&record))
}

fn to_protocol(record: &MeetingRecord) -> protocol::Meeting {
    protocol::Meeting {
        id: record.id.clone(),
        record: serde_json::from_str(&record.to_json()).unwrap_or_default(),
        markdown: markdown::markdown(record, &started_local_time(record)),
        folder: None,
    }
}

/// The id of the meeting `id` names: itself, or the one meeting whose id starts with it; the
/// newest when `None`.
pub(crate) fn resolve(dir: &Path, id: Option<&str>) -> Result<String, String> {
    let mut ids: Vec<String> = std::fs::read_dir(dir)
        .map_err(|_| "No meetings yet.".to_owned())?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            name.strip_suffix(".meeting.json").map(str::to_owned)
        })
        .collect();
    // Stamps sort by time.
    ids.sort();
    let Some(wanted) = id.map(str::trim).filter(|w| !w.is_empty()) else {
        return ids.pop().ok_or_else(|| "No meetings yet.".to_owned());
    };
    if ids.iter().any(|i| i == wanted) {
        return Ok(wanted.to_owned());
    }
    let matching: Vec<&String> = ids.iter().filter(|i| i.starts_with(wanted)).collect();
    match matching.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(format!(
            "No meeting \u{201C}{wanted}\u{201D}; `utter meeting list` names them."
        )),
        many => Err(format!(
            "{} meetings start \u{201C}{wanted}\u{201D}; give more of the id.",
            many.len()
        )),
    }
}

/// The speech stages (Noise to Script) on the record's halves, the speech model listening for
/// `terms`; the record holds their runs and the turns. An error is the reason the transcript
/// failed, with the runs so far in `runs` and the record as it was.
#[allow(clippy::too_many_arguments)]
fn transcribe(
    dir: &Path,
    models_dir: &Path,
    speech: &asr::Shared,
    settings: &Settings,
    terms: &[String],
    qwen: Option<&crate::meeting_words::WordsHelper>,
    record: &mut MeetingRecord,
    runs: &mut Vec<MeetingStageRun>,
) -> Result<(), String> {
    runs.push(MeetingStageRun::pass_through(MeetingStage::Noise));
    let spec = meeting_model(models_dir, settings)?;
    if settings.meeting_words_model == MeetingWordsModel::Qwen
        && !qwen_words::is_installed(models_dir)
    {
        return Err(format!(
            "{} is not downloaded: `utter models pull {}`.",
            qwen_words::LABEL,
            qwen_words::MODEL_ID
        ));
    }
    // Every stage's model is checked before any audio is read.
    if !vad::is_installed(models_dir) {
        return Err(
            "Speech detection is not downloaded: `utter models pull silero-vad-v6.2.1`.".into(),
        );
    }
    if !diarizer::is_installed(models_dir) {
        return Err(format!(
            "{} is not downloaded: `utter models pull {}`.",
            diarizer::MODEL.label,
            diarizer::MODEL.id
        ));
    }
    let mic_name = record
        .mic_file_name
        .clone()
        .unwrap_or_else(|| stamp::mic_file_name(&record.id));
    let mic =
        read_half(&dir.join(&mic_name)).map_err(|e| format!("Your side did not read: {e}."))?;
    let system = match &record.system_file_name {
        Some(name) => Some(
            read_half(&dir.join(name)).map_err(|e| format!("The far side did not read: {e}."))?,
        ),
        None => None,
    };
    record.duration_seconds =
        Some(mic.len().max(system.as_ref().map_or(0, Vec::len)) as f64 / slicing::SAMPLE_RATE);

    // Speech: where people spoke.
    let started = Instant::now();
    let mut vad = vad::SileroVad::load(models_dir).map_err(|e| {
        format!("Speech detection could not run: {e}. Download it with `utter models pull silero-vad-v6.2.1`.")
    })?;
    let mic_speech = vad.speech(&mic);
    let system_speech = system.as_ref().map(|s| vad.speech(s)).unwrap_or_default();
    for (half, regions, samples) in [
        ("your side", &mic_speech, mic.len()),
        (
            "the far side",
            &system_speech,
            system.as_ref().map_or(0, Vec::len),
        ),
    ] {
        // A fold from 0.0: an empty f64 sum is -0.0.
        let seconds = regions.iter().fold(0.0, |sum, r| sum + (r.end - r.start));
        tracing::info!(
            meeting = %record.id,
            half,
            regions = regions.len(),
            speech_s = seconds,
            half_s = samples as f64 / slicing::SAMPLE_RATE,
            "speech found"
        );
    }
    runs.push(timed(
        MeetingStageRun::new(
            MeetingStage::Speech,
            MeetingModel::silero_vad(),
            Outcome::Ran,
        ),
        started,
    ));

    // Recognition's reader is ready before the speakers are told apart, so the words are read
    // while the far side is still heard (Speakers runs on the CPU, Qwen3-ASR on the GPU).
    let started = Instant::now();
    let words = match settings.meeting_words_model {
        MeetingWordsModel::Nemotron => {
            let recognizer = recognizer(
                speech,
                &models::model_dir(models_dir, spec),
                asr::Read::of(spec),
            )?;
            let hotwords = recognizer.hotwords(terms, asr::Reading::Meeting);
            Words::Meeting {
                recognizer,
                hotwords,
            }
        }
        MeetingWordsModel::Qwen => {
            let helper = qwen.ok_or("The Qwen3-ASR helper is not available here.")?;
            let port = helper.start(models_dir)?;
            Words::Qwen {
                helper,
                port: AtomicU16::new(port),
                models_dir,
                context: qwen_words::context(terms),
            }
        }
    };
    let model = words.model(spec);

    // Speakers: you, and the far side's voices told apart.
    // An older meeting's dictations, not yet silenced in its recording, are not read.
    let mic_speech = transcript::without_dictation(&mic_speech, &record.dictated);
    let yours = transcript::your_turns(&mic_speech);
    let named = naming::named_speakers(record);
    let spans = record.screen_talk.as_deref().unwrap_or_default();
    let id = record.id.clone();
    let (you, theirs, speakers, them) = std::thread::scope(|scope| {
        let (sender, steps) = std::sync::mpsc::channel::<Vec<f32>>();
        let separating = system.as_deref().map(|far| {
            let (named, system_speech, yours) = (&named, &system_speech, &yours);
            let id = &id;
            scope.spawn(move || {
                let started = Instant::now();
                // Nobody left to read the steps (the reading failed): stop.
                let mut step = |p: &[f32]| sender.send(p.to_vec()).is_ok();
                let mut theirs = far_side(models_dir, far, id, named, spans, &mut step)?;
                // What no voice claimed is still read, as one speaker.
                let unclaimed = transcript::unclaimed(&theirs, system_speech);
                let note = if unclaimed.is_empty() {
                    transcript::far_side_note(&theirs, system_speech, !yours.is_empty())
                } else {
                    Some(transcript::UNCLAIMED_NOTE.to_owned())
                };
                theirs.extend(unclaimed);
                theirs.sort_by(|a, b| a.start.total_cmp(&b.start));
                let run = MeetingStageRun {
                    note,
                    ..MeetingStageRun::new(
                        MeetingStage::Speakers,
                        MeetingModel::nemotron_diarization(),
                        Outcome::Ran,
                    )
                };
                Ok::<_, String>((theirs, timed(run, started)))
            })
        });
        // Your side is read first, then each far-side turn once it is settled.
        let reading = (|| {
            let you = read(&words, &yours, &mic)?;
            let mut early = EarlyReads::default();
            if let Some(far) = system.as_deref() {
                let mut activity: Vec<f32> = Vec::new();
                let mut more = true;
                while more {
                    match steps.recv() {
                        Ok(step) => activity.extend(step),
                        Err(_) => more = false,
                    }
                    while let Ok(step) = steps.try_recv() {
                        activity.extend(step);
                    }
                    let frames = activity.len() / diarizer::SLOTS;
                    let settled =
                        speaker_activity::early_turns(&activity, frames, diarizer::SLOTS, more);
                    early.read(&words, &settled, far)?;
                }
            }
            Ok::<_, String>((you, early))
        })();
        // A failed reading stops the separation at its next step rather than waiting for it.
        drop(steps);
        let separated = separating.map(|separating| {
            separating
                .join()
                .map_err(|_| "Speaker separation stopped unexpectedly.".to_owned())
        });
        let (you, mut early) = reading?;
        let Some(separated) = separated else {
            let skipped = MeetingStageRun {
                note: Some("only your side was recorded".into()),
                ..MeetingStageRun::new(
                    MeetingStage::Speakers,
                    MeetingModel::nemotron_diarization(),
                    Outcome::Skipped,
                )
            };
            return Ok((you, Vec::new(), skipped, Vec::new()));
        };
        let (theirs, speakers) = separated??;
        let far = system.as_deref().unwrap_or_default();
        let them = early.final_turns(&words, &theirs, far)?;
        tracing::info!(
            meeting = %id,
            read_early = early.texts.len(),
            read_again = early.again,
            "far-side turns read while the speakers were told apart"
        );
        Ok::<_, String>((you, theirs, speakers, them))
    })?;
    let (mut you, mut them) = (you, them);
    runs.push(speakers);

    let mut recognition =
        MeetingStageRun::new(MeetingStage::Recognition, model.clone(), Outcome::Ran);
    if mic_speech.is_empty() && system_speech.is_empty() {
        // Nobody spoke: a speech model reading silence whole writes words nobody said.
        recognition.note = Some("No speech was found in this call.".to_owned());
    } else if you.is_empty() && them.is_empty() {
        // Each half read whole.
        let had_turns = !yours.is_empty() || !theirs.is_empty();
        you = whole(&words, &mic, transcript::YOU_ID)?;
        them = match system.as_deref() {
            Some(s) => whole(&words, s, transcript::THEM_ID)?,
            None => Vec::new(),
        };
        recognition.note = Some(
            match (you.is_empty() && them.is_empty(), had_turns) {
                (true, _) => "No speech was found in this call.",
                (false, true) => {
                    "Couldn't attribute speech to speakers, so each side is transcribed whole."
                }
                (false, false) => "Each side is transcribed whole, with no speakers told apart.",
            }
            .to_owned(),
        );
    }
    runs.push(timed(recognition, started));

    // Script: the turns Detect wrote in the wrong alphabet read again as English.
    let started = Instant::now();
    let script = match &words {
        Words::Qwen { .. } => MeetingStageRun {
            note: Some(format!(
                "{} writes each language in its own script",
                qwen_words::LABEL
            )),
            ..MeetingStageRun::new(MeetingStage::Script, model.clone(), Outcome::Skipped)
        },
        Words::Meeting { .. } if spec.is_english_only() => MeetingStageRun {
            note: Some("the meeting model writes English only".into()),
            ..MeetingStageRun::new(MeetingStage::Script, model.clone(), Outcome::Skipped)
        },
        Words::Meeting {
            recognizer,
            hotwords,
        } => {
            let read_again = in_english(recognizer, hotwords, &mut you, &mic)
                + system
                    .as_deref()
                    .map_or(0, |s| in_english(recognizer, hotwords, &mut them, s));
            tracing::info!(meeting = %record.id, read_again, "turns read again as English");
            MeetingStageRun {
                detail: (read_again > 0)
                    .then(|| format!("{read_again} turns read again as English")),
                ..MeetingStageRun::new(MeetingStage::Script, model.clone(), Outcome::Ran)
            }
        }
    };
    let engine = model.label.clone();
    drop(words);
    runs.push(timed(script, started));
    runs.push(MeetingStageRun::pass_through(MeetingStage::Cleanup));

    // The far side's words that leaked into yours through echo cancelling.
    let halves = system.as_deref().map(|far| (mic.as_slice(), far));
    let echo::WithoutEcho { you, dropped } = echo::without_echo(&you, &them, halves);
    if dropped > 0 {
        tracing::info!(meeting = %record.id, dropped, "far-side words taken out of your side");
        if let Some(run) = runs
            .iter_mut()
            .find(|r| r.stage == MeetingStage::Recognition)
        {
            run.detail = Some(format!("{dropped} words of echo taken out of your side"));
        }
    }

    let mut turns = transcript::assign_labels(&transcript::interleave(&you, &them));
    // Numbers said in words written as figures: "thirty two percent" as "32%".
    for turn in &mut turns {
        turn.text = utter_core::numbers::written(&turn.text);
    }
    // The call window's names from before come off, so they are not carried as names you gave;
    // the window names the voices again after yours have moved (`screen_names::give`).
    screen_names::forget(record);
    carry_names(&turns, record);
    record.speaker_count = Some(transcript::speaker_count(&turns) as u32);
    record.speaker_turns = Some(turns);
    screen_names::give(record);
    if let Some(given) = &record.screen_names {
        tracing::info!(meeting = %record.id, count = given.len(), "speakers named from the call window");
    }
    record.transcript_text = None;
    record.engine = Some(engine);
    record.notice = notice(runs);
    record.set_pipeline_stages(std::mem::take(runs));
    Ok(())
}

/// The words of each of `turns` in `samples`, one text per turn.
fn texts(words: &Words, turns: &[DiarizedTurn], samples: &[i16]) -> Result<Vec<String>, String> {
    in_parallel(turns, words.readers(), |turn| {
        let range = slicing::turn_range(turn.start, turn.end, samples.len());
        Read(slicing::text(range, samples, words.limit(), |piece| {
            words.read(piece)
        }))
    })
    .into_iter()
    .map(|Read(text)| text)
    .collect()
}

/// `turns` with their words; a turn with none is dropped.
fn with_words(turns: &[DiarizedTurn], texts: Vec<String>) -> Vec<TranscribedTurn> {
    turns
        .iter()
        .zip(texts)
        .filter(|(_, text)| !text.is_empty())
        .map(|(turn, text)| TranscribedTurn {
            speaker_id: turn.speaker_id.clone(),
            start: turn.start,
            end: turn.end,
            text,
            track: turn.track,
        })
        .collect()
}

/// The words of `turns` in `samples`.
fn read(
    words: &Words,
    turns: &[DiarizedTurn],
    samples: &[i16],
) -> Result<Vec<TranscribedTurn>, String> {
    Ok(with_words(turns, texts(words, turns, samples)?))
}

/// The far side's turns read while its speakers are still told apart
/// ([`speaker_activity::early_turns`]), by start and end, so a final turn no fold changed is not
/// read twice.
#[derive(Default)]
struct EarlyReads {
    /// Each turn read, in order of start, with its words.
    texts: Vec<(f64, f64, String)>,
    /// The final turns read again, as a fold changed them.
    again: usize,
}

impl EarlyReads {
    /// Reads those of `settled` not read yet.
    fn read(
        &mut self,
        words: &Words,
        settled: &[DiarizedTurn],
        samples: &[i16],
    ) -> Result<(), String> {
        let new: Vec<DiarizedTurn> = settled
            .iter()
            .filter(|t| {
                !self
                    .texts
                    .iter()
                    .any(|(s, e, _)| *s == t.start && *e == t.end)
            })
            .cloned()
            .collect();
        for (turn, text) in new.iter().zip(texts(words, &new, samples)?) {
            self.texts.push((turn.start, turn.end, text));
        }
        self.texts.sort_by(|a, b| a.0.total_cmp(&b.0));
        Ok(())
    }

    /// The words of the final `turns`: a turn read early as it is keeps its words; any other, one
    /// a fold changed, is read now whole, since pieces read apart lose words at their edges.
    fn final_turns(
        &mut self,
        words: &Words,
        turns: &[DiarizedTurn],
        samples: &[i16],
    ) -> Result<Vec<TranscribedTurn>, String> {
        let mut found: Vec<Option<String>> = turns.iter().map(|t| self.read_as(t)).collect();
        let unread: Vec<DiarizedTurn> = turns
            .iter()
            .zip(&found)
            .filter(|(_, text)| text.is_none())
            .map(|(turn, _)| turn.clone())
            .collect();
        self.again = unread.len();
        let mut read = texts(words, &unread, samples)?.into_iter();
        for text in &mut found {
            if text.is_none() {
                *text = read.next();
            }
        }
        Ok(with_words(
            turns,
            found.into_iter().map(Option::unwrap_or_default).collect(),
        ))
    }

    /// `turn`'s words, when it was read early with the same start and end.
    fn read_as(&self, turn: &DiarizedTurn) -> Option<String> {
        self.texts
            .iter()
            .find(|(s, e, _)| *s == turn.start && *e == turn.end)
            .map(|(_, _, text)| text.clone())
    }
}

/// The names you gave `record`'s far-side speakers, moved to the numbers their voices have in
/// the new transcript's `turns`.
fn carry_names(turns: &[transcript::LabeledTurn], record: &mut MeetingRecord) {
    let label = |speaker: &str| {
        turns
            .iter()
            .find(|t| t.speaker_id == speaker && t.track == TurnTrack::Them)
            .map(|t| t.label)
    };
    naming::carry_names(record, label);
}

/// The far side's turns by voice, S1, S2 in the order they first speak, with the voices too little
/// to be someone in the call folded into the others, except those `named` and those the call
/// window showed as a person of their own over `spans`.
/// The speaker count is not capped by the invite list, since those invited are not always those
/// who speak. The model is loaded for this and let go after it; `step` gets the diarizer's
/// probabilities as each of its steps is read, and stops it by answering false.
fn far_side(
    models_dir: &Path,
    samples: &[i16],
    id: &str,
    named: &[&str],
    spans: &[screen_names::ScreenSpan],
    step: &mut dyn FnMut(&[f32]) -> bool,
) -> Result<Vec<DiarizedTurn>, String> {
    let mut diarizer = diarizer::Diarizer::load(models_dir, threads() as usize).map_err(|e| {
        format!(
            "Speaker separation could not run: {e}. Download it with `utter models pull {}`.",
            diarizer::MODEL.id
        )
    })?;
    let activity = diarizer
        .activity_as_read(samples, step)
        .map_err(|e| format!("Speaker separation failed: {e}."))?;
    drop(diarizer);
    // A voice with too little speech is kept when the window shows it as its own person.
    let (heard_turns, small) = speaker_activity::unfolded(
        &activity.probabilities,
        activity.frames,
        diarizer::SLOTS,
        named,
    );
    // A short voice the window shows as a person no other voice is, is someone in the call.
    let shown: Vec<String> = screen_names::voices_named(&heard_turns, spans)
        .into_iter()
        .filter(|speaker| small.contains(speaker))
        .collect();
    let never_fold: Vec<&str> = named
        .iter()
        .copied()
        .chain(shown.iter().map(String::as_str))
        .collect();
    let separated = speaker_activity::turns(
        &activity.probabilities,
        activity.frames,
        diarizer::SLOTS,
        &never_fold,
    );
    let theirs = transcript::merge_adjacent(&separated.turns, transcript::DEFAULT_MERGE_GAP);
    // What the model heard, for checking a call from the log alone.
    let heard = speaker_activity::voices(&activity.probabilities, activity.frames, diarizer::SLOTS);
    let mut kept: Vec<&str> = theirs.iter().map(|t| t.speaker_id.as_str()).collect();
    kept.sort_unstable();
    kept.dedup();
    tracing::info!(
        meeting = %id,
        "{}",
        speaker_activity::voices_line(
            &heard,
            kept.len(),
            shown.len(),
            separated.folded,
            samples.len() as f64 / slicing::SAMPLE_RATE
        )
    );
    Ok(theirs)
}

/// The meeting model: dictation's copy while it holds the same one, read at its threads, else a
/// copy of its own with [`threads`], freed when the transcript is done.
fn recognizer(
    speech: &asr::Shared,
    model_dir: &Path,
    read: asr::Read,
) -> Result<Arc<asr::Recognizer>, String> {
    if let Some(held) = speech.held_once_loaded(model_dir) {
        tracing::info!(model = %model_dir.display(), "meeting transcript shares the speech model");
        return Ok(held);
    }
    asr::Recognizer::load(model_dir, threads(), read)
        .map(Arc::new)
        .map_err(|e| format!("Transcription failed: {e}."))
}

/// The meeting model's spec, downloaded; else the reason and the command that fixes it.
pub(crate) fn meeting_model(
    models_dir: &Path,
    settings: &Settings,
) -> Result<&'static models::ModelSpec, String> {
    let id = settings.meeting_model.as_deref().ok_or(
        "No speech model is chosen for meetings: `utter config set meeting_model <id>` (`utter models list` names them).",
    )?;
    let spec = models::spec(id)
        .ok_or_else(|| format!("Utter does not offer the meeting model \u{201C}{id}\u{201D}; `utter models list` names those it does."))?;
    if !models::is_installed(models_dir, spec) {
        return Err(format!(
            "{} is not downloaded: `utter models pull {}`.",
            spec.label, spec.id
        ));
    }
    Ok(spec)
}

/// A half read whole as one turn, when it is long enough to read.
fn whole(words: &Words, samples: &[i16], id: &str) -> Result<Vec<TranscribedTurn>, String> {
    if samples.len() < slicing::MINIMUM_SAMPLES {
        return Ok(Vec::new());
    }
    let text = slicing::text(0..samples.len(), samples, words.limit(), |piece| {
        words.read(piece)
    })?;
    if text.is_empty() {
        return Ok(Vec::new());
    }
    Ok(vec![TranscribedTurn {
        speaker_id: id.to_owned(),
        start: 0.0,
        end: samples.len() as f64 / slicing::SAMPLE_RATE,
        text,
        track: if id == transcript::YOU_ID {
            TurnTrack::You
        } else {
            TurnTrack::Them
        },
    }])
}

/// The model that writes a meeting's words: the meeting model, or Qwen3-ASR in its helper.
enum Words<'a> {
    Meeting {
        recognizer: Arc<asr::Recognizer>,
        hotwords: asr::Hotwords,
    },
    Qwen {
        helper: &'a crate::meeting_words::WordsHelper,
        port: AtomicU16,
        models_dir: &'a Path,
        /// The terms, as Qwen's context text.
        context: Option<String>,
    },
}

impl Words<'_> {
    /// The model as the meeting record names it.
    fn model(&self, spec: &models::ModelSpec) -> MeetingModel {
        match self {
            Words::Meeting { .. } => {
                MeetingModel::new(spec.id, spec.label, MeetingModelPlace::ThisMac)
            }
            Words::Qwen { .. } => MeetingModel::new(
                qwen_words::MODEL_ID,
                qwen_words::LABEL,
                MeetingModelPlace::ThisMac,
            ),
        }
    }

    /// The longest piece read in one go.
    fn limit(&self) -> usize {
        match self {
            Words::Meeting { .. } => NEMOTRON_LIMIT,
            Words::Qwen { .. } => qwen_words::LIMIT_SAMPLES,
        }
    }

    /// How many turns are read at once: the helper reads one at a time.
    fn readers(&self) -> usize {
        match self {
            Words::Meeting { .. } => readers(),
            Words::Qwen { .. } => 1,
        }
    }

    fn read(&self, piece: &[f32]) -> Result<String, String> {
        match self {
            Words::Meeting {
                recognizer,
                hotwords,
            } => Ok(recognizer.read_meeting_piece(piece, hotwords)),
            Words::Qwen {
                helper,
                port,
                models_dir,
                context,
            } => helper
                .read(port.load(Ordering::Relaxed), piece, context.as_deref())
                .or_else(|why| {
                    // One more try with the helper started afresh: an hour of reads is not lost to
                    // one that stopped.
                    tracing::warn!(why, "a piece not read; the helper is started again");
                    let fresh = helper.restart(models_dir)?;
                    port.store(fresh, Ordering::Relaxed);
                    helper.read(fresh, piece, context.as_deref())
                }),
        }
    }
}

impl Drop for Words<'_> {
    /// Qwen's helper holds 2.5 GB, so it goes as soon as the words are read.
    fn drop(&mut self) {
        if let Words::Qwen { helper, .. } = self {
            helper.stop();
        }
    }
}

/// One turn's text, or why it could not be read; empty by default, for [`in_parallel`].
struct Read(Result<String, String>);

impl Default for Read {
    fn default() -> Self {
        Read(Ok(String::new()))
    }
}

/// The Script stage on one half's turns: each that Detect wrote in the wrong alphabet, or short in
/// Latin letters, read again as English and settled; a turn kept in Devanagari loses its stray
/// first word, and a turn left with no words is dropped. Returns how many were read again.
fn in_english(
    recognizer: &asr::Recognizer,
    hotwords: &asr::Hotwords,
    turns: &mut Vec<TranscribedTurn>,
    samples: &[i16],
) -> usize {
    let again: Vec<(usize, script::ReadAgain)> = turns
        .iter()
        .enumerate()
        .filter_map(|(at, turn)| {
            script::ReadAgain::of(&turn.text, turn.end - turn.start).map(|why| (at, why))
        })
        .collect();
    let english = in_parallel(&again, readers(), |&(at, _)| {
        let turn = &turns[at];
        let range = slicing::turn_range(turn.start, turn.end, samples.len());
        slicing::text(range, samples, NEMOTRON_LIMIT, |piece| {
            Ok::<_, std::convert::Infallible>(
                recognizer.read_meeting_piece_in_english(piece, hotwords),
            )
        })
        .unwrap_or_else(|never| match never {})
    });
    for ((at, why), english) in again.iter().zip(english) {
        let turn = &mut turns[*at];
        turn.text = why.settle(std::mem::take(&mut turn.text), english);
    }
    for turn in turns.iter_mut() {
        let kept = script::without_stray_start(&turn.text);
        if kept.len() != turn.text.len() {
            turn.text = kept.to_owned();
        }
    }
    turns.retain(|turn| !turn.text.is_empty());
    again.len()
}

/// `read` of each item, in their order, by up to `readers` threads at once, each taking the
/// next item not yet taken.
fn in_parallel<T: Sync, R: Send + Default>(
    items: &[T],
    readers: usize,
    read: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    if readers <= 1 || items.len() <= 1 {
        return items.iter().map(&read).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut results: Vec<R> = std::iter::repeat_with(R::default)
        .take(items.len())
        .collect();
    let read_each = || {
        let mut mine = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(at) else {
                return mine;
            };
            mine.push((at, read(item)));
        }
    };
    std::thread::scope(|scope| {
        let others: Vec<_> = (1..readers.min(items.len()))
            .map(|_| scope.spawn(read_each))
            .collect();
        let mut all = read_each();
        for other in others {
            match other.join() {
                Ok(theirs) => all.extend(theirs),
                // A reader that panicked panics the transcript, as one reader would.
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        for (at, result) in all {
            results[at] = result;
        }
    });
    results
}

/// How many turns are read at once on the one copy of the model: a third of the processors, one
/// to three.
fn readers() -> usize {
    let available = std::thread::available_parallelism().map_or(2, std::num::NonZero::get);
    (available / 3).clamp(1, 3)
}

/// The notes of the stages that ran, each once, as the transcript's notice.
fn notice(runs: &[MeetingStageRun]) -> Option<String> {
    let mut notes: Vec<&str> = Vec::new();
    for run in runs.iter().filter(|r| r.outcome == Outcome::Ran) {
        if let Some(note) = run.note.as_deref()
            && !notes.contains(&note)
        {
            notes.push(note);
        }
    }
    (!notes.is_empty()).then(|| notes.join(" "))
}

/// The Cleanup stage, by the writer `meeting_summary` names: each turn in Devanagari written in
/// Roman letters, kept when it sounds like what was heard. With no writer the stage passes its
/// turns through. The record holds the turns and the run.
fn in_roman(app: &AppHandle, dir: &Path, settings: &Settings, record: &mut MeetingRecord) {
    if settings.meeting_summary == MeetingSummarySource::Off {
        return;
    }
    let started = Instant::now();
    let mut turns = record.speaker_turns.clone().unwrap_or_default();
    let texts: Vec<&str> = turns.iter().map(|turn| turn.text.as_str()).collect();
    let requests = roman::requests(&texts);
    let wanted: usize = requests.iter().map(Vec::len).sum();
    if wanted == 0 {
        return;
    }
    let (mut model, mut written, done, mut failure, mut no_writer) =
        match Writer::new(app, settings) {
            Ok(writer) => {
                let (written, done, failure) = roman_pass(&writer, &requests, &mut turns);
                (writer.model(), written, done, failure, false)
            }
            Err(why) => {
                let model = match settings.meeting_summary {
                    MeetingSummarySource::Gemma => GemmaWriter::model(),
                    MeetingSummarySource::ClaudePlan => {
                        ClaudePlanWriter::named(&settings.claude_plan_model)
                    }
                    _ => MeetingModel::pass_through(),
                };
                (model, 0, 0, Some(why), true)
            }
        };
    // On the Claude plan, Gemma writes the turns Claude could not: not installed, signed out,
    // at the plan's limit, or too slow. The run says Gemma stood in, and why.
    let mut stood_in = None;
    if settings.meeting_summary == MeetingSummarySource::ClaudePlan
        && done < requests.len()
        && let Some(why) = failure.clone()
    {
        match GemmaWriter::new(app) {
            Ok(gemma) => {
                let gemma = Writer::Gemma(gemma);
                let (more, _, gemma_failure) = roman_pass(&gemma, &requests[done..], &mut turns);
                written += more;
                model = gemma.model();
                failure = gemma_failure;
                no_writer = false;
                stood_in = Some(why);
            }
            Err(gemma_why) => {
                failure = Some(format!("{why} Gemma could not stand in: {gemma_why}"))
            }
        }
    }
    let outcome = if no_writer {
        Outcome::Failed
    } else {
        Outcome::Ran
    };
    tracing::info!(meeting = %record.id, written, wanted, failure, "turns written in Roman letters");
    record.speaker_turns = Some(turns);
    // With no writer the note is only why; else what stayed in Devanagari, after Gemma's
    // stand-in when it stood in.
    let rest = if no_writer {
        failure
    } else {
        failure.map(|why| format!("The rest stay in Devanagari: {why}"))
    };
    let note = match stood_in {
        Some(why) => Some(stood_in_note(&why, rest.as_deref())),
        None => rest,
    };
    let run = MeetingStageRun {
        detail: (outcome == Outcome::Ran)
            .then(|| format!("{written} of {wanted} turns in Devanagari written in Roman letters")),
        note,
        ..MeetingStageRun::new(MeetingStage::Cleanup, model, outcome)
    };
    record.set_stage(timed(run, started));
    if outcome == Outcome::Ran {
        write(dir, record);
    }
}

/// Writes `requests`' turns in Roman letters with `writer`, in order. A request whose reply is
/// unusable leaves its turns as heard; any other failure, about the model itself, stops it. How many
/// turns changed, how many requests are done with, and why it stopped or the first unusable reply.
fn roman_pass(
    writer: &Writer,
    requests: &[Vec<usize>],
    turns: &mut [transcript::LabeledTurn],
) -> (usize, usize, Option<String>) {
    let (mut written, mut unusable) = (0, None);
    for (done, request) in requests.iter().enumerate() {
        let lines: Vec<&str> = request.iter().map(|&at| turns[at].text.as_str()).collect();
        let reply = match writer.ask(&roman::prompt(&lines)) {
            Ok(reply) => reply,
            Err(why) if why.is_about_the_reply() => {
                tracing::warn!(%why, turns = request.len(), "turns left as heard");
                unusable.get_or_insert_with(|| why.to_string());
                continue;
            }
            Err(why) => return (written, done, Some(why.to_string())),
        };
        for (&at, rewrite) in request.iter().zip(roman::lines(&reply, request.len())) {
            let heard = std::mem::take(&mut turns[at].text);
            let settled = roman::settle(heard.clone(), rewrite);
            written += usize::from(settled != heard);
            turns[at].text = settled;
        }
    }
    (written, requests.len(), unusable)
}

/// The Summary stage, when `meeting_summary` names a writer; the record holds what it wrote and
/// its run.
fn write_up(
    app: &AppHandle,
    dir: &Path,
    settings: &Settings,
    terms: &[String],
    record: &mut MeetingRecord,
) {
    let started = Instant::now();
    // The summary is written without the turns said while dictating.
    let text = record.summary_text();
    let turns = transcript::for_summary(&record.speaker_turns.clone().unwrap_or_default());
    let note_lines = record.note_lines.clone();
    let said = record.said_lines();
    let source = WriteUpSource {
        text: &text,
        notes: record.notes.as_deref(),
        note_lines: note_lines.as_deref(),
        said: &said,
        turns: &turns,
        title_may_be_written: record.title_may_be_written(),
        vocabulary: terms,
        day: Some(crate::meeting_tasks::local_day(record)),
    };
    let (write_up, run) = match settings.meeting_summary {
        MeetingSummarySource::Off => {
            let run = MeetingStageRun {
                note: Some(
                    "no summary model is chosen: `utter config set meeting_summary cloud` or \
                     `gemma-4-e4b`"
                        .into(),
                ),
                ..MeetingStageRun::new(
                    MeetingStage::Summary,
                    MeetingModel::pass_through(),
                    Outcome::Skipped,
                )
            };
            (summary::MeetingWriteUp::default(), run)
        }
        MeetingSummarySource::Cloud | MeetingSummarySource::Gemma => {
            let writer = Writer::new(app, settings);
            let fallback = match settings.meeting_summary {
                MeetingSummarySource::Gemma => GemmaWriter::model(),
                _ => MeetingModel::pass_through(),
            };
            written_up(writer, fallback, source, dir, record)
        }
        // Claude on the plan, and Gemma when Claude cannot be reached: not installed, signed
        // out, at the plan's limit, or too slow. The run says Gemma stood in, and why.
        MeetingSummarySource::ClaudePlan => {
            let claude = ClaudePlanWriter::named(&settings.claude_plan_model);
            let writer = ClaudePlanWriter::new(settings).map(Writer::ClaudePlan);
            let (write_up, run) = written_up(writer, claude, source, dir, record);
            if run.outcome != Outcome::Failed {
                crate::claude_login::noted(false);
                (write_up, run)
            } else {
                let why = run.note.clone().unwrap_or_default();
                let signed_out = crate::claude_login::is_signed_out(&why);
                crate::claude_login::noted(signed_out);
                match GemmaWriter::new(app) {
                    Ok(gemma) => {
                        let (write_up, mut stood_in) = written_up(
                            Ok(Writer::Gemma(gemma)),
                            GemmaWriter::model(),
                            source,
                            dir,
                            record,
                        );
                        stood_in.note = Some(stood_in_note(&why, stood_in.note.as_deref()));
                        stood_in.stood_in = Some(StoodIn {
                            why: why.trim().to_owned(),
                            signed_out,
                        });
                        (write_up, stood_in)
                    }
                    Err(gemma_why) => {
                        let run = MeetingStageRun {
                            note: Some(format!("{why} Gemma could not stand in: {gemma_why}")),
                            ..run
                        };
                        (write_up, run)
                    }
                }
            }
        }
    };
    record.apply(&write_up);
    record.summary_failure = (run.outcome == Outcome::Failed)
        .then(|| run.note.clone())
        .flatten();
    record.set_summary_stage(timed(run, started));
    write(dir, record);
}

/// One write-up by `writer`, or the run that says why it could not write; `model` names the
/// run when there is no writer.
fn written_up(
    writer: Result<Writer, String>,
    model: MeetingModel,
    source: WriteUpSource<'_>,
    dir: &Path,
    record: &MeetingRecord,
) -> (summary::MeetingWriteUp, MeetingStageRun) {
    let ready = writer.as_ref().map(|_| ()).map_err(String::clone);
    let model = writer.as_ref().map_or(model, Writer::model);
    let fits = |prompt: &summary::MeetingPrompt| writer.as_ref().is_ok_and(|w| w.fits(prompt));
    let mut ask = |prompt: &summary::MeetingPrompt| match &writer {
        Ok(writer) => writer.ask(prompt),
        Err(why) => Err(SummaryError::Failed(why.clone())),
    };
    let mut saved = record.clone();
    let mut progress = |so_far: &summary::MeetingWriteUp| {
        saved.apply(so_far);
        write(dir, &saved);
    };
    let part_limit = writer
        .as_ref()
        .map_or(summary::CHUNK_LIMIT, Writer::part_limit);
    let (write_up, run) = summary::write_up(
        source,
        &model,
        ready,
        &fits,
        part_limit,
        &mut ask,
        &mut |seconds| std::thread::sleep(Duration::from_secs_f64(seconds)),
        &mut progress,
    );
    (write_up, run)
}

/// The note on a summary Gemma wrote because Claude could not: why, then Gemma's own note.
fn stood_in_note(claude_why: &str, gemma_note: Option<&str>) -> String {
    let said = format!(
        "Claude could not be reached, so Gemma wrote this: {}",
        claude_why.trim()
    );
    match gemma_note {
        Some(note) => format!("{said} {note}"),
        None => said,
    }
}

/// Who writes a meeting's summary, as `meeting_summary` names it.
pub(crate) enum Writer {
    Cloud(CloudWriter),
    Gemma(GemmaWriter),
    ClaudePlan(ClaudePlanWriter),
}

impl Writer {
    /// The writer `settings` names, or why it cannot write.
    pub(crate) fn new(app: &AppHandle, settings: &Settings) -> Result<Self, String> {
        match settings.meeting_summary {
            MeetingSummarySource::Gemma => GemmaWriter::new(app).map(Self::Gemma),
            MeetingSummarySource::ClaudePlan => {
                ClaudePlanWriter::new(settings).map(Self::ClaudePlan)
            }
            _ => CloudWriter::new(settings).map(Self::Cloud),
        }
    }

    fn model(&self) -> MeetingModel {
        match self {
            Self::Cloud(writer) => writer.model(),
            Self::Gemma(_) => GemmaWriter::model(),
            Self::ClaudePlan(writer) => writer.model(),
        }
    }

    /// Whether one request fits the model's context; a cloud model, and Claude on the plan,
    /// are taken to hold what they are sent.
    pub(crate) fn fits(&self, prompt: &summary::MeetingPrompt) -> bool {
        match self {
            Self::Cloud(_) | Self::ClaudePlan(_) => true,
            Self::Gemma(_) => summary::fits_helper(prompt),
        }
    }

    /// The most characters of a meeting the summary reads in one request: a part of 12,000 for
    /// Gemma and a cloud model of unknown size, the whole meeting for Claude on the plan.
    pub(crate) fn part_limit(&self) -> usize {
        match self {
            Self::Cloud(_) | Self::Gemma(_) => summary::CHUNK_LIMIT,
            Self::ClaudePlan(_) => summary::WHOLE_MEETING_LIMIT,
        }
    }

    pub(crate) fn ask(&self, prompt: &summary::MeetingPrompt) -> Result<String, SummaryError> {
        match self {
            Self::Cloud(writer) => writer.ask(prompt),
            Self::Gemma(writer) => writer.ask(prompt),
            Self::ClaudePlan(writer) => writer.ask(prompt),
        }
    }
}

/// Gemma 4 E4B on the meeting summary's helper.
pub(crate) struct GemmaWriter {
    helper: Arc<SummaryHelper>,
    models: std::path::PathBuf,
    client: reqwest::blocking::Client,
}

impl GemmaWriter {
    /// The writer, or why it cannot write: Gemma not downloaded. Never another model.
    pub(crate) fn new(app: &AppHandle) -> Result<Self, String> {
        let models = app.state::<Arc<Meetings>>().models().to_owned();
        if !summary_model::is_downloaded(&models) {
            return Err(format!(
                "{} is not downloaded: `utter models pull {}`.",
                summary_model::NAME,
                summary_model::ID
            ));
        }
        Ok(Self {
            helper: Arc::clone(&app.state::<Arc<SummaryHelper>>()),
            models,
            client: cleanup::client(),
        })
    }

    /// Named as the meeting record names it: `gemma-4-e4b`, "Gemma 4 E4B on this Mac" (this PC
    /// on Windows).
    fn model() -> MeetingModel {
        MeetingModel::new(
            summary_model::ID,
            &format!("{} on {}", summary_model::NAME, this_computer()),
            MeetingModelPlace::ThisMac,
        )
    }

    /// One request's raw reply; the first one's wait includes loading the model.
    pub(crate) fn ask(&self, prompt: &summary::MeetingPrompt) -> Result<String, SummaryError> {
        let mut helper = self.helper.lock();
        if self.helper.exiting.load(Ordering::SeqCst) {
            return Err(SummaryError::Failed("Utter is quitting.".into()));
        }
        let port = helper
            .ensure(&summary_model::helper_model(&self.models))
            .map_err(|error| {
                SummaryError::Failed(format!("{}.", capitalized(&error.to_string())))
            })?;
        let reply = cleanup::chat_within(
            &self.client,
            &format!("http://127.0.0.1:{port}/v1/chat/completions"),
            "",
            summary_model::ID,
            &prompt.system,
            &prompt.user,
            0.0,
            SUMMARY_TIMEOUT,
            Some(reply_budget(prompt, MeetingModelPlace::ThisMac)),
        );
        helper.touch();
        reply.map_err(|error| match error {
            cleanup::CleanupError::TimedOut => SummaryError::Failed(format!(
                "{} on {} didn\u{2019}t answer within {} s. Try again, or choose another model.",
                summary_model::NAME,
                this_computer(),
                SUMMARY_TIMEOUT.as_secs()
            )),
            cleanup::CleanupError::Truncated => SummaryError::CutOff,
            other => SummaryError::Failed(failed(
                &format!("{} on {}", summary_model::NAME, this_computer()),
                &other,
            )),
        })
    }
}

/// `text` with its first letter capitalized.
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// The cloud provider cleanup names, as the meeting summary's writer.
pub(crate) struct CloudWriter {
    client: reqwest::blocking::Client,
    url: String,
    key: String,
    model: String,
    provider: String,
}

impl CloudWriter {
    /// The writer, or why it cannot write: no address, model or key.
    fn new(settings: &Settings) -> Result<Self, String> {
        let base = settings
            .cloud_address()
            .map_err(|why| format!("The summary needs a cloud provider ({why})."))?;
        let model = settings.cloud_model.trim();
        if model.is_empty() {
            return Err(
                "The summary needs a cloud model: `utter config set cloud_model <model>`.".into(),
            );
        }
        let key = match secrets::load(&base) {
            Ok(Some(key)) => key,
            Ok(None) => {
                return Err(
                    "The summary needs the provider's API key: `utter key set <provider>`.".into(),
                );
            }
            Err(error) => return Err(error.to_string()),
        };
        Ok(Self {
            client: cleanup::cloud_client(),
            url: providers::chat_endpoint(&base),
            key,
            model: model.to_owned(),
            provider: engine_label::provider_name(&base),
        })
    }

    /// Named as the meeting record names a cloud summary model:
    /// `cloud:<provider>|<model>`, "<model> on <Provider>".
    fn model(&self) -> MeetingModel {
        MeetingModel::new(
            &format!("cloud:{}|{}", self.provider.to_lowercase(), self.model),
            &format!("{} on {}", self.model, self.provider),
            MeetingModelPlace::Cloud,
        )
    }

    /// One request's raw reply.
    fn ask(&self, prompt: &summary::MeetingPrompt) -> Result<String, SummaryError> {
        cleanup::cloud_chat(
            &self.client,
            &self.url,
            &self.key,
            &self.model,
            &prompt.system,
            &prompt.user,
            0.0,
            SUMMARY_TIMEOUT,
            Some(reply_budget(prompt, MeetingModelPlace::Cloud)),
        )
        .map_err(|error| match error.error {
            // A per-minute limit with its wait: the summary waits it out.
            cleanup::CleanupError::Status(429) if error.retry_after.is_some() => {
                SummaryError::RateLimited {
                    place: self.provider.clone(),
                    model: self.model.clone(),
                    retry_after: error.retry_after.unwrap_or_default(),
                }
            }
            cleanup::CleanupError::TimedOut => SummaryError::Failed(format!(
                "{} didn\u{2019}t answer within {} s. Try again, or choose another model.",
                self.model,
                SUMMARY_TIMEOUT.as_secs()
            )),
            cleanup::CleanupError::Status(429) => SummaryError::Failed(format!(
                "{} is limiting {} for now; try again later.",
                self.provider, self.model
            )),
            cleanup::CleanupError::Truncated => SummaryError::CutOff,
            other => SummaryError::Failed(failed(&self.provider, &other)),
        })
    }
}

/// The API variables that would make Claude Code bill an API key instead of the plan's login,
/// removed from its environment.
const CLAUDE_API_VARIABLES: [&str; 3] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
];

/// How long one `claude -p` call may take before it is stopped.
const CLAUDE_PLAN_TIMEOUT: Duration = Duration::from_secs(180);

/// Claude Code (the `claude` program installed and signed in on this computer), on the
/// person's own Claude plan: one `claude -p` per request, with no tools, settings or MCP
/// servers.
pub(crate) struct ClaudePlanWriter {
    program: std::path::PathBuf,
    model: String,
    /// Why the first request failed when none has worked yet: Claude cannot be reached, so
    /// later requests fail at once with it instead of each waiting out its own failure.
    unreachable: Mutex<Option<String>>,
    /// Whether any request has had its reply.
    reached: AtomicBool,
}

impl ClaudePlanWriter {
    /// The writer, or why it cannot write: `claude` in none of its places.
    fn new(settings: &Settings) -> Result<Self, String> {
        let program = utter_common::agents::claude_program().ok_or(
            "Claude Code is not installed: see https://code.claude.com, then sign in with \
             `claude auth login`.",
        )?;
        Ok(Self::at(program, &settings.claude_plan_model))
    }

    fn at(program: std::path::PathBuf, model: &str) -> Self {
        Self {
            program,
            model: model.to_owned(),
            unreachable: Mutex::new(None),
            reached: AtomicBool::new(false),
        }
    }

    fn model(&self) -> MeetingModel {
        Self::named(&self.model)
    }

    /// Named as the meeting record names it: `claude-plan|<model>`, "<Model> on your Claude
    /// plan".
    fn named(model: &str) -> MeetingModel {
        MeetingModel::new(
            &format!("claude-plan|{model}"),
            &format!("{} on your Claude plan", claude_model_name(model)),
            MeetingModelPlace::Cloud,
        )
    }

    /// One request's raw reply, from a `claude -p` run in an empty folder of its own; once the
    /// first request has failed with none answered, every later one fails with its reason.
    fn ask(&self, prompt: &summary::MeetingPrompt) -> Result<String, SummaryError> {
        let gave_up = self
            .unreachable
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(why) = gave_up {
            return Err(SummaryError::Failed(why));
        }
        let reply = self.asked(prompt);
        match &reply {
            Ok(_) => self.reached.store(true, Ordering::Relaxed),
            Err(SummaryError::Failed(why)) if !self.reached.load(Ordering::Relaxed) => {
                *self
                    .unreachable
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(why.clone());
            }
            Err(_) => {}
        }
        reply
    }

    fn asked(&self, prompt: &summary::MeetingPrompt) -> Result<String, SummaryError> {
        let dir = empty_folder().map_err(|error| {
            SummaryError::Failed(format!(
                "Claude Code\u{2019}s folder could not be made: {error}."
            ))
        })?;
        let system_file = cfg!(windows).then(|| dir.join(SYSTEM_PROMPT_FILE));
        let ran = match &system_file {
            Some(file) => std::fs::write(file, &prompt.system).map_err(|error| {
                SummaryError::Failed(format!(
                    "Claude Code\u{2019}s instructions could not be written: {error}."
                ))
            }),
            None => Ok(()),
        }
        .and_then(|()| {
            run_within(
                claude_call(
                    &self.program,
                    &self.model,
                    prompt,
                    &dir,
                    system_file.as_deref(),
                ),
                CLAUDE_PLAN_TIMEOUT,
            )
        });
        let _ = std::fs::remove_dir_all(&dir);
        let ran = ran?;
        claude_reply(ran.exited_ok, &ran.stdout, &ran.stderr)
    }
}

/// "Claude Sonnet 5.5" for `claude-sonnet-5-5`: each word capitalized, a version's numbers
/// joined by points.
fn claude_model_name(id: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut version: Vec<&str> = Vec::new();
    for part in id.split('-') {
        if (1..=2).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()) {
            version.push(part);
            continue;
        }
        if !version.is_empty() {
            words.push(version.join("."));
            version.clear();
        }
        words.push(capitalized(part));
    }
    if !version.is_empty() {
        words.push(version.join("."));
    }
    words.join(" ")
}

/// A new empty folder under the temporary folder, for one `claude -p` to run in, so no
/// project's `CLAUDE.md` or `.mcp.json` joins in. On Windows it also holds the system prompt.
fn empty_folder() -> std::io::Result<std::path::PathBuf> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("utter-claude-{}-{n}", std::process::id()));
    // Fails if it is there already, so it is always empty.
    std::fs::create_dir(&dir)?;
    Ok(dir)
}

/// One `claude -p` call: the command, and what goes to it on stdin.
struct ClaudeCall {
    command: std::process::Command,
    input: String,
}

/// The file in the call's folder that holds the system prompt on Windows. There `claude.cmd`, as
/// npm installs Claude Code, runs through `cmd.exe`, whose command line takes no line break and
/// stops at 8,191 characters, so the prompt cannot go as an argument.
const SYSTEM_PROMPT_FILE: &str = "system-prompt.txt";

/// The call for `prompt`: the system prompt as an argument, or read from `system_file` when
/// one is given; the request on stdin; run in `dir` with the API variables removed so it uses
/// the plan's login.
fn claude_call(
    program: &Path,
    model: &str,
    prompt: &summary::MeetingPrompt,
    dir: &Path,
    system_file: Option<&Path>,
) -> ClaudeCall {
    use std::process::Stdio;
    let mut command = std::process::Command::new(program);
    command.args(["-p", "--output-format", "json", "--model", model]);
    match system_file {
        Some(file) => command.arg("--system-prompt-file").arg(file),
        None => command.args(["--system-prompt", &prompt.system]),
    };
    command
        .args([
            "--tools",
            "",
            "--setting-sources",
            "",
            "--strict-mcp-config",
        ])
        .arg("--no-session-persistence")
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in CLAUDE_API_VARIABLES {
        command.env_remove(name);
    }
    ClaudeCall {
        command,
        input: prompt.user.clone(),
    }
}

/// What a finished `claude` call left.
struct Ran {
    exited_ok: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// How long what `claude` wrote may take to arrive once it has exited. Its own output is in the
/// pipe by then; past this, a program it left running still holds the pipe open.
const LAST_OUTPUT_WAIT: Duration = Duration::from_secs(2);

/// What a program writes to one pipe, read on a thread of its own.
struct Output {
    bytes: Arc<Mutex<Vec<u8>>>,
    ended: std::sync::mpsc::Receiver<()>,
}

impl Output {
    fn read(pipe: Option<impl std::io::Read + Send + 'static>) -> Self {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let (done, ended) = std::sync::mpsc::channel();
        let kept = Arc::clone(&bytes);
        std::thread::spawn(move || {
            let mut piece = [0; 8192];
            if let Some(mut pipe) = pipe {
                while let Ok(count @ 1..) = pipe.read(&mut piece) {
                    kept.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .extend_from_slice(&piece[..count]);
                }
            }
            let _ = done.send(());
        });
        Self { bytes, ended }
    }

    /// Everything written, waiting until `by` at most for the pipe to close.
    fn take(self, by: Instant) -> Vec<u8> {
        let _ = self
            .ended
            .recv_timeout(by.saturating_duration_since(Instant::now()));
        std::mem::take(&mut *self.bytes.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Runs `call`, its input written and its output read on threads of their own, stopping it
/// after `limit`: on Windows with every process it started (`claude.cmd` runs `node`), and so
/// too when the app quits while it runs.
fn run_within(mut call: ClaudeCall, limit: Duration) -> Result<Ran, SummaryError> {
    use std::io::Write;
    let mut tree = process_tree::Tree::spawn(&mut call.command).map_err(|error| {
        SummaryError::Failed(format!("Claude Code could not be started: {error}."))
    })?;
    let child = tree.child();
    let stdin = child.stdin.take();
    let input = std::mem::take(&mut call.input);
    // Dropping stdin when written closes it, so `claude` reads to its end.
    // Not waited for: it ends with the pipe.
    std::thread::spawn(move || {
        if let Some(mut stdin) = stdin {
            let _ = stdin.write_all(input.as_bytes());
        }
    });
    let stdout = Output::read(child.stdout.take());
    let stderr = Output::read(child.stderr.take());
    let started = Instant::now();
    let status = loop {
        match tree.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < limit => std::thread::sleep(Duration::from_millis(100)),
            outcome => {
                tree.kill();
                return Err(SummaryError::Failed(match outcome {
                    Err(error) => format!("Claude Code could not be waited on: {error}."),
                    _ => format!("Claude Code did not answer in {} s.", limit.as_secs()),
                }));
            }
        }
    };
    let by = Instant::now() + LAST_OUTPUT_WAIT;
    Ok(Ran {
        exited_ok: status.success(),
        stdout: stdout.take(by),
        stderr: stderr.take(by),
    })
}

/// The reply in `claude -p --output-format json`'s output, or why there is none in Claude
/// Code's own words. A plan's limit is a failure, never a wait: it lasts hours.
fn claude_reply(exited_ok: bool, stdout: &[u8], stderr: &[u8]) -> Result<String, SummaryError> {
    #[derive(serde::Deserialize)]
    struct Reply {
        is_error: bool,
        result: Option<String>,
        subtype: Option<String>,
    }
    let unread = || SummaryError::Failed("Claude Code\u{2019}s reply could not be read.".into());
    let said = |words: &str| SummaryError::Failed(format!("Claude Code: {}", words.trim()));
    let stderr = String::from_utf8_lossy(stderr);
    match serde_json::from_slice::<Reply>(stdout) {
        Ok(Reply {
            is_error: false,
            result: Some(result),
            ..
        }) if exited_ok => Ok(result),
        Ok(reply) if reply.is_error || !exited_ok => {
            let words = [
                reply.result.as_deref(),
                Some(&*stderr),
                reply.subtype.as_deref(),
            ]
            .into_iter()
            .flatten()
            .find(|words| !words.trim().is_empty());
            Err(words.map_or_else(unread, said))
        }
        Ok(_) => Err(unread()),
        Err(_) if !exited_ok && !stderr.trim().is_empty() => Err(said(&stderr)),
        Err(_) => Err(unread()),
    }
}

/// The most tokens one reply may take: what the request is written for, which `fits_helper`
/// keeps room for in Gemma's context, and for a cloud model room to think as well.
fn reply_budget(prompt: &summary::MeetingPrompt, place: MeetingModelPlace) -> u32 {
    match place {
        MeetingModelPlace::Cloud => prompt.response_tokens + CLOUD_REASONING_ROOM,
        _ => prompt.response_tokens,
    }
}

/// Why a summary request to `who` failed, in the summary's words rather than cleanup's.
fn failed(who: &str, error: &cleanup::CleanupError) -> String {
    use cleanup::CleanupError;
    match error {
        CleanupError::Status(code @ (401 | 403)) => format!(
            "{who} refused the API key (HTTP {code}); `utter key set <provider>` sets it again."
        ),
        CleanupError::Status(code) => format!("{who} answered HTTP {code}."),
        CleanupError::Request(why) => format!("{who} could not be reached: {why}."),
        CleanupError::Answer(why) => format!("{who}\u{2019}s answer could not be read: {why}."),
        CleanupError::TimedOut => format!("{who} didn\u{2019}t answer in time."),
        CleanupError::Truncated => {
            format!("{who}\u{2019}s answer was cut off at its length limit.")
        }
        CleanupError::Empty => format!("{who} answered with nothing."),
    }
}

/// The person's dictionary terms, for the summary's instructions.
fn vocabulary(app: &AppHandle) -> Vec<String> {
    let document = app.state::<Arc<DictionaryStore>>().get();
    export::vocabulary_terms(&document.entries)
        .into_iter()
        .map(str::to_owned)
        .collect()
}

/// Half the processors, one to four, for the meeting model.
pub(crate) fn threads() -> u32 {
    let available = std::thread::available_parallelism().map_or(2, std::num::NonZero::get);
    u32::try_from(available / 2).unwrap_or(4).clamp(1, 4)
}

fn timed(run: MeetingStageRun, started: Instant) -> MeetingStageRun {
    MeetingStageRun {
        seconds: Some(started.elapsed().as_secs_f64()),
        ..run
    }
}

/// A half as 16 kHz mono samples, 16-bit as its file has them: as floats, a three-hour call's two
/// halves would take 1.4 GB rather than 0.7.
pub(crate) fn read_half(path: &Path) -> Result<Vec<i16>, hound::Error> {
    hound::WavReader::open(path)?.samples::<i16>().collect()
}

/// The record of the meeting `id`.
pub(crate) fn read_record(dir: &Path, id: &str) -> Result<MeetingRecord, String> {
    let path = dir.join(stamp::record_file_name(id));
    let text = std::fs::read_to_string(&path)
        .map_err(|_| format!("No meeting \u{201C}{id}\u{201D} in {}.", dir.display()))?;
    MeetingRecord::from_json(&text)
        .ok_or_else(|| format!("{} does not read as a meeting.", path.display()))
}

/// When the meeting started, in this computer's time.
fn started_local_time(record: &MeetingRecord) -> String {
    crate::answers::local_time(record.started_at * 1000)
}

/// The meeting as Markdown, as the file beside its record has it.
pub(crate) fn markdown_of(record: &MeetingRecord) -> String {
    markdown::markdown(record, &started_local_time(record))
}

/// The record, and the meeting as Markdown beside it; nothing once Utter is quitting, whose
/// records the quit wrote last.
pub(crate) fn write(dir: &Path, record: &MeetingRecord) {
    write_ups().write(dir, record);
}

/// Writes the record and its Markdown.
pub(crate) fn written(dir: &Path, record: &MeetingRecord) {
    let path = dir.join(stamp::record_file_name(&record.id));
    if let Err(error) = crate::folders::write_record(&path, record) {
        tracing::error!(%error, file = %path.display(), "meeting record not written");
    }
    let path = dir.join(markdown::file_name(&record.id));
    if let Err(error) = crate::meeting::write_whole(
        &path,
        &markdown::markdown(record, &started_local_time(record)),
    ) {
        tracing::error!(%error, file = %path.display(), "meeting Markdown not written");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Items read by several readers come back in their order, each read once.
    #[test]
    fn turns_read_in_parallel_keep_their_order() {
        let items: Vec<usize> = (0..50).collect();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        for readers in [1, 2, 3, 8] {
            calls.store(0, Ordering::SeqCst);
            let read = in_parallel(&items, readers, |&n| {
                calls.fetch_add(1, Ordering::SeqCst);
                format!("turn {n}")
            });
            assert_eq!(
                read,
                items
                    .iter()
                    .map(|n| format!("turn {n}"))
                    .collect::<Vec<_>>()
            );
            assert_eq!(calls.load(Ordering::SeqCst), items.len());
        }
        assert!(in_parallel(&[] as &[usize], 3, |_| String::new()).is_empty());
    }

    /// The speech stages on a recorded meeting copied into `UTTER_TEST_MEETINGS` (its record and
    /// halves), with the models in `UTTER_TEST_MODELS`: the far side's voices come back as
    /// S1, S2, … and the record and Markdown are written beside the copy.
    /// `UTTER_TEST_MEETINGS=<dir> UTTER_TEST_MODELS=<dir> UTTER_TEST_MEETING=<id>
    /// cargo test -p utter-app --release -- --ignored a_recorded_far_side`
    #[test]
    #[ignore = "needs a copied meeting and the downloaded models"]
    fn a_recorded_far_side_is_told_apart_by_voice() {
        let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
        let (dir, models_dir, id) = (
            std::path::PathBuf::from(var("UTTER_TEST_MEETINGS")),
            std::path::PathBuf::from(var("UTTER_TEST_MODELS")),
            var("UTTER_TEST_MEETING"),
        );
        let settings = Settings {
            meeting_model: Some("nemotron-3.5-1120ms".to_owned()),
            ..Settings::default()
        };
        let mut record = read_record(&dir, &id).expect("the copied record");
        transcribe(
            &dir,
            &models_dir,
            &asr::Shared::default(),
            &settings,
            &[],
            None,
            &mut record,
            &mut Vec::new(),
        )
        .expect("the transcript");
        write(&dir, &record);
        let turns = record.speaker_turns.clone().unwrap_or_default();
        let mut far: Vec<&str> = turns
            .iter()
            .filter(|t| t.track == TurnTrack::Them)
            .map(|t| t.speaker_id.as_str())
            .collect();
        far.sort_unstable();
        far.dedup();
        assert!(far.len() >= 2, "far-side speakers: {far:?}");
        assert!(far.iter().all(|id| id.starts_with('S')));
    }

    /// Transcribe Again that fails before any audio is read keeps the write-up it had, and says
    /// how far it got; one that succeeds keeps the old summary until a new one is written.
    #[test]
    fn transcribing_again_keeps_the_write_up_until_a_new_one_is_made() {
        use utter_core::meetings::summary::MeetingSummary;
        let mut record = MeetingRecord::new_call("m".into(), 0);
        record.status = Status::Done;
        record.summary = Some(MeetingSummary {
            points: vec!["Ship Friday".into()],
            action_items: Vec::new(),
            gist: None,
            ..MeetingSummary::default()
        });
        record.set_pipeline_stages(vec![MeetingStageRun::new(
            MeetingStage::Recognition,
            MeetingModel::pass_through(),
            Outcome::Ran,
        )]);
        let mut failed = record.clone();
        transcribed(
            &mut failed,
            Err("Nemotron English is not downloaded.".into()),
            vec![MeetingStageRun::pass_through(MeetingStage::Noise)],
        );
        assert_eq!(failed.status, Status::Failed);
        assert_eq!(failed.summary, record.summary, "the write-up stays");
        let stages: Vec<MeetingStage> = failed.stages.iter().map(|r| r.stage).collect();
        assert_eq!(
            stages,
            [MeetingStage::Noise],
            "the runs this time, not the last"
        );

        let mut done = record.clone();
        done.summary_failure = Some("the provider is down".into());
        transcribed(&mut done, Ok(()), Vec::new());
        assert_eq!(done.status, Status::Done);
        assert_eq!(
            done.summary, record.summary,
            "kept until a new one is written"
        );
        assert_eq!(done.summary_failure, None);
    }

    /// At quit, a meeting being transcribed is failed and one having its summary written says it
    /// was not, each keeping its write-up, as the next launch leaves them; one waiting to be
    /// transcribed again is as it was, and nothing is written over them after.
    #[test]
    fn a_quit_says_what_was_being_written_up_and_nothing_is_written_after() {
        use utter_core::meetings::record::SUMMARY_CUT_SHORT;
        use utter_core::meetings::summary::MeetingSummary;
        let dir = std::env::temp_dir().join(format!("utter-quit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("meetings folder");
        let summary = Some(MeetingSummary {
            points: vec!["Ship Friday".into()],
            action_items: Vec::new(),
            gist: None,
            ..MeetingSummary::default()
        });
        let mut transcribing = MeetingRecord::new_call("a".into(), 0);
        transcribing.status = Status::Transcribing;
        transcribing.summary = summary.clone();
        let mut summarising = MeetingRecord::new_call("b".into(), 0);
        summarising.status = Status::Done;
        summarising.summary_failure = Some(SUMMARY_UNDER_WAY.into());
        let mut waiting = MeetingRecord::new_call("c".into(), 0);
        waiting.status = Status::Done;
        for record in [&transcribing, &summarising, &waiting] {
            written(&dir, record);
        }
        let mut write_ups = WriteUps {
            asked: vec!["a".into(), "b".into(), "c".into()],
            quitting: false,
        };
        write_ups.quit(&dir);
        let read = |id: &str| read_record(&dir, id).expect("the record");
        let (a, b, c) = (read("a"), read("b"), read("c"));
        assert_eq!(a.status, Status::Failed);
        assert_eq!(
            a.failure.as_deref(),
            Some("Utter quit before the transcript was finished.")
        );
        assert_eq!(a.summary, summary, "the write-up from before stays");
        assert_eq!(b.status, Status::Done);
        assert_eq!(b.summary_failure.as_deref(), Some(SUMMARY_CUT_SHORT));
        assert_eq!((c.status, c.summary_failure), (Status::Done, None));
        assert!(
            std::fs::read_to_string(dir.join(markdown::file_name("a")))
                .is_ok_and(|text| text.contains("Utter quit before the transcript was finished.")),
            "the Markdown says so too"
        );
        // The next launch has nothing left to settle.
        assert_eq!(a.clone().settled(None), a);
        assert_eq!(b.clone().settled(None), b);
        // The transcript's thread, still going, writes nothing over them.
        write_ups.write(&dir, &transcribing);
        assert_eq!(read("a").status, Status::Failed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With the meeting model there but no Silero VAD, the transcript says so before it reads
    /// any audio: here there is none to read, which would otherwise be the error.
    #[test]
    fn speech_detection_is_checked_before_any_audio_is_read() {
        let dir = std::env::temp_dir().join(format!("utter-no-vad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let spec = models::spec("nemotron-3.5-1120ms").expect("in the catalog");
        let model = models::model_dir(&dir, spec);
        std::fs::create_dir_all(&model).expect("model folder");
        for name in ["encoder.onnx", "decoder.onnx", "joiner.onnx", "tokens.txt"] {
            std::fs::write(model.join(name), "").expect("stand-in");
        }
        std::fs::write(model.join("utter-x-package.sha256"), spec.sha256).expect("marker");
        let settings = Settings {
            meeting_model: Some(spec.id.to_owned()),
            ..Settings::default()
        };
        let mut record = MeetingRecord::new_call("m".into(), 0);
        let mut runs = Vec::new();
        let made = transcribe(
            &dir,
            &dir,
            &asr::Shared::default(),
            &settings,
            &[],
            None,
            &mut record,
            &mut runs,
        );
        assert_eq!(
            made,
            Err(
                "Speech detection is not downloaded: `utter models pull silero-vad-v6.2.1`.".into()
            )
        );
        assert_eq!(runs.len(), 1, "the noise stage only");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Removing Gemma stops its helper and leaves summaries able to start it again; only the
    /// quit keeps it stopped.
    #[test]
    fn the_summary_helper_stopped_starts_again_until_the_quit() {
        let dir = std::env::temp_dir().join(format!("utter-summary-helper-{}", std::process::id()));
        let helper = SummaryHelper::new(None, &dir, || false);
        helper.stop();
        assert!(!helper.exiting.load(Ordering::SeqCst));
        helper.quit();
        assert!(helper.exiting.load(Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A note typed on the live view after Stop reaches the record; a line already filled in
    /// keeps its words.
    #[test]
    fn notes_typed_after_stop_reach_the_record() {
        let hub = Hub::default();
        hub.begin(
            "m",
            "Call",
            None,
            String::new(),
            vec!["agenda".into()],
            Duration::ZERO,
        );
        let mut record = MeetingRecord::new_call("m".into(), 0);
        let kept = hub.kept("m").expect("followed");
        record.notes = kept.notes;
        record.note_lines = kept.note_lines;
        if let Some(lines) = &mut record.note_lines {
            lines[0].filled = Some("agenda: pricing".into());
        }
        assert!(!take_later_notes(&hub, &mut record), "nothing new");
        hub.publish(
            "m",
            protocol::LiveEvent::Note {
                text: "send the deck".into(),
                at: None,
            },
        );
        assert!(take_later_notes(&hub, &mut record));
        assert_eq!(record.notes.as_deref(), Some("agenda\nsend the deck"));
        let lines = record.note_lines.clone().unwrap_or_default();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].filled.as_deref(), Some("agenda: pricing"));
    }

    /// A note typed after Stop still reaches the record when another meeting begins before the
    /// transcript takes it; once the write-up has ended the hub lets it go.
    #[test]
    fn notes_typed_after_stop_outlast_the_next_meeting() {
        let hub = Hub::default();
        hub.begin("a", "Call", None, String::new(), Vec::new(), Duration::ZERO);
        hub.publish("a", protocol::LiveEvent::Stopped { seconds: 60.0 });
        hub.publish("a", protocol::LiveEvent::Transcribing);
        hub.publish(
            "a",
            protocol::LiveEvent::Note {
                text: "send the deck".into(),
                at: None,
            },
        );
        hub.begin("b", "Call", None, String::new(), Vec::new(), Duration::ZERO);
        let mut record = MeetingRecord::new_call("a".into(), 0);
        assert!(take_later_notes(&hub, &mut record));
        assert_eq!(record.notes.as_deref(), Some("send the deck"));
        assert!(hub.kept("b").is_some(), "the meeting begun is followed");
        hub.written_up("a");
        assert!(hub.kept("a").is_none());
    }

    /// A call recorded again after a restart is joined into its first part: the notes of both
    /// parts, and one typed after Stop, are on the record once the write-up takes the last of them.
    #[test]
    fn a_rejoined_call_keeps_the_notes_of_both_parts() {
        let dir = std::env::temp_dir().join(format!("utter-rejoined-notes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let hub = Hub::default();
        let note = |id: &str, text: &str| {
            hub.publish(
                id,
                protocol::LiveEvent::Note {
                    text: text.into(),
                    at: None,
                },
            );
        };
        let mut earlier = MeetingRecord::new_call("a".into(), 0);
        earlier.status = Status::Failed;
        earlier.ended_at = Some(100);
        earlier.notes = Some("bring the ladder\n- paint the gate".into());
        earlier.note_lines = Some(utter_core::meetings::notes::timed(
            "bring the ladder\n- paint the gate",
            &[],
            Some(40.0),
        ));
        write(&dir, &earlier);

        hub.begin("b", "Call", None, String::new(), Vec::new(), Duration::ZERO);
        note("b", "buy seeds");
        let mut later = MeetingRecord::new_call("b".into(), 160);
        later.status = Status::Failed;
        let kept = hub.kept("b").expect("followed");
        later.notes = kept.notes;
        later.note_lines = kept.note_lines;
        hub.publish("b", protocol::LiveEvent::Stopped { seconds: 30.0 });
        note("b", "typed while joining");

        let joined = crate::meeting_continue::join(
            &dir,
            "a",
            later,
            &utter_core::meetings::capture_rules::CaptureLog::new(),
        )
        .expect("joined");
        hub.joined("b", &joined);
        let mut record = joined.record;
        note("a", "typed after");
        assert!(take_later_notes(&hub, &mut record));
        assert_eq!(
            record.notes.as_deref(),
            Some("bring the ladder\n- paint the gate\nbuy seeds\ntyped while joining\ntyped after")
        );
        let lines = record.note_lines.expect("lines");
        let times: Vec<(&str, Option<f64>)> = lines
            .iter()
            .map(|line| (line.text.as_str(), line.at.map(f64::floor)))
            .collect();
        assert_eq!(
            times,
            [
                ("bring the ladder", Some(40.0)),
                ("paint the gate", Some(40.0)),
                ("buy seeds", Some(60.0)),
                ("typed while joining", None),
                ("typed after", None),
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every summary request carries a reply budget: Gemma's is the request's own, a cloud
    /// model's has room to think too.
    #[test]
    fn a_summary_reply_is_held_to_its_budget() {
        let title = summary::prompt("Title the meeting.", "words", &[], 48);
        assert_eq!(reply_budget(&title, MeetingModelPlace::ThisMac), 48);
        assert_eq!(
            reply_budget(&title, MeetingModelPlace::Cloud),
            48 + CLOUD_REASONING_ROOM
        );
    }

    #[test]
    fn a_failed_summary_request_says_who_failed_in_its_own_words() {
        use cleanup::CleanupError;
        assert_eq!(
            failed("Groq", &CleanupError::Status(401)),
            "Groq refused the API key (HTTP 401); `utter key set <provider>` sets it again."
        );
        assert_eq!(
            failed("Gemma 4 E4B on this Mac", &CleanupError::Empty),
            "Gemma 4 E4B on this Mac answered with nothing."
        );
        assert!(!failed("Groq", &CleanupError::Status(500)).contains("helper"));
    }

    #[test]
    fn the_notice_is_each_ran_stages_note_once() {
        let ran = |note: &str| MeetingStageRun {
            note: Some(note.to_owned()),
            ..MeetingStageRun::new(
                MeetingStage::Speakers,
                MeetingModel::pass_through(),
                Outcome::Ran,
            )
        };
        let skipped = MeetingStageRun {
            outcome: Outcome::Skipped,
            ..ran("skipped")
        };
        assert_eq!(
            notice(&[ran("A."), skipped, ran("A."), ran("B.")]).as_deref(),
            Some("A. B.")
        );
        assert_eq!(notice(&[]), None);
    }

    /// A program `claude` left running keeps the output pipe open; the answer is used anyway.
    #[cfg(unix)]
    #[test]
    fn a_claude_call_is_not_held_by_a_program_it_left_running() {
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args(["-c", "sleep 15 & echo answer"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let call = ClaudeCall {
            command,
            input: "the request".into(),
        };
        let started = Instant::now();
        let ran = run_within(call, Duration::from_secs(30)).expect("it ran");
        assert!(ran.exited_ok);
        assert_eq!(ran.stdout, b"answer\n");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_claude_plan_call_sends_the_request_on_stdin_in_an_empty_folder_without_api_keys() {
        use std::ffi::OsStr;
        let prompt = summary::MeetingPrompt {
            system: "Write the summary.".into(),
            user: "Asha: let's ship on Friday.".into(),
            response_tokens: 800,
        };
        let dir = Path::new("/tmp/utter-claude-1-0");
        let call = claude_call(
            Path::new("/Users/me/.local/bin/claude"),
            "claude-sonnet-5-5",
            &prompt,
            dir,
            None,
        );
        let args: Vec<&str> = call
            .command
            .get_args()
            .map(|a| a.to_str().expect("text"))
            .collect();
        assert_eq!(
            args,
            [
                "-p",
                "--output-format",
                "json",
                "--model",
                "claude-sonnet-5-5",
                "--system-prompt",
                "Write the summary.",
                "--tools",
                "",
                "--setting-sources",
                "",
                "--strict-mcp-config",
                "--no-session-persistence",
            ]
        );
        assert_eq!(call.input, prompt.user);
        assert_eq!(call.command.get_current_dir(), Some(dir));
        let removed: Vec<&str> = call
            .command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| name.to_str().expect("text"))
            .collect();
        assert_eq!(removed, CLAUDE_API_VARIABLES);
        // On Windows the system prompt is read from a file in the folder.
        let file = dir.join(SYSTEM_PROMPT_FILE);
        let call = claude_call(
            Path::new("claude.cmd"),
            "claude-sonnet-5-5",
            &prompt,
            dir,
            Some(&file),
        );
        let args: Vec<&OsStr> = call.command.get_args().collect();
        assert_eq!(
            args[5..7],
            [OsStr::new("--system-prompt-file"), file.as_os_str()]
        );
        assert!(!args.contains(&OsStr::new("Write the summary.")));
        let folder = empty_folder().expect("made");
        assert_eq!(std::fs::read_dir(&folder).expect("read").count(), 0);
        std::fs::remove_dir(&folder).expect("removed");
        assert_eq!(
            ClaudePlanWriter::named("claude-sonnet-5-5").label,
            "Claude Sonnet 5.5 on your Claude plan"
        );
    }

    #[cfg(unix)]
    #[test]
    fn claude_out_of_reach_is_tried_once_and_gemmas_note_says_why() {
        use std::os::unix::fs::PermissionsExt;
        let dir = empty_folder().expect("made");
        let runs = dir.join("runs");
        let program = dir.join("claude");
        std::fs::write(
            &program,
            format!(
                "#!/bin/sh\necho run >> '{}'\necho 'Not logged in' >&2\nexit 1\n",
                runs.display()
            ),
        )
        .expect("written");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("mode");
        let writer = ClaudePlanWriter::at(program, "claude-sonnet-5-5");
        let prompt = summary::MeetingPrompt {
            system: "Write the summary.".into(),
            user: "Asha: let's ship on Friday.".into(),
            response_tokens: 800,
        };
        let first = writer.ask(&prompt).expect_err("fails").to_string();
        let second = writer.ask(&prompt).expect_err("fails").to_string();
        assert_eq!(first, second);
        assert!(first.contains("Not logged in"), "{first}");
        assert_eq!(
            std::fs::read_to_string(&runs)
                .expect("runs")
                .lines()
                .count(),
            1
        );
        std::fs::remove_dir_all(&dir).expect("removed");
        assert_eq!(
            stood_in_note("Claude Code: Not logged in", None),
            "Claude could not be reached, so Gemma wrote this: Claude Code: Not logged in"
        );
    }

    #[test]
    fn a_claude_plan_reply_is_its_result() {
        let out =
            br#"{"type":"result","subtype":"success","is_error":false,"result":"Title: Launch"}"#;
        assert_eq!(claude_reply(true, out, b""), Ok("Title: Launch".into()));
    }

    #[test]
    fn a_claude_plan_error_is_in_claude_codes_words() {
        let limit = br#"{"type":"result","subtype":"success","is_error":true,"result":"5-hour limit reached \u2219 resets 3pm"}"#;
        assert_eq!(
            claude_reply(false, limit, b""),
            Err(SummaryError::Failed(
                "Claude Code: 5-hour limit reached \u{2219} resets 3pm".into()
            ))
        );
        // No result: stderr's words, never a wait to retry.
        let out = br#"{"type":"result","subtype":"error_during_execution","is_error":true}"#;
        assert_eq!(
            claude_reply(false, out, b"Invalid API key \xc2\xb7 Please run /login\n"),
            Err(SummaryError::Failed(
                "Claude Code: Invalid API key \u{b7} Please run /login".into()
            ))
        );
    }

    #[test]
    fn a_claude_plan_reply_that_is_not_json_is_not_read() {
        let unread = Err(SummaryError::Failed(
            "Claude Code\u{2019}s reply could not be read.".into(),
        ));
        assert_eq!(claude_reply(true, b"Title: Launch", b""), unread);
        assert_eq!(claude_reply(true, b"", b""), unread);
    }
}
