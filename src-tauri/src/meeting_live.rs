//! Live transcription while a meeting records. One reader thread per recording runs a streaming
//! recognizer per side: its growing text is the words being said, and each line end from
//! sherpa-onnx becomes a line. The `Hub`, which `meeting.live` follows, keeps the meeting's lines,
//! notes, warnings and end so a follower that joins late is sent what it missed. Lines and notes
//! are saved to the record (`liveTurns` every 5 s, notes a second after one is added); the full
//! transcript made after the call replaces them.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};
use utter_common::protocol::{LiveEvent, Reply};
use utter_common::socket::Progress;
use utter_core::meetings::CallSide;
use utter_core::meetings::live::{LiveCallTurn, LiveTranscript};
use utter_core::meetings::naming::Invitee;
use utter_core::meetings::notes::{self, NoteLine};
use utter_core::meetings::script::ReadAgain;
use utter_engines::{asr, models, vad};
use utter_platform::meeting::LiveAudio;

use crate::dictionary::DictionaryStore;
use crate::meeting::Meetings;
use crate::meeting_continue::Joined;
use crate::settings::SettingsStore;

/// How many audio stretches may queue for the reader before new ones are dropped: about 15 s of
/// each side at the recorder's 10 ms pace.
pub const AUDIO_QUEUE_LEN: usize = 3_000;
/// How often finished lines are written to the record.
const SAVE_LINES_EVERY: Duration = Duration::from_secs(5);
/// How long after a note is added it is written to the record.
const SAVE_NOTES_AFTER: Duration = Duration::from_secs(1);
/// How often the reader wakes with no audio, to check warnings and pending saves.
const WAKE_EVERY: Duration = Duration::from_millis(250);
/// How often a follower is re-sent the meeting when nothing else happened, to update its clock
/// and to notice when `utter` has gone away.
const HEARTBEAT: Duration = Duration::from_secs(5);
/// How often a follower that asked for levels is sent each side's level.
const LEVELS_EVERY: Duration = Duration::from_millis(100);
/// The warning added when the reader fell behind and stretches were dropped.
const FELL_BEHIND: &str = "Live words fell behind. Some of the call was not read live; the \
                           transcript after the call has all of it.";

/// The live view's data saved into the meeting record.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveRecordData {
    pub turns: Vec<LiveCallTurn>,
    pub notes: Option<String>,
    pub note_lines: Option<Vec<NoteLine>>,
    pub model_id: Option<String>,
}

/// The meeting being followed live, as `meeting.live` reports it.
#[derive(Debug)]
struct LiveMeeting {
    id: String,
    title: String,
    app_name: Option<String>,
    started: String,
    since: Instant,
    /// Seconds recorded, once stopped.
    stopped_at: Option<f64>,
    transcript: LiveTranscript,
    notes: Vec<String>,
    /// When each note was added, in seconds into the call; `None` for a note written before it
    /// or in the part it was joined to.
    note_times: Vec<Option<f64>>,
    note_lines: Vec<NoteLine>,
    model_id: Option<String>,
    /// The recorder's warnings; `fell_behind` adds the reader's own.
    warnings: Vec<String>,
    fell_behind: bool,
    off: Option<String>,
    /// The end events (stopped, transcribing, done or failed) in the order they came.
    end: Vec<LiveEvent>,
    lines_dirty: bool,
    lines_saved: Instant,
    notes_due: Option<Instant>,
}

impl LiveMeeting {
    fn seconds(&self) -> f64 {
        self.stopped_at
            .unwrap_or_else(|| self.since.elapsed().as_secs_f64())
    }

    /// Seconds into the call while it records; `None` once it has stopped.
    fn during_call(&self) -> Option<f64> {
        self.stopped_at
            .is_none()
            .then(|| self.since.elapsed().as_secs_f64())
    }

    fn meeting(&self) -> LiveEvent {
        LiveEvent::Meeting {
            id: self.id.clone(),
            title: self.title.clone(),
            app_name: self.app_name.clone(),
            started: self.started.clone(),
            recording: self.stopped_at.is_none(),
            seconds: self.seconds(),
        }
    }

    fn warning_texts(&self) -> Vec<String> {
        let mut texts = self.warnings.clone();
        if self.fell_behind {
            texts.push(FELL_BEHIND.to_owned());
        }
        texts
    }

    fn kept(&self) -> LiveRecordData {
        let text = self.notes.join("\n");
        LiveRecordData {
            turns: self.transcript.turns.clone(),
            notes: (!text.trim().is_empty()).then_some(text),
            note_lines: (!self.note_lines.is_empty()).then(|| self.note_lines.clone()),
            model_id: self.model_id.clone(),
        }
    }

    /// Everything a follower joining now has missed, in order.
    fn snapshot(&self) -> Vec<LiveEvent> {
        let mut events = vec![self.meeting()];
        let warnings = self.warning_texts();
        if !warnings.is_empty() {
            events.push(LiveEvent::Warnings { texts: warnings });
        }
        if let Some(reason) = &self.off {
            events.push(LiveEvent::Off {
                reason: reason.clone(),
            });
        }
        events.extend(self.transcript.turns.iter().map(line_event));
        events.extend(
            self.notes
                .iter()
                .zip(&self.note_times)
                .map(|(text, at)| LiveEvent::Note {
                    text: text.clone(),
                    at: *at,
                }),
        );
        for side in [CallSide::You, CallSide::Them] {
            if let Some(text) = self.transcript.saying(side) {
                events.push(LiveEvent::Saying {
                    side: side_name(side).to_owned(),
                    text: text.to_owned(),
                });
            }
        }
        events.extend(self.end.iter().cloned());
        events
    }

    fn ended(&self) -> bool {
        self.end.iter().any(is_last)
    }
}

/// The meeting followed live and the clients following it.
#[derive(Debug, Default)]
pub struct Hub {
    state: Mutex<HubState>,
}

#[derive(Debug, Default)]
struct HubState {
    followed: Option<LiveMeeting>,
    followers: Vec<Sender<LiveEvent>>,
    /// Live data of earlier meetings, by id, whose write-up was still running when another
    /// began, so notes typed after Stop still reach their transcript.
    writing_up: Vec<(String, LiveRecordData)>,
}

impl Hub {
    fn state(&self) -> std::sync::MutexGuard<'_, HubState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A meeting started recording `recorded` ago and becomes the one followed, with the notes
    /// written `before` the call first and untimed. Its seconds count from the halves' first
    /// sample, so dictations and notes line up with the audio. Followers of the previous meeting,
    /// still being written up, are told it is no longer followed here rather than left waiting.
    pub fn begin(
        &self,
        id: &str,
        title: &str,
        app_name: Option<&str>,
        started: String,
        before: Vec<String>,
        recorded: Duration,
    ) {
        let mut state = self.state();
        if let Some(last) = state.followed.take().filter(|f| !f.ended()) {
            let ended = LiveEvent::Failed {
                reason: format!(
                    "another meeting began, so this one is not followed here; `utter meeting \
                     show {}` shows it once it is written up.",
                    last.id
                ),
            };
            for follower in &state.followers {
                let _ = follower.send(ended.clone());
            }
            let kept = last.kept();
            state.writing_up.retain(|(id, _)| *id != last.id);
            state.writing_up.push((last.id, kept));
        }
        state.followers.clear();
        let note_lines = if before.is_empty() {
            Vec::new()
        } else {
            notes::timed(&before.join("\n"), &[], None)
        };
        let note_times = vec![None; before.len()];
        let notes_due = (!before.is_empty()).then(Instant::now);
        state.followed = Some(LiveMeeting {
            id: id.to_owned(),
            title: title.to_owned(),
            app_name: app_name.map(str::to_owned),
            started,
            since: Instant::now()
                .checked_sub(recorded)
                .unwrap_or_else(Instant::now),
            stopped_at: None,
            transcript: LiveTranscript::default(),
            notes: before,
            note_times,
            note_lines,
            model_id: None,
            warnings: Vec::new(),
            fell_behind: false,
            off: None,
            end: Vec::new(),
            lines_dirty: false,
            lines_saved: Instant::now(),
            notes_due,
        });
    }

    /// Records `event` for the meeting `id` and sends it to every follower; ignored when another
    /// meeting is followed.
    pub fn publish(&self, id: &str, event: LiveEvent) {
        Self::publish_in(&mut self.state(), id, event);
    }

    /// [`Hub::publish`] with the state already locked.
    fn publish_in(state: &mut HubState, id: &str, event: LiveEvent) {
        let Some(followed) = state.followed.as_mut().filter(|f| f.id == id) else {
            return;
        };
        let event = match event {
            // A note is timed on arrival so followers show when it was written; one typed after
            // Stop has no time in the call, so no transcript lines are filled into it.
            LiveEvent::Note { text, .. } => LiveEvent::Note {
                text,
                at: followed.during_call(),
            },
            other => other,
        };
        match &event {
            LiveEvent::Line {
                side,
                at,
                text,
                name,
            } => {
                followed
                    .transcript
                    .commit_named(side_of(side), name.clone(), text, *at);
                followed.lines_dirty = true;
            }
            LiveEvent::Saying { side, text } => followed.transcript.set_saying(side_of(side), text),
            LiveEvent::Warnings { .. } => {}
            LiveEvent::Off { reason } => followed.off = Some(reason.clone()),
            LiveEvent::Note { text, at } => {
                followed.notes.push(text.clone());
                followed.note_times.push(*at);
                let at = followed.during_call();
                followed.note_lines =
                    notes::timed(&followed.notes.join("\n"), &followed.note_lines, at);
                followed.notes_due = Some(Instant::now() + SAVE_NOTES_AFTER);
            }
            LiveEvent::Stopped { seconds } => {
                followed.stopped_at = Some(*seconds);
                followed.transcript.set_saying(CallSide::You, "");
                followed.transcript.set_saying(CallSide::Them, "");
                followed.end.push(event.clone());
            }
            LiveEvent::Meeting { .. } | LiveEvent::Levels { .. } => {}
            LiveEvent::Transcribing | LiveEvent::Done { .. } | LiveEvent::Failed { .. } => {
                followed.end.push(event.clone());
            }
        }
        state.followers.retain(|f| f.send(event.clone()).is_ok());
    }

    /// The meeting `from` was joined into `to` (a call that went on after a restart): it is
    /// followed as `to` from now on, and followers are told so with its title and length. The
    /// first part's notes go before those here, as in the joined record, so the write-up, which
    /// takes the notes from here, keeps them.
    pub(crate) fn joined(&self, from: &str, joined: &Joined) {
        let (to, title) = (joined.record.id.as_str(), joined.record.title.as_str());
        let mut state = self.state();
        let Some(followed) = state.followed.as_mut().filter(|f| f.id == from) else {
            return;
        };
        to.clone_into(&mut followed.id);
        title.clone_into(&mut followed.title);
        let first: Vec<String> = joined
            .first_notes
            .iter()
            .flat_map(|notes| notes.split('\n').map(str::to_owned))
            .collect();
        let shift = |at: &mut Option<f64>| *at = at.map(|at| at + joined.offset);
        followed.note_times.iter_mut().for_each(shift);
        followed
            .note_times
            .splice(0..0, std::iter::repeat_n(None, first.len()));
        followed.notes.splice(0..0, first);
        followed
            .note_lines
            .iter_mut()
            .for_each(|line| shift(&mut line.at));
        followed
            .note_lines
            .splice(0..0, joined.first_note_lines.iter().cloned());
        let event = LiveEvent::Meeting {
            id: to.to_owned(),
            title: title.to_owned(),
            app_name: followed.app_name.clone(),
            started: followed.started.clone(),
            recording: false,
            seconds: joined.record.duration_seconds.unwrap_or_default(),
        };
        Self::publish_in(&mut state, to, event);
    }

    /// Updates the recorder's warnings and sends them when they changed.
    fn warn(&self, id: &str, warnings: Vec<String>, fell_behind: bool) {
        let texts = {
            let mut state = self.state();
            let Some(followed) = state.followed.as_mut().filter(|f| f.id == id) else {
                return;
            };
            if followed.warnings == warnings && followed.fell_behind == fell_behind {
                return;
            }
            followed.warnings = warnings;
            followed.fell_behind = fell_behind;
            followed.warning_texts()
        };
        self.publish(id, LiveEvent::Warnings { texts });
    }

    /// Adds `text` to the notes of the meeting `id`, typed on its live view, when it still
    /// takes them: it is followed and its write-up has not ended. The check and the note share
    /// one lock, so a note is never added after the write-up took the last of them.
    pub fn take_note(&self, id: &str, text: String) -> bool {
        let mut state = self.state();
        if !state
            .followed
            .as_ref()
            .is_some_and(|f| f.id == id && !f.ended())
        {
            return false;
        }
        Self::publish_in(&mut state, id, LiveEvent::Note { text, at: None });
        true
    }

    fn set_model(&self, id: &str, model_id: &str) {
        if let Some(followed) = self.state().followed.as_mut().filter(|f| f.id == id) {
            followed.model_id = Some(model_id.to_owned());
        }
    }

    /// Seconds into the call `id`, while it records.
    pub fn during_call(&self, id: &str) -> Option<f64> {
        self.state()
            .followed
            .as_ref()
            .filter(|f| f.id == id)
            .and_then(LiveMeeting::during_call)
    }

    /// The live data for the meeting `id`: the one followed, or an earlier one still being
    /// written up.
    pub fn kept(&self, id: &str) -> Option<LiveRecordData> {
        let state = self.state();
        state
            .followed
            .as_ref()
            .filter(|f| f.id == id)
            .map(LiveMeeting::kept)
            .or_else(|| {
                state
                    .writing_up
                    .iter()
                    .find(|(earlier, _)| earlier == id)
                    .map(|(_, kept)| kept.clone())
            })
    }

    /// The meeting `id`'s write-up has ended and its record has the live data, so it is no
    /// longer kept here.
    pub fn written_up(&self, id: &str) {
        self.state().writing_up.retain(|(earlier, _)| earlier != id);
    }

    /// The live data due to be saved now: changed lines 5 s after the last save, or notes a
    /// second after the last one was added.
    fn due(&self, id: &str) -> Option<LiveRecordData> {
        let mut state = self.state();
        let followed = state.followed.as_mut().filter(|f| f.id == id)?;
        let lines = followed.lines_dirty && followed.lines_saved.elapsed() >= SAVE_LINES_EVERY;
        let notes = followed.notes_due.is_some_and(|due| Instant::now() >= due);
        if !lines && !notes {
            return None;
        }
        followed.lines_dirty = false;
        followed.lines_saved = Instant::now();
        followed.notes_due = None;
        Some(followed.kept())
    }

    /// Subscribes a new follower: what it missed, and a receiver for the rest. `None` when no
    /// meeting is recording or being written up.
    fn subscribe(&self) -> Option<(Vec<LiveEvent>, Receiver<LiveEvent>)> {
        let mut state = self.state();
        let followed = state.followed.as_ref().filter(|f| !f.ended())?;
        let snapshot = followed.snapshot();
        let (sender, receiver) = mpsc::channel();
        state.followers.push(sender);
        Some((snapshot, receiver))
    }

    /// The followed meeting's current state, while it has not ended.
    fn heartbeat(&self) -> Option<LiveEvent> {
        let state = self.state();
        state
            .followed
            .as_ref()
            .filter(|f| !f.ended())
            .map(LiveMeeting::meeting)
    }
}

fn line_event(turn: &LiveCallTurn) -> LiveEvent {
    LiveEvent::Line {
        side: side_name(turn.side).to_owned(),
        at: turn.at,
        text: turn.text.clone(),
        name: turn.name.clone(),
    }
}

/// The events for a line `side` just finished, `shift` seconds behind the meeting's time. A
/// far-side line is cut where the call window showed another person take over, and each piece
/// carries who it showed saying it, when it clearly showed one.
fn said(app: &AppHandle, side: CallSide, shift: f64, line: asr::LiveLine) -> Vec<LiveEvent> {
    if side == CallSide::You {
        return vec![LiveEvent::Line {
            side: side_name(side).to_owned(),
            at: line.at + shift,
            text: line.text,
            name: None,
        }];
    }
    let meetings = app.state::<Arc<Meetings>>();
    let pieces: Vec<(f64, f64, String)> = if line.words.is_empty() {
        vec![(line.at, line.end, line.text)]
    } else {
        let starts: Vec<f64> = line.words.iter().map(|w| w.at + shift).collect();
        let mut cuts = meetings.live_turns(&starts);
        cuts.push(line.words.len());
        cuts.windows(2)
            .map(|pair| {
                let words = &line.words[pair[0]..pair[1]];
                let text = words
                    .iter()
                    .map(|w| w.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                (words[0].at, words[words.len() - 1].at, text)
            })
            .collect()
    };
    pieces
        .into_iter()
        .map(|(at, end, text)| {
            let (at, end) = (at + shift, end + shift);
            LiveEvent::Line {
                side: side_name(side).to_owned(),
                at,
                text,
                name: meetings.live_name(at, end),
            }
        })
        .collect()
}

fn side_name(side: CallSide) -> &'static str {
    match side {
        CallSide::You => "you",
        CallSide::Them => "them",
    }
}

fn side_of(name: &str) -> CallSide {
    if name == "you" {
        CallSide::You
    } else {
        CallSide::Them
    }
}

/// Whether `event` ends the `meeting.live` stream.
fn is_last(event: &LiveEvent) -> bool {
    matches!(event, LiveEvent::Done { .. } | LiveEvent::Failed { .. })
}

/// `meeting.live`: streams the followed meeting as progress lines until its write-up ends or
/// `utter` goes away. With `levels`, also sends each side's level (you, them) every
/// [`LEVELS_EVERY`] while the meeting records.
pub fn follow(
    hub: &Hub,
    levels: Option<&dyn Fn() -> Option<(f32, f32)>>,
    progress: &mut Progress<'_>,
) -> Result<Reply, String> {
    let (snapshot, events) = hub.subscribe().ok_or(
        "No meeting is recording or being written up; `utter meeting show` shows the last one.",
    )?;
    let gone = |_| "utter went away.".to_owned();
    for event in snapshot {
        progress.send(&event).map_err(gone)?;
    }
    let wait = if levels.is_some() {
        LEVELS_EVERY
    } else {
        HEARTBEAT
    };
    let mut beat = Instant::now();
    loop {
        let event = match events.recv_timeout(wait) {
            Ok(event) => event,
            Err(RecvTimeoutError::Timeout) if beat.elapsed() >= HEARTBEAT => {
                beat = Instant::now();
                match hub.heartbeat() {
                    Some(meeting) => meeting,
                    None => return Ok(Reply::done(())),
                }
            }
            Err(RecvTimeoutError::Timeout) => match levels.and_then(|levels| levels()) {
                Some((you, them)) => LiveEvent::Levels { you, them },
                None => continue,
            },
            // Another meeting began: this one is over for its followers.
            Err(RecvTimeoutError::Disconnected) => return Ok(Reply::done(())),
        };
        progress.send(&event).map_err(gone)?;
        if is_last(&event) {
            return Ok(Reply::done(()));
        }
    }
}

/// Starts the live reader for the meeting `id`. It transcribes `audio`, biased toward the Words
/// list and the names of those `invited`, until the recorder closes the channel, then ends each
/// side's last line and returns.
pub fn spawn(
    app: AppHandle,
    hub: Arc<Hub>,
    id: String,
    audio: Receiver<LiveAudio>,
    invited: Vec<Invitee>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("utter-meeting-live".into())
        .spawn(move || LiveReader::new(app, hub, id, invited).run(&audio))
}

/// One side's recognizer stream and its position.
/// Seconds of each side's audio kept, to read a line again once it ends: the longest line and
/// room to spare.
const KEPT_SECONDS: f64 = asr::LINE_LONGEST as f64 + 10.0;
/// Seconds a line being said runs before the reader ends it at a pause between its words.
const LONG_LINE: f64 = 12.0;
/// A line is ended no sooner than this many seconds after its first word.
const SHORTEST_CUT: f64 = 3.0;
/// A pause is looked for only among words this many seconds older than the newest, which are
/// settled.
const SETTLED: f64 = 2.0;
/// Seconds between two words' starts that hold a pause.
const PAUSE: f64 = 0.6;
/// Seconds of audio before a line's first word that its second read takes.
const BEFORE_LINE: f64 = 0.3;
/// Seconds of audio after its last word starts that a line's second read takes.
const AFTER_LAST_WORD: f64 = 1.5;
/// About how long a line's last word lasts, past when it starts.
const LAST_WORD_SECONDS: f64 = 0.5;
/// A word of the second read starting more than this past the line's last word is the start
/// of the next line.
const NEXT_LINE_AFTER: f64 = 0.3;
const SAMPLE_RATE: f64 = 16_000.0;

struct SideStream {
    side: CallSide,
    stream: asr::LiveStream,
    /// The last of the audio fed to the stream.
    heard: Heard,
    /// Next expected sample offset in the half, and seconds added to the stream's times to
    /// account for dropped stretches.
    next: u64,
    shift: f64,
    /// The words being said, as last sent.
    saying: String,
    /// Where the line being said was ended at a pause: the words before it are published.
    cut: Option<Cut>,
}

/// The part of the line being said already published as a line of its own.
#[derive(Debug, Clone, PartialEq)]
struct Cut {
    /// When the first word not yet published starts, in the stream's seconds.
    at: f64,
    /// The text published, for a line whose words have no times.
    said: String,
}

/// What of `line` is not yet published, given where it was `cut`; `None` when nothing is.
fn unpublished(line: asr::LiveLine, cut: Option<&Cut>) -> Option<asr::LiveLine> {
    let Some(cut) = cut else {
        return Some(line);
    };
    if line.words.is_empty() {
        let rest = line
            .text
            .strip_prefix(cut.said.as_str())
            .unwrap_or(&line.text)
            .trim();
        return (!rest.is_empty()).then(|| asr::LiveLine {
            text: rest.to_owned(),
            ..line
        });
    }
    let words: Vec<asr::LiveWord> = line.words.into_iter().filter(|w| w.at >= cut.at).collect();
    let (first, last) = (words.first()?.at, words.last()?.at);
    Some(asr::LiveLine {
        text: words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" "),
        at: first,
        end: last,
        words,
    })
}

/// A line being said that has run [`LONG_LINE`] seconds, split at its longest pause among the
/// settled words: the words before it as a line of their own, and where the rest starts.
/// `None` while it is shorter, or no pause is settled yet.
fn ended_at_pause(line: &asr::LiveLine) -> Option<(asr::LiveLine, Cut)> {
    let words = &line.words;
    let (first, newest) = (words.first()?.at, words.last()?.at);
    if newest - first < LONG_LINE {
        return None;
    }
    let at = (1..words.len())
        .filter(|&i| words[i].at - first >= SHORTEST_CUT && words[i].at <= newest - SETTLED)
        .map(|i| (i, words[i].at - words[i - 1].at))
        .filter(|&(_, gap)| gap >= PAUSE)
        .max_by(|a, b| a.1.total_cmp(&b.1))?
        .0;
    let before = &words[..at];
    let text = before
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let cut = Cut {
        at: words[at].at,
        said: text.clone(),
    };
    Some((
        asr::LiveLine {
            text,
            at: first,
            end: before[before.len() - 1].at,
            words: before.to_vec(),
        },
        cut,
    ))
}

/// The last [`KEPT_SECONDS`] of the samples fed to a side's stream: the first kept is sample
/// `from` of all fed, and `fed` were fed in all.
#[derive(Default)]
struct Heard {
    samples: std::collections::VecDeque<f32>,
    from: u64,
    fed: u64,
}

impl Heard {
    /// Keeps `samples`, just fed, dropping what is older than [`KEPT_SECONDS`].
    fn hear(&mut self, samples: &[f32]) {
        self.samples.extend(samples);
        self.fed += samples.len() as u64;
        let excess = self
            .samples
            .len()
            .saturating_sub((KEPT_SECONDS * SAMPLE_RATE) as usize);
        self.samples.drain(..excess);
        self.from += excess as u64;
    }

    /// The samples kept between `from` and `to` seconds into the stream, and when the first of
    /// them is.
    fn between(&self, from: f64, to: f64) -> (f64, Vec<f32>) {
        let first = ((from.max(0.0) * SAMPLE_RATE) as u64).max(self.from);
        let last = ((to.max(0.0) * SAMPLE_RATE) as u64).min(self.fed);
        if last <= first {
            return (from, Vec::new());
        }
        let range = (first - self.from) as usize..(last - self.from) as usize;
        (
            first as f64 / SAMPLE_RATE,
            self.samples.range(range).copied().collect(),
        )
    }
}

/// `line`, just finished, as the after-call transcript's script stage would leave it: read again
/// as English from the audio `heard` when [`ReadAgain::of`] says so, then kept, changed or
/// dropped (`None`). With whether it was read again.
fn in_its_script(
    recognizer: &asr::Recognizer,
    hotwords: &asr::Hotwords,
    heard: &Heard,
    line: asr::LiveLine,
) -> (Option<asr::LiveLine>, bool) {
    let Some(why) = ReadAgain::of(&line.text, line.end - line.at + LAST_WORD_SECONDS) else {
        return (Some(line), false);
    };
    let (from, samples) = heard.between(line.at - BEFORE_LINE, line.end + AFTER_LAST_WORD);
    if samples.is_empty() {
        return (Some(line), false);
    }
    let english = recognizer.live_line_in_english(&samples, from, hotwords);
    (settled(why, line, english), true)
}

/// `line` once read again as `english`, as the after-call transcript settles a turn
/// ([`ReadAgain::settle`]); `None` drops it. The second read's words past the line's last word
/// are the next line's, and are left out.
fn settled(
    why: ReadAgain,
    line: asr::LiveLine,
    english: Option<asr::LiveLine>,
) -> Option<asr::LiveLine> {
    let english = english.map(|english| {
        let words: Vec<asr::LiveWord> = english
            .words
            .into_iter()
            .filter(|word| word.at <= line.end + NEXT_LINE_AFTER)
            .collect();
        let text = if words.is_empty() {
            english.text
        } else {
            words
                .iter()
                .map(|w| w.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        };
        (text, words)
    });
    let (text, words) = english.unwrap_or_default();
    let kept = why.settle(line.text.clone(), text.clone());
    if kept.is_empty() {
        return None;
    }
    if kept == line.text {
        return Some(line);
    }
    let at = words.first().map_or(line.at, |w| w.at);
    let end = words.last().map_or(line.end, |w| w.at).max(at);
    Some(asr::LiveLine {
        words: if kept == text { words } else { Vec::new() },
        text: kept,
        at,
        end,
    })
}

/// The live reader of one meeting.
struct LiveReader {
    app: AppHandle,
    hub: Arc<Hub>,
    id: String,
    /// The invitees, whose names the recognizer is biased toward.
    invited: Vec<Invitee>,
    recognizer: Option<Arc<asr::Recognizer>>,
    /// The words the recognizer listens for, for reading a line again.
    hotwords: asr::Hotwords,
    /// Whether a finished line is read again as English when it came out in the wrong
    /// alphabet: the model reads with Detect, as the after-call transcript's script stage needs.
    reads_again: bool,
    /// How many lines were read again, for the log.
    read_again: usize,
    /// Whether the model reads as it streams, so a line being said has timed words and a long
    /// one can be ended at a pause; a whole reader's lines come whole.
    streaming: bool,
    sides: Vec<SideStream>,
    fell_behind: bool,
    /// Seconds of audio read, and time spent reading it, for the log.
    read_seconds: f64,
    reading: Duration,
}

impl LiveReader {
    fn new(app: AppHandle, hub: Arc<Hub>, id: String, invited: Vec<Invitee>) -> Self {
        Self {
            app,
            hub,
            id,
            invited,
            recognizer: None,
            hotwords: asr::Hotwords::default(),
            reads_again: false,
            read_again: 0,
            streaming: false,
            sides: Vec::new(),
            fell_behind: false,
            read_seconds: 0.0,
            reading: Duration::ZERO,
        }
    }

    fn run(mut self, audio: &Receiver<LiveAudio>) {
        self.load();
        loop {
            match audio.recv_timeout(WAKE_EVERY) {
                Ok(first) => {
                    self.take(first);
                    // Take everything queued before decoding, so a backlog is decoded together.
                    while let Ok(more) = audio.try_recv() {
                        self.take(more);
                    }
                    self.read();
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.housekeeping();
        }
        self.finish();
        if let Some(kept) = self.hub.kept(&self.id) {
            self.save(&kept);
        }
        tracing::info!(
            meeting = %self.id,
            audio_s = self.read_seconds,
            reading_s = self.reading.as_secs_f64(),
            fell_behind = self.fell_behind,
            read_again = self.read_again,
            "live transcript ended"
        );
    }

    /// Loads the meeting model (sharing dictation's copy when it is the same model) and starts
    /// both side streams, or reports why live words are off.
    fn load(&mut self) {
        let meetings = self.app.state::<Arc<Meetings>>();
        let settings = self.app.state::<Arc<SettingsStore>>().get();
        let spec = match crate::meeting_transcript::meeting_model(meetings.models(), &settings) {
            Ok(spec) => spec,
            Err(why) => return self.off(format!("No live words: {why}")),
        };
        let started = Instant::now();
        let speech = self.app.state::<Arc<asr::Shared>>();
        // Dictation's thread count, since both share one recognizer when they use the same model.
        match speech.get(
            &models::model_dir(meetings.models(), spec),
            crate::dictation::recognizer_threads(),
            asr::Read::of(spec),
        ) {
            Ok(recognizer) => {
                tracing::info!(
                    meeting = %self.id,
                    model = spec.id,
                    seconds = started.elapsed().as_secs_f64(),
                    "live meeting model loaded"
                );
                let terms = self
                    .app
                    .state::<Arc<DictionaryStore>>()
                    .meeting_hotword_terms(&self.invited);
                let hotwords = recognizer.hotwords(&terms, asr::Reading::Meeting);
                self.sides = [CallSide::You, CallSide::Them]
                    .into_iter()
                    .map(|side| SideStream {
                        side,
                        stream: recognizer
                            .start_live(self.speech_detection(meetings.models()), &hotwords),
                        heard: Heard::default(),
                        next: 0,
                        shift: 0.0,
                        saying: String::new(),
                        cut: None,
                    })
                    .collect();
                // As the after-call transcript's script stage, which a model that writes
                // English only, or each language in its own script, skips.
                self.streaming = matches!(asr::Read::of(spec), asr::Read::Streaming { .. });
                self.reads_again = self.streaming && !spec.is_english_only();
                self.hotwords = hotwords;
                self.recognizer = Some(recognizer);
                self.hub.set_model(&self.id, spec.id);
            }
            Err(error) => self.off(format!("No live words: {error}.")),
        }
    }

    /// Silero VAD for one side's stream, so the first-token blank penalty applies only while that
    /// side speaks. `None` (logged) if it fails to load; the penalty then always applies.
    fn speech_detection(&self, models: &std::path::Path) -> Option<vad::SileroVad> {
        match vad::SileroVad::load(models) {
            Ok(vad) => Some(vad),
            Err(error) => {
                tracing::warn!(meeting = %self.id, %error, "live words read without speech detection");
                None
            }
        }
    }

    fn off(&self, reason: String) {
        tracing::warn!(meeting = %self.id, %reason, "live transcript off");
        self.hub.publish(&self.id, LiveEvent::Off { reason });
    }

    /// Feeds one stretch into its side's stream. After a dropped stretch, it first flushes the
    /// audio held back for speech detection and ends the current line, so no line spans the gap,
    /// and shifts the side's times past it.
    fn take(&mut self, audio: LiveAudio) {
        let Some(recognizer) = &self.recognizer else {
            return;
        };
        let index = usize::from(audio.side == CallSide::Them);
        let side = &mut self.sides[index];
        if audio.start > side.next {
            recognizer.flush_live(&mut side.stream);
            let ended = recognizer
                .live_line(&side.stream)
                .and_then(|line| unpublished(line, side.cut.as_ref()));
            recognizer.reset_live(&mut side.stream);
            side.saying.clear();
            side.cut = None;
            // The line was said before the gap, so it keeps the shift from before it.
            let before = side.shift;
            side.shift += (audio.start - side.next) as f64 / 16_000.0;
            self.fell_behind = true;
            if let Some(line) = ended {
                self.publish_line(index, before, line);
            }
        }
        let Some(recognizer) = &self.recognizer else {
            return;
        };
        let side = &mut self.sides[index];
        side.next = audio.start + audio.samples.len() as u64;
        let samples: Vec<f32> = audio
            .samples
            .iter()
            .map(|&s| f32::from(s) / 32_768.0)
            .collect();
        self.read_seconds += samples.len() as f64 / 16_000.0;
        recognizer.feed_live(&mut side.stream, &samples);
        side.heard.hear(&samples);
    }

    /// Decodes what is ready, publishing a line at each line end and the words in progress
    /// where they changed.
    fn read(&mut self) {
        let Some(recognizer) = &self.recognizer else {
            return;
        };
        let started = Instant::now();
        let mut lines = Vec::new();
        let mut streams: Vec<&mut asr::LiveStream> =
            self.sides.iter_mut().map(|s| &mut s.stream).collect();
        let decoded = recognizer.read_live(&mut streams, &mut |i, line| lines.push((i, line)));
        self.reading += started.elapsed();
        for (i, line) in lines {
            let side = &mut self.sides[i];
            side.saying.clear();
            let (shift, cut) = (side.shift, side.cut.take());
            if let Some(line) = unpublished(line, cut.as_ref()) {
                self.publish_line(i, shift, line);
            }
        }
        if !decoded {
            return;
        }
        let Some(recognizer) = self.recognizer.clone() else {
            return;
        };
        // A long line being said is ended at a pause, rather than mid-word at the backstop.
        let cuts = if self.streaming { self.sides.len() } else { 0 };
        for i in 0..cuts {
            let side = &self.sides[i];
            let being_said = recognizer
                .live_line(&side.stream)
                .and_then(|line| unpublished(line, side.cut.as_ref()));
            if let Some((line, cut)) = being_said.as_ref().and_then(ended_at_pause) {
                let shift = self.sides[i].shift;
                self.sides[i].cut = Some(match self.sides[i].cut.take() {
                    Some(before) => Cut {
                        said: format!("{} {}", before.said, cut.said),
                        ..cut
                    },
                    None => cut,
                });
                self.publish_line(i, shift, line);
            }
        }
        for side in &mut self.sides {
            let text = recognizer.live_text(&side.stream);
            let text = match &side.cut {
                Some(cut) => text
                    .strip_prefix(cut.said.as_str())
                    .map_or(text.as_str(), str::trim)
                    .to_owned(),
                None => text,
            };
            if text != side.saying {
                side.saying.clone_from(&text);
                self.hub.publish(
                    &self.id,
                    LiveEvent::Saying {
                        side: side_name(side.side).to_owned(),
                        text,
                    },
                );
            }
        }
    }

    /// Publishes current warnings and saves any live data that is due.
    fn housekeeping(&self) {
        let warnings = self.app.state::<Arc<Meetings>>().warnings();
        self.hub.warn(&self.id, warnings, self.fell_behind);
        if let Some(kept) = self.hub.due(&self.id) {
            self.save(&kept);
        }
    }

    fn save(&self, kept: &LiveRecordData) {
        self.app.state::<Arc<Meetings>>().save_live(&self.id, kept);
    }

    /// The recording stopped: decodes each side's remaining audio and publishes its last line.
    fn finish(&mut self) {
        let Some(recognizer) = &self.recognizer else {
            return;
        };
        for side in &mut self.sides {
            recognizer.end_live(&mut side.stream);
        }
        self.read();
        let Some(recognizer) = &self.recognizer else {
            return;
        };
        let last: Vec<(usize, f64, asr::LiveLine)> = self
            .sides
            .iter()
            .enumerate()
            .filter_map(|(i, side)| {
                let line = recognizer.live_line(&side.stream)?;
                Some((i, side.shift, unpublished(line, side.cut.as_ref())?))
            })
            .collect();
        for (i, shift, line) in last {
            self.publish_line(i, shift, line);
        }
    }

    /// Publishes the line side `i` just finished, `shift` seconds behind the meeting's time:
    /// first read again as English when the after-call transcript would read it again
    /// ([`ReadAgain::of`]), and left out when that drops it.
    fn publish_line(&mut self, i: usize, shift: f64, line: asr::LiveLine) {
        let line = match &self.recognizer {
            Some(recognizer) if self.reads_again => {
                let (line, read) =
                    in_its_script(recognizer, &self.hotwords, &self.sides[i].heard, line);
                self.read_again += usize::from(read);
                line
            }
            _ => Some(line),
        };
        let Some(line) = line else {
            return;
        };
        for event in said(&self.app, self.sides[i].side, shift, line) {
            self.hub.publish(&self.id, event);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn line(side: &str, at: f64, text: &str) -> LiveEvent {
        LiveEvent::Line {
            side: side.to_owned(),
            at,
            text: text.to_owned(),
            name: None,
        }
    }

    #[test]
    fn a_late_follower_is_told_what_it_missed_then_follows() {
        let hub = Hub::default();
        assert!(hub.subscribe().is_none(), "nothing to follow");
        hub.begin(
            "m",
            "Zoom call",
            Some("Zoom"),
            "2026-10-15 10:00".into(),
            Vec::new(),
            Duration::ZERO,
        );
        hub.publish("m", line("them", 4.0, "Hi."));
        hub.publish("m", line("you", 1.0, "Hello."));
        hub.publish("other", line("you", 2.0, "Not this one."));
        hub.publish(
            "m",
            LiveEvent::Saying {
                side: "you".into(),
                text: "how are".into(),
            },
        );
        hub.warn(
            "m",
            vec!["The other side is not being recorded.".into()],
            false,
        );
        hub.publish(
            "m",
            LiveEvent::Note {
                text: "ask about Friday".into(),
                at: None,
            },
        );

        let (snapshot, events) = hub.subscribe().unwrap();
        // The note is timed as it came; the time itself is the clock's.
        let snapshot: Vec<LiveEvent> = snapshot
            .into_iter()
            .map(|event| match event {
                LiveEvent::Note { text, at } => {
                    assert!(at.is_some(), "a note in the meeting has its time");
                    LiveEvent::Note { text, at: None }
                }
                other => other,
            })
            .collect();
        assert!(
            matches!(&snapshot[0], LiveEvent::Meeting { title, recording: true, .. } if title == "Zoom call")
        );
        assert_eq!(
            snapshot[1..].to_vec(),
            vec![
                LiveEvent::Warnings {
                    texts: vec!["The other side is not being recorded.".into()]
                },
                line("you", 1.0, "Hello."),
                line("them", 4.0, "Hi."),
                LiveEvent::Note {
                    text: "ask about Friday".into(),
                    at: None,
                },
                LiveEvent::Saying {
                    side: "you".into(),
                    text: "how are".into()
                },
            ]
        );
        hub.warn(
            "m",
            vec!["The other side is not being recorded.".into()],
            false,
        );
        hub.publish("m", LiveEvent::Stopped { seconds: 9.0 });
        hub.publish("m", LiveEvent::Transcribing);
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            vec![LiveEvent::Stopped { seconds: 9.0 }, LiveEvent::Transcribing],
            "an unchanged warning is not sent again"
        );
        assert!(hub.heartbeat().is_some());
        hub.publish(
            "m",
            LiveEvent::Done {
                markdown: "# Zoom call\n".into(),
            },
        );
        assert!(
            hub.subscribe().is_none(),
            "a written-up meeting is not followed"
        );
        assert!(hub.heartbeat().is_none());
    }

    /// A note typed during the call is timed; one typed after Stop is not, so no transcript
    /// lines are filled into it.
    #[test]
    fn a_note_typed_after_stop_has_no_time() {
        let hub = Hub::default();
        hub.begin("a", "Call", None, String::new(), Vec::new(), Duration::ZERO);
        let note = |text: &str| LiveEvent::Note {
            text: text.into(),
            at: None,
        };
        hub.publish("a", note("during"));
        hub.publish("a", LiveEvent::Stopped { seconds: 60.0 });
        hub.publish("a", note("after"));
        let lines = hub.kept("a").and_then(|kept| kept.note_lines).unwrap();
        let times: Vec<(&str, bool)> = lines
            .iter()
            .map(|line| (line.text.as_str(), line.at.is_some()))
            .collect();
        assert_eq!(times, [("during", true), ("after", false)]);
    }

    /// A meeting begins while the last is written up: the last one's follower is told, rather
    /// than left waiting for a write-up it will never be sent, and its notes close.
    #[test]
    fn a_meeting_begun_while_the_last_is_written_up_ends_its_followers() {
        let hub = Hub::default();
        hub.begin("a", "Call", None, String::new(), Vec::new(), Duration::ZERO);
        let (_, events) = hub.subscribe().unwrap();
        hub.publish("a", LiveEvent::Stopped { seconds: 60.0 });
        hub.publish("a", LiveEvent::Transcribing);
        assert!(
            hub.take_note("a", "after".into()),
            "notes after Stop go to it"
        );
        hub.begin("b", "Call", None, String::new(), Vec::new(), Duration::ZERO);
        let told: Vec<LiveEvent> = events.try_iter().collect();
        assert!(
            matches!(told.last(), Some(LiveEvent::Failed { reason }) if reason.contains("utter meeting show a")),
            "{told:?}"
        );
        assert!(!hub.take_note("a", "late".into()));
        assert!(hub.take_note("b", "now".into()));
        hub.publish(
            "b",
            LiveEvent::Failed {
                reason: "too short".into(),
            },
        );
        assert!(!hub.take_note("b", "late".into()), "its write-up ended");
        let notes = hub.kept("b").and_then(|kept| kept.notes);
        assert!(
            notes
                .as_deref()
                .is_some_and(|n| n.contains("now") && !n.contains("late")),
            "{notes:?}"
        );
    }

    #[test]
    fn notes_from_before_the_call_come_first_with_no_time_and_are_kept() {
        let hub = Hub::default();
        hub.begin(
            "m",
            "Call",
            None,
            String::new(),
            vec!["agenda: pricing".into(), "ask about the beta".into()],
            Duration::ZERO,
        );
        hub.publish(
            "m",
            LiveEvent::Note {
                text: "Friday it is".into(),
                at: None,
            },
        );
        let (snapshot, _events) = hub.subscribe().unwrap();
        let notes: Vec<(String, bool)> = snapshot
            .iter()
            .filter_map(|event| match event {
                LiveEvent::Note { text, at } => Some((text.clone(), at.is_some())),
                _ => None,
            })
            .collect();
        assert_eq!(
            notes,
            vec![
                ("agenda: pricing".to_owned(), false),
                ("ask about the beta".to_owned(), false),
                ("Friday it is".to_owned(), true),
            ]
        );
        let lines = hub.kept("m").unwrap().note_lines.unwrap();
        assert_eq!(lines.len(), 3);
        assert_eq!((lines[0].at, lines[1].at), (None, None));
        assert!(lines[2].at.is_some());
    }

    #[test]
    fn lines_and_notes_are_kept_for_the_record_when_due() {
        let hub = Hub::default();
        hub.begin("m", "Call", None, String::new(), Vec::new(), Duration::ZERO);
        hub.set_model("m", "nemotron-3.5-1120ms");
        assert_eq!(hub.due("m"), None);
        hub.publish(
            "m",
            LiveEvent::Note {
                text: "- first".into(),
                at: None,
            },
        );
        hub.publish("m", line("you", 1.0, "Hello."));
        let kept = hub.kept("m").unwrap();
        assert_eq!(kept.turns.len(), 1);
        assert_eq!(kept.notes.as_deref(), Some("- first"));
        let lines = kept.note_lines.unwrap();
        assert_eq!(lines[0].text, "first");
        assert!(lines[0].at.is_some_and(|at| at < 1.0));
        assert_eq!(kept.model_id.as_deref(), Some("nemotron-3.5-1120ms"));
        // Neither the lines' 5 s nor the notes' 1 s has passed.
        assert_eq!(hub.due("m"), None);
        assert_eq!(hub.kept("other"), None);
    }

    fn live_line(text: &str, at: f64, word_starts: &[f64]) -> asr::LiveLine {
        let words: Vec<asr::LiveWord> = text
            .split(' ')
            .zip(word_starts)
            .map(|(text, &at)| asr::LiveWord {
                text: text.to_owned(),
                at,
            })
            .collect();
        asr::LiveLine {
            text: text.to_owned(),
            at,
            end: word_starts.last().copied().unwrap_or(at),
            words,
        }
    }

    /// A live line: English Detect wrote in Devanagari takes the English read,
    /// without the next line's first word the read ran into.
    #[test]
    fn english_written_in_devanagari_takes_the_english_read() {
        let heard = live_line(
            "यू नो ए गुड स्विमिंग टीचर",
            10.0,
            &[10.0, 10.2, 10.4, 10.5, 10.8, 11.3],
        );
        let why = ReadAgain::of(&heard.text, 1.8).unwrap();
        let english = live_line(
            "you know a good swimming teacher So",
            9.7,
            &[10.0, 10.2, 10.4, 10.5, 10.8, 11.3, 12.4],
        );
        let line = settled(why, heard, Some(english)).unwrap();
        assert_eq!(line.text, "you know a good swimming teacher");
        assert_eq!(line.words.len(), 6);
        assert_eq!((line.at, line.end), (10.0, 11.3));
    }

    /// A short stray word the English read does not bear out is dropped; one it does is kept.
    #[test]
    fn a_short_stray_word_is_dropped_and_a_real_one_kept() {
        let stray = live_line("Voz", 5.0, &[5.0]);
        let why = ReadAgain::of(&stray.text, 0.5).unwrap();
        assert_eq!(
            settled(why, stray, Some(live_line("Bose", 5.0, &[5.0]))),
            None
        );
        let okay = live_line("Okay.", 5.0, &[5.0]);
        let why = ReadAgain::of(&okay.text, 0.5).unwrap();
        let kept = settled(why, okay.clone(), Some(live_line("okay", 5.0, &[5.0])));
        assert_eq!(kept, Some(okay));
    }

    /// With no English read, English in Devanagari stays as heard.
    #[test]
    fn with_no_english_read_the_line_stays() {
        let heard = live_line("यू नो", 3.0, &[3.0, 3.2]);
        let why = ReadAgain::of(&heard.text, 0.9).unwrap();
        assert_eq!(settled(why, heard.clone(), None), Some(heard));
    }

    #[test]
    fn a_side_keeps_its_last_seconds_of_audio() {
        let mut heard = Heard::default();
        let second = SAMPLE_RATE as usize;
        heard.hear(&vec![0.5; 80 * second]);
        assert_eq!(heard.samples.len(), 70 * second);
        assert_eq!(heard.from, 10 * second as u64);
        // Older than what is kept, or past what was fed, is cut off.
        let (from, samples) = heard.between(8.0, 12.0);
        assert_eq!((from, samples.len()), (10.0, 2 * second));
        let (from, samples) = heard.between(79.0, 85.0);
        assert_eq!((from, samples.len()), (79.0, second));
        assert!(heard.between(90.0, 95.0).1.is_empty());
    }

    /// Words a third of a second apart, with a pause of a second after word `pause`.
    fn said_for(seconds: f64, pause: usize) -> asr::LiveLine {
        let mut starts = Vec::new();
        let mut at = 0.0;
        while at <= seconds {
            starts.push(at);
            at += if starts.len() == pause + 1 { 1.0 } else { 0.3 };
        }
        let text = (0..starts.len())
            .map(|n| format!("w{n}"))
            .collect::<Vec<_>>()
            .join(" ");
        live_line(&text, 0.0, &starts)
    }

    #[test]
    fn a_long_line_is_ended_at_its_pause() {
        let line = said_for(13.0, 20);
        let (first, cut) = ended_at_pause(&line).unwrap();
        assert_eq!(first.words.len(), 21);
        assert!(first.text.ends_with("w20"));
        let rest = unpublished(line.clone(), Some(&cut)).unwrap();
        assert!(rest.text.starts_with("w21 "));
        assert_eq!(rest.at, cut.at);
        assert_eq!(first.words.len() + rest.words.len(), line.words.len());
    }

    /// Shorter than a long line, a pause in its first seconds, or one among the words still
    /// settling, and no pause at all: the line runs on.
    #[test]
    fn a_line_runs_on_without_a_settled_pause() {
        assert_eq!(ended_at_pause(&said_for(10.0, 20)), None);
        assert_eq!(ended_at_pause(&said_for(13.0, 3)), None);
        assert_eq!(ended_at_pause(&said_for(13.0, 40)), None);
        assert_eq!(ended_at_pause(&said_for(13.0, 1_000)), None);
    }

    #[test]
    fn a_line_without_word_times_loses_what_was_published() {
        let cut = Cut {
            at: 5.0,
            said: "we will launch".into(),
        };
        let line = asr::LiveLine {
            text: "we will launch the portal".into(),
            at: 0.0,
            end: 6.0,
            words: Vec::new(),
        };
        assert_eq!(unpublished(line, Some(&cut)).unwrap().text, "the portal");
    }
}
