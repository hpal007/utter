//! Keep or Discard for a meeting that stops short or silent. A meeting under a minute, or one in
//! which speech detection heard nobody at any length, is not written up at Stop: the overlay asks
//! Keep or Discard first. Keep writes it up; Discard moves it to the Trash and puts its notes
//! back for the next meeting; no answer in 30 s keeps it, so ignoring the question loses nothing.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tauri::{AppHandle, Manager};
use utter_core::dictation::recording_clock;
use utter_core::meetings::{MeetingRecord, stamp};
use utter_engines::vad;

use crate::meeting::{Meetings, NotesEvent};
use crate::overlay::{self, NoticeKind, OverlayState};

/// A meeting shorter than this asks whether to keep it.
pub const ASK_UNDER_SECONDS: f64 = 60.0;
/// How long the question waits for an answer before the meeting is kept.
pub const ANSWER_TIME: Duration = Duration::from_secs(30);
/// How much of a half speech detection reads at a time, at 16 kHz: 30 s.
const SCAN_SAMPLES: usize = 16_000 * 30;
/// How often a question waiting for a dictation to end looks again.
const DICTATION_POLL: Duration = Duration::from_millis(250);
/// How long a failed Discard is said for, at least.
const NOT_DISCARDED_NOTICE: Duration = Duration::from_secs(6);

/// Why a stopped meeting is asked about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Doubt {
    /// Under [`ASK_UNDER_SECONDS`].
    Short,
    /// Speech detection heard nobody on either side.
    Silent,
}

impl Doubt {
    /// The words the overlay's question starts with.
    pub fn headline(self) -> &'static str {
        match self {
            Self::Short => "Short meeting",
            Self::Silent => "Nothing was heard",
        }
    }
}

/// Why to ask about a meeting `seconds` long, if at all. `heard` says whether speech is in it
/// (`None`: speech detection could not run) and is only run for a meeting long enough, since a
/// short one is asked about anyway.
pub fn doubt(seconds: f64, heard: impl FnOnce() -> Option<bool>) -> Option<Doubt> {
    if seconds < ASK_UNDER_SECONDS {
        return Some(Doubt::Short);
    }
    match heard() {
        Some(false) => Some(Doubt::Silent),
        Some(true) | None => None,
    }
}

/// A meeting waiting for Keep or Discard, with the calendar event its notes came for.
#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    pub id: String,
    pub notes_event: Option<NotesEvent>,
}

/// The meeting asked about now, if any: one at a time.
#[derive(Debug, Default)]
pub struct Asking(Mutex<Option<Asked>>);

impl Asking {
    /// Asks about `asked`; one asked about before and not answered is returned, to be kept.
    pub fn ask(&self, asked: Asked) -> Option<Asked> {
        self.lock().replace(asked)
    }

    /// Takes the meeting `id`'s question, answered now: `None` when it is not the one asked
    /// about (answered already, or its time ran out).
    pub fn answered(&self, id: &str) -> Option<Asked> {
        let mut asked = self.lock();
        if asked.as_ref().is_some_and(|asked| asked.id == id) {
            asked.take()
        } else {
            None
        }
    }

    /// Whether the meeting `id` is the one asked about.
    pub fn is_asked(&self, id: &str) -> bool {
        self.lock().as_ref().is_some_and(|asked| asked.id == id)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Asked>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Keep or Discard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Keep,
    Discard,
}

/// After Stop, on a thread of its own so Stop returns at once: writes the meeting `id`, `seconds`
/// long, up, or first asks Keep or Discard when it is short or nobody was heard in it.
pub fn write_up_or_ask(app: AppHandle, id: String, seconds: f64, notes_event: Option<NotesEvent>) {
    let spawned = std::thread::Builder::new()
        .name("utter-meeting-keep".into())
        .spawn(move || {
            let meetings = app.state::<Arc<Meetings>>();
            let doubt = doubt(seconds, || {
                let record = crate::meeting_transcript::read_record(meetings.folder(), &id).ok()?;
                heard_speech(meetings.models(), meetings.folder(), &record)
            });
            match doubt {
                None => crate::meeting_transcript::spawn(app.clone(), id),
                Some(doubt) => ask(&app, Asked { id, notes_event }, doubt, seconds),
            }
        });
    if let Err(error) = spawned {
        tracing::error!(%error, "no thread to decide on the stopped meeting");
    }
}

/// Shows the question for `asked` once no dictation shows, and keeps the meeting once
/// [`ANSWER_TIME`] passes unanswered after that. A meeting asked about before and not answered
/// is kept.
fn ask(app: &AppHandle, asked: Asked, doubt: Doubt, seconds: f64) {
    let meetings = app.state::<Arc<Meetings>>();
    let id = asked.id.clone();
    if let Some(earlier) = meetings.asking().ask(asked) {
        tracing::info!(meeting = %earlier.id, "another meeting is asked about; this one is kept");
        keep(app, &earlier);
    }
    tracing::info!(meeting = %id, ?doubt, seconds, "asking whether to keep the meeting");
    let question = OverlayState::KeepMeeting {
        id: id.clone(),
        headline: doubt.headline().into(),
        clock: recording_clock::text(seconds.max(0.0).floor() as i64),
    };
    let handle = app.clone();
    let timed = id.clone();
    let timer = std::thread::Builder::new()
        .name("utter-meeting-keep-timer".into())
        .spawn(move || {
            // A dictation on screen is not covered; the question waits for it to end.
            while overlay::dictating() {
                std::thread::sleep(DICTATION_POLL);
            }
            // Kept meanwhile, because another meeting is asked about: nothing to show.
            if !handle.state::<Arc<Meetings>>().asking().is_asked(&timed) {
                return;
            }
            overlay::ask_keep(&handle, question);
            std::thread::sleep(ANSWER_TIME);
            if answer(&handle, &timed, Answer::Keep) {
                tracing::info!(meeting = %timed, "no answer; the meeting is kept");
            }
        });
    if let Err(error) = timer {
        // With no timer, it is kept now rather than left waiting for good.
        tracing::error!(%error, "no timer for the question; the meeting is kept");
        answer(app, &id, Answer::Keep);
    }
}

/// Answers the question about the meeting `id`; true when it was still asked about. An answer
/// after the time ran out, or a second click, does nothing.
pub fn answer(app: &AppHandle, id: &str, answer: Answer) -> bool {
    let meetings = app.state::<Arc<Meetings>>();
    let Some(asked) = meetings.asking().answered(id) else {
        return false;
    };
    overlay::withdraw_keep_question(app, id);
    match answer {
        Answer::Keep => keep(app, &asked),
        Answer::Discard => discard(app, &asked),
    }
    true
}

/// Takes back the question about the meeting `id`, if it is asked, as it is being written up.
pub fn withdraw(app: &AppHandle, id: &str) {
    if app.state::<Arc<Meetings>>().asking().answered(id).is_some() {
        tracing::info!(meeting = %id, "its transcript was asked for; the meeting is kept");
        overlay::withdraw_keep_question(app, id);
    }
}

/// Writes the meeting up.
fn keep(app: &AppHandle, asked: &Asked) {
    tracing::info!(meeting = %asked.id, "the meeting is kept and written up");
    crate::meeting_transcript::spawn(app.clone(), asked.id.clone());
}

/// Moves the meeting to the Trash and puts its notes back; one that could not be moved is kept
/// and written up, and the overlay says why.
fn discard(app: &AppHandle, asked: &Asked) {
    let meetings = app.state::<Arc<Meetings>>();
    match meetings.discard(asked, utter_platform::trash::trash) {
        Ok(()) => {}
        Err(why) => {
            tracing::warn!(meeting = %asked.id, %why, "the meeting was not discarded; it is kept");
            overlay::tell(
                app,
                OverlayState::Notice {
                    kind: NoticeKind::Problem,
                    headline: "The meeting was not discarded.".into(),
                    detail: format!("{why} It is kept and written up."),
                    opens: None,
                },
                NOT_DISCARDED_NOTICE,
            );
            keep(app, asked);
        }
    }
}

/// Whether either half of `record` in `dir` holds speech, read [`SCAN_SAMPLES`] at a time and
/// stopping at the first speech found, so a meeting with people in it is decided in seconds.
/// `None` when speech detection is not downloaded or a half does not read: then nobody asks, and
/// the write-up says what is wrong.
pub fn heard_speech(models: &Path, dir: &Path, record: &MeetingRecord) -> Option<bool> {
    let mut vad = match vad::SileroVad::load(models) {
        Ok(vad) => vad,
        Err(error) => {
            tracing::warn!(%error, meeting = %record.id, "no speech detection to tell a silent meeting");
            return None;
        }
    };
    let halves = [
        Some(
            record
                .mic_file_name
                .clone()
                .unwrap_or_else(|| stamp::mic_file_name(&record.id)),
        ),
        record.system_file_name.clone(),
    ];
    for name in halves.into_iter().flatten() {
        let path = dir.join(&name);
        let reader = match hound::WavReader::open(&path) {
            Ok(reader) => reader,
            Err(error) => {
                tracing::warn!(%error, file = %path.display(), "a half did not read for speech");
                return None;
            }
        };
        let mut samples = reader
            .into_samples::<i16>()
            .map(|s| s.map(|s| f32::from(s) / 32_768.0));
        let heard = any_speech(&mut samples, |piece| !vad.speech(piece).is_empty());
        match heard {
            Ok(true) => return Some(true),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(%error, file = %path.display(), "a half did not read for speech");
                return None;
            }
        }
    }
    Some(false)
}

/// Whether `speech` finds speech in any [`SCAN_SAMPLES`] piece of `samples`, read a piece at a
/// time and stopping at the first.
fn any_speech<E>(
    samples: &mut impl Iterator<Item = Result<f32, E>>,
    mut speech: impl FnMut(&[f32]) -> bool,
) -> Result<bool, E> {
    loop {
        let piece = samples
            .by_ref()
            .take(SCAN_SAMPLES)
            .collect::<Result<Vec<f32>, E>>()?;
        if piece.is_empty() {
            return Ok(false);
        }
        if speech(&piece) {
            return Ok(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_meeting_under_a_minute_is_asked_about_without_listening_to_it() {
        let mut listened = false;
        assert_eq!(
            doubt(59.9, || {
                listened = true;
                Some(true)
            }),
            Some(Doubt::Short)
        );
        assert!(!listened, "a short meeting is asked about anyway");
        assert_eq!(doubt(0.0, || None), Some(Doubt::Short));
    }

    #[test]
    fn a_minute_or_more_is_asked_about_only_when_nobody_was_heard() {
        assert_eq!(doubt(60.0, || Some(true)), None);
        assert_eq!(doubt(220.0, || Some(false)), Some(Doubt::Silent));
        // Speech detection could not run: written up as before, never asked.
        assert_eq!(doubt(220.0, || None), None);
    }

    #[test]
    fn the_question_says_short_or_silent() {
        assert_eq!(Doubt::Short.headline(), "Short meeting");
        assert_eq!(Doubt::Silent.headline(), "Nothing was heard");
    }

    fn asked(id: &str) -> Asked {
        Asked {
            id: id.into(),
            notes_event: None,
        }
    }

    #[test]
    fn an_answer_counts_once_and_only_for_the_meeting_asked_about() {
        let asking = Asking::default();
        assert_eq!(asking.ask(asked("a")), None);
        assert_eq!(asking.answered("b"), None, "not the one asked about");
        assert_eq!(asking.answered("a"), Some(asked("a")));
        // The timer's Keep after a click, or a second click, finds nothing to answer.
        assert_eq!(asking.answered("a"), None);
    }

    #[test]
    fn a_new_question_hands_back_the_unanswered_one_to_keep() {
        let asking = Asking::default();
        asking.ask(asked("a"));
        assert_eq!(asking.ask(asked("b")), Some(asked("a")));
        assert!(!asking.is_asked("a") && asking.is_asked("b"));
        assert_eq!(asking.answered("a"), None);
        assert_eq!(asking.answered("b"), Some(asked("b")));
    }

    /// The timer answers Keep after 30 s: it takes the question when nobody clicked, and finds
    /// nothing when Discard came first.
    #[test]
    fn an_unanswered_question_is_kept_after_thirty_seconds() {
        assert_eq!(ANSWER_TIME, Duration::from_secs(30));
        let asking = Asking::default();
        asking.ask(asked("ignored"));
        assert_eq!(asking.answered("ignored"), Some(asked("ignored")), "kept");
        asking.ask(asked("discarded"));
        assert!(asking.answered("discarded").is_some(), "the click");
        assert_eq!(asking.answered("discarded"), None, "the timer, later");
    }

    #[test]
    fn speech_is_looked_for_a_piece_at_a_time_until_found() {
        let mut pieces = 0;
        let mut samples = (0..SCAN_SAMPLES * 3 + 5).map(|i| Ok::<f32, ()>(i as f32));
        let found = any_speech(&mut samples, |piece| {
            pieces += 1;
            piece.len() == SCAN_SAMPLES && piece[0] >= SCAN_SAMPLES as f32
        });
        assert_eq!(found, Ok(true));
        assert_eq!(pieces, 2, "stops at the first piece with speech");

        let mut pieces = 0;
        let mut silent = (0..SCAN_SAMPLES + 1).map(|_| Ok::<f32, ()>(0.0));
        assert_eq!(
            any_speech(&mut silent, |_| {
                pieces += 1;
                false
            }),
            Ok(false)
        );
        assert_eq!(pieces, 2, "every piece, the short last one too");

        let mut broken = [Ok(0.0), Err("cut short")].into_iter();
        assert_eq!(any_speech(&mut broken, |_| false), Err("cut short"));
    }
}
