//! The dictation controller: one thread owns the loaded speech model and the recording, and
//! turns shortcut presses into text in the focused field (record, transcribe, clean up,
//! deliver, then record in History). Also runs Clean Again and Retry on History rows.

use crate::banner;
use crate::clean_ahead::CleanAhead;
use crate::cleanup::{self, Cleanup};
use crate::context::{self, ContextRead};
use crate::dictionary::DictionaryStore;
use crate::history::{self, History};
use crate::learning::{Learning, Pasted};
use crate::live_words::LiveWords;
use crate::notices;
use crate::overlay;
use crate::read_ahead::ReadAhead;
use crate::session::{ActiveRecording, DictationAction, SessionInputs, ShortcutSession};
use crate::settings::{Settings, SettingsExt, SettingsStore};
use std::collections::{HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tauri::AppHandle;
use utter_core::app::notice_ledger::{Familiarity, Notice};
use utter_core::context::cursor_context::CursorContext;
use utter_core::dictation::delivery_target::{
    self, DeliveryOutcome, OfferReason, SecureInputState,
};
use utter_core::dictation::dictation_delivery::{self, Target as Destination};
use utter_core::dictation::dictation_pieces;
use utter_core::dictation::live_audio_level::LiveAudioLevel;
use utter_core::dictation::partial::StableTranscript;
use utter_core::dictation::release_tail::{self, ReleaseTail};
use utter_core::dictation::sounds::Sound;
use utter_core::dictation::stand_in_notice::StandInNotice;
use utter_core::dictation::{
    cleanup_timeout, decode_threads, transcript_commands, void_dictation, written_forms,
};
use utter_core::dictionary::replacements;
use utter_core::dictionary::snippet_expansion::{self, Prepared};
use utter_core::dictionary::{DictionaryEntry, Kind, export, word_correction};
use utter_core::history::item::{Intent, Item};
use utter_core::history::{language_tag, retention};
use utter_core::models::{cleanup_notice, engine_label};
use utter_core::shortcuts::binding::Kind as BindingKind;
use utter_core::shortcuts::matcher::ShortcutEvent;
use utter_core::shortcuts::session::{self as shortcut_session, Mode};
use utter_core::style::{structured_output, style_resolution};
use utter_engines::{asr, models};
use utter_platform::audio::{self, AudioChunk, LevelTap, MicCapture, Microphone, ReadyMic};
use utter_platform::context::{App, Target};
use utter_platform::delivery;
use utter_platform::hotkey;
use utter_platform::permissions::{self, Permission, PermissionKind};
use utter_platform::sounds::Sounds;

/// CPU threads for the speech recognizer, picked once from this machine's core count.
/// Live meeting transcription shares the same recognizer when it uses the same model.
pub fn recognizer_threads() -> u32 {
    static THREADS: OnceLock<u32> = OnceLock::new();
    *THREADS.get_or_init(|| {
        let logical = std::thread::available_parallelism().map_or(2, std::num::NonZero::get);
        decode_threads::for_machine(utter_platform::machine::performance_cores(), logical)
    })
}

/// Settings at the speech model's row, where a notice about the model sends its click.
const SPEECH_MODEL_PAGE: &str = "setup:dictation:Speech model";
/// Settings at the microphone's row.
const MICROPHONE_PAGE: &str = "setup:dictation:Microphone";
/// The window's page a dictation the speech model failed on is retried from.
const HISTORY_PAGE: &str = "dictation";
/// How often the overlay's level meter updates: about 30 Hz, enough for smooth bars without
/// flooding the webview.
const LEVEL_INTERVAL: Duration = Duration::from_millis(33);
/// How long a finished dictation waits for each read still running: the context read and the
/// key-up target.
const CONTEXT_WAIT: Duration = Duration::from_secs(1);
/// Samples fed to the model at a time when Retry transcribes a kept recording: 100 ms.
const RETRY_CHUNK: usize = 1_600;
/// A key held at least this long was held to speak, not brushed.
const SPOKEN_HOLD: Duration = Duration::from_millis(500);
/// How often a paste looks whether the key held for the next dictation is up.
const HOLD_KEY_POLL: Duration = Duration::from_millis(20);
/// How long after the paste the field is read back to check the words landed. A later second
/// read belongs to the correction watch (`learning`).
const READ_BACK_DELAY: Duration = Duration::from_millis(120);

/// Messages the dictation controller receives.
#[derive(Debug)]
pub enum Command {
    /// A shortcut key went down or up; `at` is when the key event arrived.
    Key { event: ShortcutEvent, at: Instant },
    /// Escape went down.
    Escape,
    /// ✓ on a hands-free dictation, or ⌥↩: stop and type the words.
    Finish,
    /// ✕ on a hands-free dictation, or ⌥⎋: throw it away.
    Throw,
    /// The chosen model, language, microphone or sounds changed, or a model was installed or
    /// removed: open the microphone and output the next dictation needs (Windows), and swap the
    /// loaded model for the one a dictation now needs.
    ModelChanged,
    /// Clean Again or Retry on a History row, run between dictations. The reply carries the
    /// text a Retry copied, or why it did not run.
    Redo {
        again: Redo,
        id: String,
        turns: TurnsHandle,
        reply: Sender<Result<Option<String>, String>>,
    },
    /// A redo asks for its turn ([`RedoTurns`]).
    RedoTurn(TurnRequest),
    /// A redo's turn ended: wakes the thread to give the next one.
    RedoTurnOver,
    /// A dictation is written and delivered, or given up ([`Finisher`]).
    Finished,
}

/// Which redo to run on a History row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Redo {
    /// Run cleanup again on the stored raw transcript.
    CleanAgain,
    /// Transcribe the kept recording again, then clean it up.
    Retry,
}

/// A redo's request for a turn.
#[derive(Debug)]
pub struct TurnRequest {
    /// Told when the turn begins, with the clean-ahead threads to join first.
    granted: Sender<Vec<JoinHandle<()>>>,
    /// Disconnects when the turn ends.
    ended: Receiver<()>,
}

/// Asks the dictation thread for a redo's turns.
#[derive(Debug, Clone)]
pub struct TurnsHandle(Sender<Command>);

impl TurnsHandle {
    /// Waits for a turn, however long dictations and earlier redos take; an error only once the
    /// dictation thread has stopped.
    fn wait(&self) -> Result<Turn, String> {
        let stopped = || "The dictation thread has stopped.".to_owned();
        let (granted, grant) = mpsc::channel();
        let (held, ended) = mpsc::channel();
        self.0
            .send(Command::RedoTurn(TurnRequest { granted, ended }))
            .map_err(|_| stopped())?;
        let pieces = grant.recv().map_err(|_| stopped())?;
        let turn = Turn {
            held: Some(held),
            commands: self.0.clone(),
        };
        // A piece of an earlier dictation may still be at the helper.
        for piece in pieces {
            let _ = piece.join();
        }
        Ok(turn)
    }
}

/// A redo's turn with the cleanup helper and the clipboard. Dropping it ends it, also when the
/// redo's thread panics.
struct Turn {
    /// Dropped first, so the turn is over before the dictation thread is woken.
    held: Option<Sender<()>>,
    commands: Sender<Command>,
}

impl Drop for Turn {
    fn drop(&mut self) {
        drop(self.held.take());
        let _ = self.commands.send(Command::RedoTurnOver);
    }
}

/// A redo's turn in progress, as whoever waits for its end sees it.
#[derive(Debug, Clone)]
struct RunningTurn(Arc<Mutex<Receiver<()>>>);

impl RunningTurn {
    /// Waits for the turn to end, at most `limit`; whether it did. The receiver is only looked at,
    /// never held, so the dictation thread and the one writing a dictation may both ask.
    fn wait(&self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            if lock(&self.0).try_recv() != Err(TryRecvError::Empty) {
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            std::thread::sleep(left.min(Duration::from_millis(10)));
        }
    }
}

/// The redos' turns, given by the dictation thread one at a time and only between dictations:
/// the cleanup helper takes one request at a time, and the clipboard is shared. A dictation may
/// begin during a turn; it waits for the turn's end before its own cleanup and paste.
#[derive(Debug, Default)]
struct RedoTurns {
    waiting: VecDeque<TurnRequest>,
    /// The turn given last; `None` before the first.
    current: Option<RunningTurn>,
    /// Clean-ahead threads that may still be cleaning a piece of an earlier dictation.
    pieces: Vec<JoinHandle<()>>,
}

impl RedoTurns {
    /// Whether no redo has a turn.
    fn is_free(&self) -> bool {
        self.running().is_none()
    }

    /// The turn in progress, if any.
    fn running(&self) -> Option<RunningTurn> {
        self.current
            .clone()
            .filter(|turn| !turn.wait(Duration::ZERO))
    }

    /// Keeps a dictation's clean-ahead thread for the next turn to join.
    fn after(&mut self, piece: JoinHandle<()>) {
        self.pieces.retain(|thread| !thread.is_finished());
        self.pieces.push(piece);
    }

    /// Gives the next waiting redo its turn, once the one before has ended. Called only while
    /// no dictation is recorded or written.
    fn give_next(&mut self) {
        while self.is_free()
            && let Some(TurnRequest { granted, ended }) = self.waiting.pop_front()
        {
            match granted.send(std::mem::take(&mut self.pieces)) {
                Ok(()) => self.current = Some(RunningTurn(Arc::new(Mutex::new(ended)))),
                // The redo is gone; the next one joins the pieces.
                Err(mpsc::SendError(pieces)) => self.pieces = pieces,
            }
        }
    }
}

/// The handle the rest of the app uses to send commands to the dictation thread.
#[derive(Debug, Clone)]
pub struct Dictation {
    commands: Sender<Command>,
    /// The History rows being cleaned again or retried.
    busy: Arc<Mutex<HashSet<String>>>,
}

impl Dictation {
    /// Starts the dictation thread.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        app: AppHandle,
        settings: Arc<SettingsStore>,
        dictionary: Arc<DictionaryStore>,
        cleanup: Cleanup,
        history: Option<Arc<History>>,
        learning: Arc<Learning>,
        speech: Arc<asr::Shared>,
        models_dir: PathBuf,
    ) -> Self {
        let (commands, received) = mpsc::channel();
        let stand_in = Arc::new(Mutex::new(StandInNotice::new()));
        let newest = Newest::default();
        let hold_key = Arc::new(AtomicBool::new(false));
        let (ended, to_finish) = mpsc::channel();
        let finisher = Finisher {
            app: app.clone(),
            settings: Arc::clone(&settings),
            cleaner: Cleaner {
                cleanup: cleanup.clone(),
                dictionary: Arc::clone(&dictionary),
                learning: Arc::clone(&learning),
            },
            history: history.clone(),
            stand_in: Arc::clone(&stand_in),
            newest: newest.clone(),
            hold_key: Arc::clone(&hold_key),
            number: 0,
        };
        let done = commands.clone();
        let spawned = std::thread::Builder::new()
            .name("utter-dictation-finish".into())
            .spawn(move || finisher.run(&to_finish, &done));
        if let Err(error) = spawned {
            tracing::error!(%error, "the thread that writes dictations could not start");
        }
        let worker = Worker {
            app,
            settings,
            dictionary,
            cleanup,
            history,
            learning,
            speech,
            models_dir,
            loaded: None,
            shortcuts: ShortcutSession::default(),
            stand_in,
            newest,
            hold_key,
            ended,
            finishing: 0,
            inbox: VecDeque::new(),
            commands: None,
            deferred: Vec::new(),
            turns: RedoTurns::default(),
            sounds: Sounds::start(),
            ready_mic: ReadyMic::new(),
            key_at: None,
            last_load: None,
        };
        let spawned = std::thread::Builder::new()
            .name("utter-dictation".into())
            .spawn(move || worker.run(received));
        if let Err(error) = spawned {
            tracing::error!(%error, "the dictation thread could not start");
        }
        Self {
            commands,
            busy: Arc::default(),
        }
    }

    /// Sends `command` to the dictation thread; logs if the thread has stopped.
    pub fn send(&self, command: Command) {
        if self.commands.send(command).is_err() {
            tracing::error!("the dictation thread has stopped");
        }
    }

    /// Runs `again` on History row `id` in its turn between dictations, and blocks until done.
    /// A row already being redone is refused.
    pub fn redo(&self, again: Redo, id: &str) -> Result<Option<String>, String> {
        if !lock(&self.busy).insert(id.to_owned()) {
            return Err("This dictation is already being cleaned.".into());
        }
        let (reply, answer) = mpsc::channel();
        self.send(Command::Redo {
            again,
            id: id.to_owned(),
            turns: TurnsHandle(self.commands.clone()),
            reply,
        });
        let result = answer
            .recv()
            .unwrap_or_else(|_| Err("The dictation thread has stopped.".into()));
        lock(&self.busy).remove(id);
        result
    }

    /// Whether History row `id` is being cleaned again or retried.
    pub fn is_busy(&self, id: &str) -> bool {
        lock(&self.busy).contains(id)
    }
}

/// Locks `mutex`, ignoring poisoning: the guarded set stays valid if a holder panicked.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The loaded speech model and its id; live meeting transcription shares it when it uses the
/// same model.
#[derive(Clone)]
struct LoadedModel {
    id: String,
    recognizer: Arc<asr::Recognizer>,
}

/// A dictation in progress.
struct Recording {
    /// Which dictation this is ([`Newest`]).
    number: u64,
    /// Taken when the microphone is stopped.
    capture: Option<MicCapture>,
    /// Keeps the user's dictation out of a meeting recording while this microphone is open.
    meeting: crate::meeting::Dictating,
    /// Audio from the microphone.
    chunks: Receiver<AudioChunk>,
    /// The recognizer's stream for this dictation.
    stream: asr::Stream,
    /// The words the circle shows while the user speaks, from a model that gives them.
    live: Option<LiveWords>,
    /// Reads the dictation while it is spoken, for a model that reads whole.
    reading: Option<ReadAhead>,
    started: Instant,
    /// Seconds of audio fed to the recognizer.
    audio_seconds: f64,
    /// Each chunk's RMS, for deciding whether it was speech.
    levels: void_dictation::Levels,
    /// Keeps the overlay's level and clock moving on its own thread, until the microphone stops.
    meter: Option<Meter>,
    /// Time spent in the recognizer.
    decode_time: Duration,
    /// The microphone's name.
    device: String,
    /// Every sample, which History keeps as the dictation's recording.
    samples: Vec<f32>,
    /// When the key was let go, and what has been heard since: listening goes on briefly so
    /// the last word is not cut off.
    released: Option<(Instant, ReleaseTail)>,
    /// The release tail has heard enough to stop.
    tail_done: bool,
    /// The app in front at key down.
    app: Option<App>,
    /// The read of the text around the cursor, started at key down.
    context: Receiver<ContextRead>,
    /// That read, once it has arrived.
    context_now: Option<ContextRead>,
    /// Settings at key down.
    settings: Settings,
    /// The field in front at key up, being read.
    key_up_target: Option<Receiver<Option<Target>>>,
    /// How it was started.
    mode: Mode,
    /// A double tap keeps it going hands-free.
    locked: bool,
    /// The recording stops and is delivered at this length.
    limit: Duration,
    /// The words heard so far, for clean-ahead.
    heard: StableTranscript,
    /// How many times they changed, for the log.
    partials: u32,
    /// When they first changed, for the log.
    first_partial: Option<Duration>,
    /// Cleans finished pieces of the transcript while the user is still speaking, when cleanup
    /// is on, so key-up waits less.
    ahead: Option<CleanAhead>,
    /// Why the microphone stopped before the key was let go; words after that were never heard.
    mic_failure: Option<String>,
    /// The chosen microphone's id, when the built-in one stood in for it (the chosen one was
    /// not connected).
    stood_in_for: Option<String>,
}

/// The circle's level meter while a dictation records. Its own thread reads the microphone's
/// newest level every [`LEVEL_INTERVAL`] and shows it, because the dictation thread blocks while the model decodes a chunk (100 ms or more each second).
struct Meter {
    stop: Arc<AtomicBool>,
    hands_free: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Meter {
    /// Starts the meter thread.
    fn start(app: AppHandle, tap: LevelTap, hands_free: bool) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let hands_free = Arc::new(AtomicBool::new(hands_free));
        let (stopped, is_hands_free) = (Arc::clone(&stop), Arc::clone(&hands_free));
        let thread = std::thread::Builder::new()
            .name("utter-meter".into())
            .spawn(move || {
                let mut level = LiveAudioLevel::quick();
                while !stopped.load(Ordering::Acquire) {
                    let shown = level.normalized_level(tap.rms());
                    let hands_free = is_hands_free.load(Ordering::Relaxed);
                    overlay::set_listening(&app, shown, hands_free);
                    std::thread::sleep(LEVEL_INTERVAL);
                }
            })
            .map_err(|error| tracing::warn!(%error, "the overlay's meter did not start"))
            .ok();
        Self {
            stop,
            hands_free,
            thread,
        }
    }

    /// Shows the dictation as hands-free: the key is no longer held for it.
    fn hands_free(&self) {
        self.hands_free.store(true, Ordering::Relaxed);
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Recording {
    /// The recording as the shortcut session sees it; `None` once the key is released.
    fn running(&self) -> Option<ActiveRecording> {
        self.released
            .is_none()
            .then_some(ActiveRecording { mode: self.mode })
    }

    /// Whether the read around the cursor has arrived; until it has, a password field cannot be
    /// recognised.
    fn context_known(&mut self) -> bool {
        if self.context_now.is_none() {
            match self.context.try_recv() {
                Ok(read) => self.context_now = Some(read),
                Err(TryRecvError::Disconnected) => self.context_now = Some(ContextRead::default()),
                Err(TryRecvError::Empty) => {}
            }
        }
        self.context_now.is_some()
    }

    /// Lets the words show once the read around the cursor has arrived, unless it is a password field.
    fn show_live_words(&mut self) {
        if self.live.is_none() || !self.context_known() {
            return;
        }
        if self.context_now.as_ref().and_then(|read| read.password) == Some(true) {
            self.live = None;
        } else if let Some(live) = &self.live {
            live.allow();
        }
    }

    /// Whether the read at key down said the field is not a password field.
    fn is_not_for_a_password(&self) -> bool {
        self.context_now
            .as_ref()
            .is_some_and(|read| read.password == Some(false))
    }
}

/// Which dictation is the newest, counted from 1. One may still be written while the next records,
/// and the circle is then the next one's.
#[derive(Debug, Clone, Default)]
struct Newest(Arc<Mutex<u64>>);

impl Newest {
    /// A dictation begins; its number.
    fn begin(&self) -> u64 {
        let mut newest = lock(&self.0);
        *newest += 1;
        *newest
    }

    /// Does `act` if dictation `number` is the newest; none begins meanwhile.
    fn if_newest(&self, number: u64, act: impl FnOnce()) {
        let newest = lock(&self.0);
        if *newest == number {
            act();
        }
    }
}

/// A dictation whose microphone has stopped, to be read, cleaned and delivered.
struct Ended {
    recording: Recording,
    /// The model it was recorded for.
    loaded: LoadedModel,
    /// The redo that had its turn then, if any; no other begins before this is delivered.
    redo: Option<RunningTurn>,
    /// How long the microphone took to stop.
    stopping: Duration,
}

/// Reads, cleans and delivers each dictation once its microphone has stopped, one after another and
/// on its own thread, so the next can be spoken meanwhile.
struct Finisher {
    app: AppHandle,
    settings: Arc<SettingsStore>,
    cleaner: Cleaner,
    history: Option<Arc<History>>,
    stand_in: Arc<Mutex<StandInNotice>>,
    newest: Newest,
    /// Whether the key is held for a dictation being recorded.
    hold_key: Arc<AtomicBool>,
    /// The dictation being finished.
    number: u64,
}

/// The dictation thread's state.
struct Worker {
    app: AppHandle,
    settings: Arc<SettingsStore>,
    dictionary: Arc<DictionaryStore>,
    cleanup: Cleanup,
    history: Option<Arc<History>>,
    learning: Arc<Learning>,
    speech: Arc<asr::Shared>,
    models_dir: PathBuf,
    loaded: Option<LoadedModel>,
    /// Decides what each shortcut event does.
    shortcuts: ShortcutSession,
    /// Whether the user has been told that the built-in microphone stands in for the chosen one.
    stand_in: Arc<Mutex<StandInNotice>>,
    newest: Newest,
    /// Whether the key is held for the dictation being recorded, for the [`Finisher`].
    hold_key: Arc<AtomicBool>,
    /// Where dictations go once their microphone has stopped.
    ended: Sender<Ended>,
    /// How many of them are not delivered yet.
    finishing: usize,
    /// Commands taken from the channel early (to look for a release), handled before it.
    inbox: VecDeque<Command>,
    /// The command channel, once the thread runs.
    commands: Option<Receiver<Command>>,
    /// Commands that wait for the dictation in progress, run once it is done.
    deferred: Vec<Command>,
    /// Orders Clean Again and Retry's cleanup and copy with dictations'.
    turns: RedoTurns,
    /// Plays the start and stop sounds.
    sounds: Sounds,
    /// On Windows, the microphone kept open, not listening, for the next dictation.
    ready_mic: ReadyMic,
    /// When the key event being handled arrived, so a release is timed from the key and not from
    /// when this thread got to it.
    key_at: Option<Instant>,
    /// When the last model load ended, to tell a release during a load apart.
    last_load: Option<Instant>,
}

/// Turns a dictation's words into the text to deliver: cleanup (local helper or provider), the
/// dictionary, and learned words. Cloned onto its own thread for Clean Again and Retry, so a key
/// pressed meanwhile still starts a dictation at once.
#[derive(Debug, Clone)]
struct Cleaner {
    cleanup: Cleanup,
    dictionary: Arc<DictionaryStore>,
    learning: Arc<Learning>,
}

impl Cleaner {
    /// Runs `transcript` through [`Self::process`] again with the context the row stored.
    fn run_again(&self, settings: &Settings, item: &Item, transcript: &str) -> CleanedAgain {
        let summary = item.context_summary.clone().unwrap_or_default();
        let started = Instant::now();
        let processed = self.process(
            settings,
            transcript,
            item.bundle_id.as_deref(),
            &summary,
            &CursorContext::default(),
            None,
            None,
        );
        CleanedAgain {
            again: history::Recleaned {
                text: processed.text,
                cleanup_engine: processed
                    .cleanup
                    .map_or_else(|| engine_label::NONE.to_owned(), |(_, engine)| engine),
                cleanup_ms: Some(started.elapsed().as_millis() as i64),
                failure: None,
            },
            not_cleaned: processed.not_cleaned,
        }
    }

    /// Turns a dictation's words into the text to deliver. A snippet said alone becomes its text.
    /// Otherwise: emails, paths and amounts written out, cleanup (finishing any pieces cleaned
    /// ahead), replacements, misheard dictionary words corrected, names read on screen learned,
    /// snippets expanded, and markup removed. `held_up` is how long a dictation waited for a redo
    /// that still has the helper: its words are then not cleaned and go as heard.
    #[allow(clippy::too_many_arguments)]
    fn process(
        &self,
        settings: &Settings,
        transcript: &str,
        app_id: Option<&str>,
        context_summary: &str,
        cursor: &CursorContext,
        ahead: Option<CleanAhead>,
        held_up: Option<Duration>,
    ) -> Processed {
        let dictionary = self.dictionary.get();
        let prepared = snippet_expansion::prepare(transcript, &dictionary.snippets);
        if let Prepared::WholeUtterance(snippet) = &prepared {
            tracing::info!("snippet pasted");
            return Processed {
                text: snippet.payload.clone(),
                ..Processed::default()
            };
        }
        // Emails, paths and amounts written as typed, so cleanup sees them that way.
        let for_cleanup = written_forms::written(match &prepared {
            Prepared::Inline { marked, .. } => marked,
            _ => transcript,
        });
        let vocabulary: Vec<String> = export::vocabulary_terms(&dictionary.entries)
            .into_iter()
            .map(str::to_owned)
            .collect();
        let extras = cleanup::Extras {
            snippet_markers: matches!(prepared, Prepared::Inline { .. }),
            vocabulary: vocabulary.clone(),
            category: style_resolution::category(app_id),
            context_summary: context_summary.to_owned(),
        };
        let cleaned = if for_cleanup.trim().is_empty() {
            None
        } else if let Some(waited) = held_up {
            Cleanup::not_run(
                settings,
                &for_cleanup,
                "another dictation was still being cleaned again",
                waited,
            )
        } else {
            let pieced = match ahead {
                Some(ahead) if matches!(prepared, Prepared::None) && Cleanup::is_set(settings) => {
                    // Wait for the pieces no longer than cleaning the whole would take.
                    let deadline = Instant::now()
                        + Duration::from_secs_f64(cleanup_timeout::budget_for(&for_cleanup));
                    let pieced = ahead.finish(&for_cleanup, deadline, |text| {
                        self.cleanup.run(settings, text, &extras)
                    });
                    // A piece the checks refused, cleaned on its own, may pass as part of the
                    // whole: the whole is cleaned once more while there is time.
                    match pieced {
                        Some(outcome) if outcome.failure.is_some() && Instant::now() < deadline => {
                            tracing::info!(
                                why = outcome.failure.as_deref().unwrap_or_default(),
                                "the pieces cleaned ahead did not land; cleaning the whole"
                            );
                            None
                        }
                        other => other,
                    }
                }
                Some(_) => {
                    tracing::info!("cleaned whole: a snippet inside");
                    None
                }
                None => None,
            };
            pieced.or_else(|| self.cleanup.run(settings, &for_cleanup, &extras))
        };
        if let Some(outcome) = &cleaned {
            match &outcome.failure {
                None => tracing::info!(ms = outcome.milliseconds, "cleanup done"),
                Some(why) => tracing::warn!(
                    ms = outcome.milliseconds,
                    why,
                    "cleanup did not land; the words go as heard"
                ),
            }
        }
        let mut not_cleaned = match &cleaned {
            Some(outcome) => outcome.failure.clone(),
            None if Cleanup::is_set(settings) => Some("there were no words to clean".to_owned()),
            None => Some("cleanup is off".to_owned()),
        };
        // A cleanup that lost a snippet marker gives way to the words as heard, and is recorded
        // as one that failed.
        let mut rejected = false;
        let landed = cleaned
            .as_ref()
            .filter(|o| o.failure.is_none())
            .map(|o| o.text.as_str())
            .filter(|text| {
                let kept = snippet_expansion::kept_every_marker(text, &prepared);
                if !kept {
                    tracing::warn!("the cleanup lost a snippet; the words go as heard");
                    not_cleaned = Some("the cleanup lost a snippet".to_owned());
                    rejected = true;
                }
                kept
            });
        let base = landed.unwrap_or(&for_cleanup);
        let replaced = replacements::apply_counting(base, &dictionary.entries);
        // Correct misheard dictionary words.
        self.learning
            .prefetch(&words_to_check(&replaced.text, &dictionary.entries));
        let corrected = word_correction::apply(&replaced.text, &dictionary.entries, &|w| {
            self.learning.is_everyday(w)
        });
        if corrected.heard_forms + corrected.near_misses > 0 {
            tracing::info!(
                heard_forms = corrected.heard_forms,
                near_misses = corrected.near_misses,
                "misheard dictionary words put back"
            );
        }
        let delivered_words = base;
        let mut used = replaced.used_entry_ids;
        used.extend(corrected.used_entry_ids);
        used.extend(replacements::boosts_used(
            delivered_words,
            &dictionary.entries,
        ));
        self.dictionary.record_use(&used);
        // Learn a name read on screen and then dictated.
        if !cursor.is_secure_field && !cursor.proper_nouns.is_empty() {
            let lowered: Vec<String> = cursor
                .proper_nouns
                .iter()
                .map(|name| name.to_lowercase())
                .collect();
            self.learning.prefetch(&lowered);
            let learned =
                self.dictionary
                    .learn_names(&cursor.proper_nouns, delivered_words, &|w| {
                        self.learning.is_everyday(w)
                    });
            if learned > 0 {
                tracing::info!(learned, "names read on screen learned");
            }
        }
        let spliced = snippet_expansion::splice(&corrected.text, &prepared);
        Processed {
            text: structured_output::render(&spliced),
            not_cleaned,
            cleanup: cleaned.map(|o| {
                let engine = if rejected {
                    engine_label::failed(engine_label::producer(&o.engine))
                } else {
                    o.engine
                };
                (o.milliseconds, engine)
            }),
        }
    }
}

/// A Clean Again or Retry ready to finish off the dictation thread: the row and the words to
/// clean.
struct RedoJob {
    id: String,
    history: Arc<History>,
    item: Item,
    settings: Settings,
    words: RedoWords,
}

/// The result of cleaning a row's words again.
struct CleanedAgain {
    /// The new values for the row.
    again: history::Recleaned,
    /// Why cleanup did not clean the words, when it did not (see `Processed::not_cleaned`).
    not_cleaned: Option<String>,
}

/// The words a redo cleans.
enum RedoWords {
    /// Clean Again: the row's words as heard.
    Heard(String),
    /// Retry: the kept recording, transcribed again with this model off the dictation thread.
    Again {
        recording: PathBuf,
        model: LoadedModel,
    },
}

impl RedoJob {
    /// Transcribes a Retry's recording again, then cleans the words and updates the row, each in
    /// a turn of its own, so a dictation begun while it cleaned has the clipboard first. A
    /// Retry's text is copied and returned.
    fn finish(self, cleaner: &Cleaner, turns: &TurnsHandle) -> Result<Option<String>, String> {
        let started = Instant::now();
        let (transcript, engine) = match &self.words {
            RedoWords::Heard(transcript) => (transcript.clone(), None),
            RedoWords::Again { recording, model } => {
                let terms = cleaner.dictionary.hotword_terms();
                match transcribe_again(&self.settings, recording, model, &terms) {
                    Ok(transcript) => (transcript, Some(engine_label::local_model(&model.id))),
                    Err(why) => {
                        self.history.record_retry_failed(&self.id, &why)?;
                        return Err(why);
                    }
                }
            }
        };
        // A Retry is timed to the end of its transcription.
        let heard_in = started.elapsed();
        let turn = turns.wait()?;
        let cleaned = cleaner.run_again(&self.settings, &self.item, &transcript);
        drop(turn);
        let _turn = turns.wait()?;
        self.keep(&transcript, engine, heard_in, cleaned)
    }

    /// Updates the row with what cleanup made of `transcript`. A Clean Again that cleanup did not
    /// clean leaves the row as it was and returns why. A Retry records the new transcript and
    /// cleaned text; its text is copied and returned unless cleanup failed or it is empty.
    fn keep(
        &self,
        transcript: &str,
        engine: Option<String>,
        heard_in: Duration,
        cleaned: CleanedAgain,
    ) -> Result<Option<String>, String> {
        let CleanedAgain {
            again: cleaned,
            not_cleaned,
        } = cleaned;
        let Some(engine) = engine else {
            if let Some(why) = not_cleaned {
                return Err(format!(
                    "Not cleaned again ({why}); the dictation keeps its text."
                ));
            }
            self.history.record_cleaned_again(&self.id, &cleaned)?;
            return Ok(None);
        };
        let language =
            language_tag::resolve(None, Some(spoken_language(&self.settings)), transcript);
        self.history.record_retried(
            &self.id,
            &history::Retranscribed {
                raw: transcript,
                engine: &engine,
                ms: heard_in.as_millis() as i64,
                language: language.as_ref().map(|l| l.code.as_str()),
                language_source: language.as_ref().map(|l| l.source.as_str()),
            },
            &cleaned,
        )?;
        let text = cleaned.text.trim();
        if cleaned.failure.is_some() || text.is_empty() {
            return Ok(None);
        }
        delivery::copy(text).map_err(|e| e.to_string())?;
        Ok(Some(text.to_owned()))
    }
}

/// A dictation once transcribed, ready for processing and delivery.
struct Transcribed {
    /// The History row's id.
    id: String,
    /// The words as heard.
    raw: String,
    /// How long transcription took after the key was released.
    transcription: Duration,
    /// When the key was let go.
    released: Instant,
    /// The app in front at key down.
    app: Option<App>,
    /// How long the context read took.
    context_ms: Option<i64>,
    /// How long the speech lasted.
    duration_ms: Option<i64>,
    /// Cursor Context's two-sentence summary of the screen; empty when none came in time.
    context_summary: String,
    /// The speech model's id.
    model: String,
    /// Why the microphone stopped before the key was let go, when it did.
    mic_failure: Option<String>,
    /// Why the speech model failed on some of the audio, when it did: words are missing.
    read_failure: Option<String>,
    /// The microphone used and the chosen one's id, when the built-in one stood in for it.
    stood_in: Option<(String, String)>,
    /// Whether the words were spoken into a password field; `None` when that is not known. Unless
    /// it is known they were not, they are not cleaned, kept in History or learned from.
    password: Option<bool>,
}

impl Transcribed {
    /// Whether the words are, or may be, a password.
    fn is_private(&self) -> bool {
        self.password != Some(false)
    }
}

/// What `process` made of a dictation's words.
#[derive(Debug, Default)]
struct Processed {
    /// The text to deliver.
    text: String,
    /// Why cleanup did not clean the words, when it did not: it is off, there were none, or it
    /// did not land. A snippet said alone needs no cleanup.
    not_cleaned: Option<String>,
    /// Cleanup's time in ms and the engine label, when cleanup ran.
    cleanup: Option<(u64, String)>,
}

/// The lowercase words word correction asks the spell checker about: those of `text` and of the
/// boost entries.
fn words_to_check(text: &str, entries: &[DictionaryEntry]) -> Vec<String> {
    let boosts = entries
        .iter()
        .filter(|e| e.kind == Kind::Boost)
        .map(|e| e.normalized_word());
    text.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '\u{2019}' && c != '-')
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .chain(boosts.flat_map(|w| {
            w.split(' ')
                .filter(|p| !p.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        }))
        .collect()
}

/// What a finished dictation records in History.
struct Finished<'a> {
    id: &'a str,
    raw: &'a str,
    /// The text handed to the paste.
    text: &'a str,
    /// What cleanup took and which engine ran it.
    cleanup: Option<(u64, String)>,
    transcription: Duration,
    delivered: Delivered,
    app: Option<&'a App>,
    context_ms: Option<i64>,
    duration_ms: Option<i64>,
    /// Cursor Context's summary sent with it; empty when none was.
    context_summary: &'a str,
    /// The speech model's id.
    model: &'a str,
    /// Why the microphone stopped before the key was let go, when it did.
    mic_failure: Option<&'a str>,
    /// Why the speech model failed on the audio or some of it, when it did.
    read_failure: Option<&'a str>,
}

/// How delivery went.
#[derive(Debug, Default)]
struct Delivered {
    /// Pasted into an app that did not answer, and left on the clipboard too, with a notice.
    left_on_clipboard: bool,
    /// What reached the app; `None` when nothing did.
    text: Option<String>,
    /// How long the paste took.
    took: Option<Duration>,
    /// Why the paste failed.
    failure: Option<String>,
    /// Whether the words were verified in the field, offered instead, and so on.
    outcome: Option<DeliveryOutcome>,
    /// The field it was pasted into.
    pasted_into: Option<Target>,
    /// The read-back did not confirm the words, so the correction watch reads the field again.
    recheck: bool,
    /// Return was pressed after the paste.
    pressed_return: bool,
}

impl Worker {
    /// The dictation thread's loop: handles shortcut events and commands, feeds audio to the
    /// recognizer while recording, and finishes a dictation once its release tail is done.
    fn run(mut self, commands: Receiver<Command>) {
        self.commands = Some(commands);
        self.warm_at_launch();
        let mut recording: Option<Recording> = None;
        loop {
            for action in self
                .shortcuts
                .tick(Instant::now(), hotkey::modifier_is_down)
            {
                self.carry_out(action, &mut recording);
            }
            if let Some(active) = recording.as_mut() {
                if self.drain(active) && active.released.is_none() {
                    self.microphone_lost(active);
                }
                if active.released.is_none() && active.started.elapsed() >= active.limit {
                    tracing::info!(
                        minutes = active.limit.as_secs() / 60,
                        "recording limit reached"
                    );
                    self.stop(active, None);
                }
                // A microphone that delivers nothing after the release still ends on time.
                let cap = Duration::from_secs_f64(release_tail::LONGEST + 0.1);
                let ended = active
                    .released
                    .is_some_and(|(at, _)| active.tail_done || at.elapsed() >= cap);
                if ended {
                    if let Some(done) = recording.take() {
                        self.hear_out(done);
                    }
                    self.run_queued_work(&mut recording);
                    self.update_escape(recording.as_ref());
                    continue;
                }
            }
            self.note_hold_key(recording.as_ref());
            let wait = if recording.is_some() {
                Some(Duration::from_millis(15))
            } else {
                self.shortcuts
                    .next_deadline()
                    .map(|at| at.saturating_duration_since(Instant::now()))
            };
            let command = self.next_command(wait);
            match command {
                Ok(Command::Key { event, at }) => {
                    let inputs = self.session_inputs(recording.as_ref());
                    self.key_at = Some(at);
                    for action in self.shortcuts.event(&event, at, &inputs) {
                        self.carry_out(action, &mut recording);
                    }
                    self.key_at = None;
                }
                Ok(Command::Escape) => {
                    let running = recording.as_ref().and_then(Recording::running);
                    for action in self.shortcuts.escape(running) {
                        self.carry_out(action, &mut recording);
                    }
                }
                // ⌥↩ and ⌥⎋, only while the dictation still records.
                Ok(Command::Finish) => {
                    if let Some(active) = recording.as_mut().filter(|r| r.released.is_none()) {
                        self.stop(active, None);
                    }
                }
                Ok(Command::Throw) => {
                    if let Some(active) = recording.take_if(|r| r.released.is_none()) {
                        self.discard(active);
                    }
                }
                // A model change, Clean Again and Retry wait for the dictation in progress.
                Ok(waiting @ (Command::ModelChanged | Command::Redo { .. })) => {
                    if recording.is_some() {
                        self.deferred.push(waiting);
                    } else {
                        self.handle_idle(waiting);
                    }
                }
                // Given, as the next one is, once no recording is left (`run_queued_work`).
                Ok(Command::RedoTurn(request)) => self.turns.waiting.push_back(request),
                Ok(Command::RedoTurnOver) | Err(RecvTimeoutError::Timeout) => {}
                Ok(Command::Finished) => {
                    self.finishing = self.finishing.saturating_sub(1);
                    if recording.is_none() && self.finishing == 0 {
                        self.learning.set_busy(false);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
            // A key or Escape may have discarded the recording: run what waited for it.
            self.run_queued_work(&mut recording);
            self.update_escape(recording.as_ref());
        }
    }

    /// Notes whether the key is held for `recording`: nothing is pasted meanwhile.
    fn note_hold_key(&self, recording: Option<&Recording>) {
        let held =
            recording.and_then(Recording::running) == Some(ActiveRecording { mode: Mode::Hold });
        self.hold_key.store(held, Ordering::SeqCst);
    }

    /// Once no recording is left, however it ended: runs the start pressed while it finished,
    /// then the commands that waited for it, then a waiting redo's turn once every dictation is
    /// delivered (which all keep waiting if that start began a new recording).
    fn run_queued_work(&mut self, recording: &mut Option<Recording>) {
        if recording.is_some() {
            return;
        }
        if let Some(action) = self.shortcuts.take_queued() {
            tracing::info!("queued start fired");
            self.carry_out(action, recording);
        }
        if recording.is_none() {
            for command in std::mem::take(&mut self.deferred) {
                self.handle_idle(command);
            }
            if self.finishing == 0 {
                self.turns.give_next();
            }
        }
    }

    /// The next command: one taken early, else from the channel, waiting up to `wait` (forever
    /// when `None`).
    fn next_command(&mut self, wait: Option<Duration>) -> Result<Command, RecvTimeoutError> {
        if let Some(command) = self.inbox.pop_front() {
            return Ok(command);
        }
        let Some(commands) = self.commands.as_ref() else {
            return Err(RecvTimeoutError::Disconnected);
        };
        match wait {
            Some(wait) => commands.recv_timeout(wait),
            None => commands.recv().map_err(|_| RecvTimeoutError::Disconnected),
        }
    }

    /// Moves every command already sent into the inbox.
    fn take_sent_commands(&mut self) {
        while let Some(command) = self.commands.as_ref().and_then(|c| c.try_recv().ok()) {
            self.inbox.push_back(command);
        }
    }

    /// What the shortcut session needs to know besides the event.
    fn session_inputs(&self, recording: Option<&Recording>) -> SessionInputs {
        let settings = self.settings.get();
        let hold = settings.binding(utter_core::shortcuts::Role::Hold);
        SessionInputs {
            running: recording.and_then(Recording::running),
            busy: recording.is_some_and(|r| r.released.is_some()),
            hold_modifier: (hold.kind == BindingKind::ModifierKey).then_some(hold.key_code),
            start_delay: Duration::from_millis(u64::from(settings.start_delay_ms)),
        }
    }

    /// Swallows Escape (keeps it from the focused app) only while it would cancel something.
    fn update_escape(&self, recording: Option<&Recording>) {
        hotkey::set_escape_consumed(
            self.shortcuts
                .escape_cancels(recording.and_then(Recording::running)),
        );
    }

    /// Carries out an action the shortcut session decided.
    fn carry_out(&mut self, action: DictationAction, recording: &mut Option<Recording>) {
        match action {
            DictationAction::Start { mode, locked } => {
                if recording.is_some() {
                    return;
                }
                if mode == Mode::Hold
                    && let Some(released) = self.release_already_queued()
                {
                    // Pressed and released while the last dictation was finishing or a model
                    // was loading.
                    tracing::info!("released before start");
                    if self
                        .key_at
                        .zip(self.last_load)
                        .is_some_and(|(at, done)| at < done)
                    {
                        self.news(
                            "The speech model was loading",
                            "It is ready now: hold the key again.",
                        );
                    } else if self
                        .key_at
                        .is_some_and(|at| released.saturating_duration_since(at) >= SPOKEN_HOLD)
                    {
                        self.news(
                            "That dictation was not recorded",
                            "The one before it had not ended yet. Hold the key again.",
                        );
                    }
                    return;
                }
                self.hold_key.store(mode == Mode::Hold, Ordering::SeqCst);
                *recording = self.begin(mode, locked);
                if recording.is_none() {
                    self.shortcuts.stopped();
                }
            }
            DictationAction::Stop => {
                if let Some(active) = recording.as_mut() {
                    self.stop(active, self.key_at);
                }
            }
            DictationAction::Discard => {
                if let Some(active) = recording.take() {
                    self.discard(active);
                }
            }
            DictationAction::ToToggle { locked } => {
                if let Some(active) = recording.as_mut() {
                    active.mode = Mode::Toggle;
                    active.locked |= locked;
                    if let Some(meter) = &active.meter {
                        meter.hands_free();
                    }
                }
            }
            DictationAction::Release(code) => hotkey::release_modifier(code),
        }
    }

    /// Whether the hold's release is already waiting to be read.
    fn release_already_queued(&mut self) -> Option<Instant> {
        self.take_sent_commands();
        self.inbox.iter().find_map(|c| match c {
            Command::Key {
                event: ShortcutEvent::HoldDeactivated,
                at,
            } => Some(*at),
            _ => None,
        })
    }

    /// Stops recording: listening goes on for the release tail, then the words are finished and
    /// delivered. `at` is when the key went up, if a key stopped it; the tail and latency are
    /// timed from there, and chunks still waiting count as tail.
    fn stop(&mut self, active: &mut Recording, at: Option<Instant>) {
        if active.released.is_none() {
            let at = at.unwrap_or_else(Instant::now).min(Instant::now());
            active.released = Some((at, ReleaseTail::default()));
            active.key_up_target = Some(context::start_target());
            if let Some(live) = &active.live {
                live.stop();
            }
            if let Some(reading) = &mut active.reading {
                reading.release();
            }
        }
        self.shortcuts.stopped();
    }

    /// Throws a recording away: nothing is transcribed, pasted or kept.
    fn discard(&mut self, mut recording: Recording) {
        tracing::info!(
            held_s = recording.started.elapsed().as_secs_f64(),
            "recording discarded"
        );
        if let Some(capture) = recording.capture.take() {
            std::thread::spawn(move || capture.stop());
        }
        self.get_audio_ready();
        recording.meeting.end();
        overlay::dictation_over(&self.app);
        self.learning.set_busy(self.finishing > 0);
        self.shortcuts.stopped();
    }

    /// Checks what a dictation needs, starts the microphone, then loads the model if needed:
    /// speech during the load waits in the microphone's buffer (about 7 s), so nothing said
    /// after the key is lost, and the circle shows the voice from the start.
    fn begin(&mut self, mode: Mode, locked: bool) -> Option<Recording> {
        let settings = self.settings.get();
        let number = self.newest.begin();
        let app = utter_platform::context::front_app();
        // A cleanup helper that is not running loads while the user speaks; a running one is
        // warmed.
        self.cleanup.prewarm(&settings);
        let Some(chosen) = settings.model.as_deref().and_then(models::spec) else {
            let suggested = crate::suggest::suggestion(&self.app);
            self.problem_fixed_in(
                "Choose a speech model",
                &format!(
                    "{} Click to open Settings.",
                    crate::suggest::choose_text(&suggested)
                ),
                SPEECH_MODEL_PAGE,
            );
            return None;
        };
        let spec = self.dictation_model(chosen, &settings.language);
        if !models::is_installed(&self.models_dir, spec) {
            self.problem_fixed_in(
                "The speech model is not downloaded",
                "Click to download it in Settings.",
                SPEECH_MODEL_PAGE,
            );
            return None;
        }
        match permissions::status(PermissionKind::Microphone) {
            Permission::Granted | Permission::NotNeeded => {}
            Permission::NotDetermined => {
                permissions::request(PermissionKind::Microphone);
                self.problem("Allow the microphone", "Then hold the key again.");
                return None;
            }
            Permission::Denied => {
                self.problem(
                    "Microphone access is off",
                    "Turn it on for Utter on the page that opened.",
                );
                permissions::open_settings(PermissionKind::Microphone);
                return None;
            }
        }

        // At once, since a microphone can take a while to open; the sound says when it listens.
        let hands_free = mode == Mode::Toggle || locked;
        overlay::listening(&self.app, 0.0, hands_free);
        let opened = if cfg!(windows) {
            self.ready_mic.start(settings.microphone())
        } else {
            MicCapture::start(settings.microphone())
        };
        let (capture, chunks) = match opened {
            Ok(started) => started,
            Err(error) => {
                tracing::error!(%error, "microphone did not start");
                self.problem_fixed_in(
                    "The microphone did not start",
                    "Check it is connected, or pick another. Click to open Settings.",
                    MICROPHONE_PAGE,
                );
                return None;
            }
        };
        // Timed from the key, when a key started it; a queued start has none.
        let key_down_to_mic_ms = self.key_at.map(|at| at.elapsed().as_millis() as u64);
        // Only once the microphone is open, so the sound means it is listening.
        if settings.dictation_sounds {
            self.sounds.play(Sound::Start);
        }
        let limit = Duration::from_secs(
            u64::from(shortcut_session::recording_limit_minutes(
                settings.recording_limit_minutes,
            )) * 60,
        );
        let started = Instant::now();
        let meter = Meter::start(self.app.clone(), capture.level_tap(), hands_free);

        let loaded_now = self.loaded.as_ref().is_none_or(|l| l.id != spec.id);
        if loaded_now && let Err(error) = self.load(spec) {
            // The cause goes to the log; the notice says what to do. The microphone and the
            // meter stop as they are dropped here.
            tracing::warn!(%error, "speech model not loaded");
            self.get_audio_ready();
            self.problem_fixed_in(
                "The speech model could not be loaded",
                "Try it again, or pick another. Click to open Settings.",
                SPEECH_MODEL_PAGE,
            );
            return None;
        }
        let loaded = self.loaded.as_ref()?;

        tracing::info!(
            device = capture.device_name(),
            app = app.as_ref().and_then(|a| a.id.as_deref()),
            mode = ?mode,
            standing_in = capture.stands_in(),
            key_down_to_mic_ms,
            loaded_now,
            "dictation started"
        );
        let stood_in_for = match settings.microphone() {
            Microphone::Device(chosen) if capture.stands_in() => Some(chosen.to_owned()),
            _ => {
                lock(&self.stand_in).opened();
                None
            }
        };
        let ask: context::AskContext = {
            let (cleanup, at_key_down) = (self.cleanup.clone(), settings.clone());
            Box::new(move |app: &App, window: Option<&str>, _: &CursorContext| {
                if !Cleanup::asks_context(&at_key_down) {
                    return None;
                }
                cleanup.context_summary(
                    &at_key_down,
                    app.name.as_deref(),
                    app.id.as_deref(),
                    window.or(app.name.as_deref()),
                )
            })
        };
        let context = context::start_read(app.clone(), &settings, Some(ask));
        let mut ahead = Cleanup::is_set(&settings)
            .then(|| {
                let extras = cleanup::Extras {
                    snippet_markers: false,
                    vocabulary: export::vocabulary_terms(&self.dictionary.get().entries)
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                    category: style_resolution::category(
                        app.as_ref().and_then(|a| a.id.as_deref()),
                    ),
                    context_summary: String::new(),
                };
                let (cleanup, at_key_down) = (self.cleanup.clone(), settings.clone());
                CleanAhead::start(move |text| cleanup.run(&at_key_down, text, &extras))
            })
            .flatten();
        if let Some(thread) = ahead.as_mut().and_then(CleanAhead::take_thread) {
            self.turns.after(thread);
        }
        self.learning.set_busy(true);
        let device = capture.device_name().to_owned();
        let capture = Some(capture);
        let language = spoken_language(&settings).to_owned();
        let hotwords = loaded
            .recognizer
            .hotwords(&self.dictionary.hotword_terms(), asr::Reading::Dictation);
        Some(Recording {
            number,
            capture,
            meeting: crate::meeting::Dictating::start(&self.app),
            chunks,
            stream: loaded
                .recognizer
                .start(&language, asr::scripts_for(&language), &hotwords),
            reading: ReadAhead::start(
                Arc::clone(&loaded.recognizer),
                language.clone(),
                hotwords.clone(),
            ),
            live: LiveWords::start(
                self.app.clone(),
                Arc::clone(&loaded.recognizer),
                language,
                hotwords,
            ),
            started,
            audio_seconds: 0.0,
            levels: void_dictation::Levels::default(),
            meter: Some(meter),
            decode_time: Duration::ZERO,
            device,
            samples: Vec::new(),
            released: None,
            tail_done: false,
            app,
            context,
            context_now: None,
            key_up_target: None,
            mode,
            locked,
            limit,
            heard: StableTranscript::default(),
            partials: 0,
            first_partial: None,
            ahead,
            mic_failure: None,
            stood_in_for,
            settings,
        })
    }

    /// Loads `spec`'s model unless it is already loaded.
    fn load(&mut self, spec: &models::ModelSpec) -> Result<(), String> {
        if self.loaded.as_ref().is_some_and(|l| l.id == spec.id) {
            return Ok(());
        }
        let started = Instant::now();
        let dir = models::model_dir(&self.models_dir, spec);
        let got = self
            .speech
            .get(&dir, recognizer_threads(), asr::Read::of(spec));
        self.last_load = Some(Instant::now());
        match got {
            Ok(recognizer) => {
                tracing::info!(
                    model = spec.id,
                    ms = started.elapsed().as_millis() as u64,
                    "model loaded"
                );
                self.loaded = Some(LoadedModel {
                    id: spec.id.to_owned(),
                    recognizer,
                });
                Ok(())
            }
            Err(error) => {
                tracing::error!(%error, "model load failed");
                Err(error.to_string())
            }
        }
    }

    /// Runs a command that waited for no dictation to be in progress: a model change, Clean
    /// Again or Retry.
    fn handle_idle(&mut self, command: Command) {
        match command {
            Command::ModelChanged => self.model_changed(),
            Command::Redo {
                again,
                id,
                turns,
                reply,
            } => self.redo(again, id, turns, reply),
            Command::Key { .. }
            | Command::Escape
            | Command::Finish
            | Command::Throw
            | Command::RedoTurn(_)
            | Command::RedoTurnOver
            | Command::Finished => {}
        }
    }

    /// At launch, before any key is read: loads the dictation speech model, then starts the
    /// cleanup helper, so the first dictation waits for neither.
    fn warm_at_launch(&mut self) {
        self.get_audio_ready();
        let settings = self.settings.get();
        if let Some(spec) = self.wanted_model(&settings) {
            tracing::info!(model = spec.id, "speech model loading at launch");
            let _ = self.load(spec);
        }
        self.cleanup.prewarm(&settings);
    }

    /// On Windows, opens the microphone and the sound output for the next dictation, listening to
    /// nothing: each takes Windows up to a second or more, and an open one starts at once. Only
    /// once a dictation could start: a model is there and the microphone is allowed.
    fn get_audio_ready(&self) {
        let settings = self.settings.get();
        if !cfg!(windows)
            || self.wanted_model(&settings).is_none()
            || permissions::status(PermissionKind::Microphone) != Permission::Granted
        {
            return;
        }
        self.ready_mic.get_ready(settings.microphone());
        if settings.dictation_sounds {
            self.sounds.get_ready();
        }
    }

    /// Drops the loaded model unless it is still the one a dictation needs and still on disk,
    /// and loads the one it needs now, so the next dictation does not wait for the load.
    fn model_changed(&mut self) {
        self.get_audio_ready();
        self.unload_unless_chosen();
        if self.loaded.is_some() {
            return;
        }
        let settings = self.settings.get();
        if let Some(spec) = self.wanted_model(&settings) {
            tracing::info!(
                model = spec.id,
                "speech model loaded ahead of the next dictation"
            );
            let _ = self.load(spec);
        }
    }

    /// The model a dictation would use now, when one is chosen and downloaded.
    fn wanted_model(&self, settings: &Settings) -> Option<&'static models::ModelSpec> {
        let chosen = settings.model.as_deref().and_then(models::spec)?;
        let spec = self.dictation_model(chosen, &settings.language);
        models::is_installed(&self.models_dir, spec).then_some(spec)
    }

    /// Drops the loaded model unless it is still the chosen one and still on disk.
    fn unload_unless_chosen(&mut self) {
        let settings = self.settings.get();
        let chosen = settings.model.as_deref().and_then(models::spec);
        let keep = chosen.is_some_and(|chosen| {
            let spec = self.dictation_model(chosen, &settings.language);
            self.loaded.as_ref().is_some_and(|l| l.id == spec.id)
                && models::is_installed(&self.models_dir, spec)
        });
        if !keep {
            self.loaded = None;
        }
    }

    /// The model a dictation uses: [`models::for_dictation`]'s choice, except while a meeting
    /// holds the chosen model. Then dictation shares the meeting's copy instead of loading the
    /// English-only counterpart beside it, so only one model is in memory.
    fn dictation_model(
        &self,
        chosen: &'static models::ModelSpec,
        language: &str,
    ) -> &'static models::ModelSpec {
        model_for_dictation(&self.models_dir, chosen, language, || {
            let held = self
                .speech
                .held(&models::model_dir(&self.models_dir, chosen));
            let lent = lent_elsewhere(held.as_ref(), self.loaded.as_ref().map(|l| &l.recognizer));
            if lent {
                tracing::info!(
                    model = chosen.id,
                    "dictating with the model a meeting holds"
                );
            }
            lent
        })
    }

    /// Clean Again or Retry on History row `id`. Reads the row and picks a Retry's model here,
    /// then transcribes, cleans and updates the row on a thread of its own, which waits for its
    /// `turns` and sends the reply. A Retry's text is copied.
    fn redo(
        &mut self,
        again: Redo,
        id: String,
        turns: TurnsHandle,
        reply: Sender<Result<Option<String>, String>>,
    ) {
        let job = match self.prepare_redo(again, &id) {
            Ok(job) => job,
            Err(why) => {
                tracing::warn!(why, ?again, "History row not run again");
                let _ = reply.send(Err(why));
                return;
            }
        };
        let cleaner = self.cleaner();
        let spawned = std::thread::Builder::new()
            .name("utter-redo".into())
            .spawn(move || {
                let result = job.finish(&cleaner, &turns);
                if let Err(why) = &result {
                    tracing::warn!(why, ?again, "History row not run again");
                }
                let _ = reply.send(result);
            });
        if let Err(error) = spawned {
            tracing::error!(%error, "Clean Again or Retry not started");
        }
    }

    /// The row to run again and its words: the raw transcript for Clean Again, the recording
    /// for Retry. A Retry that cannot run is recorded as failed on the row.
    fn prepare_redo(&mut self, again: Redo, id: &str) -> Result<RedoJob, String> {
        let history = self
            .history
            .clone()
            .ok_or("Your dictations are unavailable.")?;
        let item = history
            .get(id)?
            .ok_or("This dictation is no longer kept.")?;
        // Older History may hold Rewrite or transform rows; only dictations are run again.
        if item.intent != Intent::Dictation {
            return Err("Only a dictation can be cleaned again or retried.".into());
        }
        let settings = self.settings.get();
        let words = match again {
            Redo::CleanAgain => {
                if item.raw_transcript.trim().is_empty() {
                    return Err("Nothing to clean: this dictation has no transcript.".into());
                }
                RedoWords::Heard(clean_again_words(&settings, &item))
            }
            // Without a recording the row is left as it was.
            Redo::Retry => match history.recording(&item.id)? {
                None => return Err("The recording is not kept.".into()),
                Some(recording) => match self.model_for_retry(&settings) {
                    Ok(model) => RedoWords::Again { recording, model },
                    Err(why) => {
                        history.record_retry_failed(id, &why)?;
                        return Err(why);
                    }
                },
            },
        };
        Ok(RedoJob {
            id: id.to_owned(),
            history,
            item,
            settings,
            words,
        })
    }

    /// A [`Cleaner`] for Clean Again and Retry's own thread.
    fn cleaner(&self) -> Cleaner {
        Cleaner {
            cleanup: self.cleanup.clone(),
            dictionary: Arc::clone(&self.dictionary),
            learning: Arc::clone(&self.learning),
        }
    }

    /// The model a Retry transcribes with: the dictation model ([`Self::dictation_model`]),
    /// loaded here if needed, so the next dictation finds it loaded.
    fn model_for_retry(&mut self, settings: &Settings) -> Result<LoadedModel, String> {
        let chosen = settings
            .model
            .as_deref()
            .and_then(models::spec)
            .ok_or_else(|| {
                let suggested = crate::suggest::suggestion(&self.app);
                format!(
                    "Choose a speech model in Settings. {}",
                    crate::suggest::choose_text(&suggested)
                )
            })?;
        let spec = self.dictation_model(chosen, &settings.language);
        if !models::is_installed(&self.models_dir, spec) {
            return Err("The speech model is not downloaded.".into());
        }
        self.load(spec)?;
        self.loaded
            .clone()
            .ok_or_else(|| "The speech model is not loaded.".into())
    }

    /// Feeds every chunk that has arrived to the model; returns true when the microphone has
    /// closed its channel.
    fn drain(&self, recording: &mut Recording) -> bool {
        let Some(loaded) = self.loaded.as_ref() else {
            return false;
        };
        recording.show_live_words();
        let mut decoded = false;
        let closed = loop {
            match recording.chunks.try_recv() {
                Ok(chunk) => decoded |= feed(&loaded.recognizer, recording, &chunk),
                Err(TryRecvError::Empty) => break false,
                Err(TryRecvError::Disconnected) => break true,
            }
        };
        if decoded {
            let partial = loaded.recognizer.partial(&recording.stream);
            self.heard_more(recording, &partial);
        }
        let read = recording.reading.as_mut().and_then(ReadAhead::newest);
        if let Some(text) = read.map(str::to_owned) {
            self.heard_more(recording, &text);
        }
        closed
    }

    /// The microphone stopped while the key was still held (a device unplugged, or switched to
    /// the call profile by another app): the dictation ends with what was heard, and the user
    /// is told.
    fn microphone_lost(&mut self, recording: &mut Recording) {
        let why = recording
            .capture
            .as_ref()
            .and_then(MicCapture::take_failure)
            .map_or_else(|| "the microphone stopped".to_owned(), |e| e.to_string());
        tracing::warn!(why, "microphone lost while dictating");
        recording.mic_failure = Some(why);
        self.stop(recording, None);
        // Nothing more will be heard: no tail to wait for.
        recording.tail_done = true;
    }

    /// Called when the model read more, with all the words so far: if they changed, the pieces they
    /// complete are sent to clean-ahead.
    fn heard_more(&self, recording: &mut Recording, partial: &str) {
        if recording.ahead.is_none() || !recording.heard.update(partial) {
            return;
        }
        recording.partials += 1;
        if recording.first_partial.is_none() {
            recording.first_partial = Some(recording.started.elapsed());
        }
        // The words of a field that is, or may be, a password field are not sent anywhere to be
        // cleaned while they are spoken.
        if recording.context_known() && !recording.is_not_for_a_password() {
            recording.ahead = None;
        }
        // Offer words only once the context read is known, so a password field's are never sent,
        // and once neither a redo nor the dictation before has the helper; the words held back are
        // offered with later ones.
        if recording.ahead.is_some()
            && recording.context_known()
            && self.turns.is_free()
            && self.finishing == 0
        {
            // Written as they will be at the end, or the piece would not be found there.
            let words = dictation_pieces::words(&written_forms::written(recording.heard.text()));
            if let Some(ahead) = recording.ahead.as_mut() {
                ahead.offer(&words);
            }
        }
    }

    /// Stops the microphone, hears what it still had, and hands the dictation to the [`Finisher`].
    fn hear_out(&mut self, mut recording: Recording) {
        let stopped = Instant::now();
        recording.meter = None;
        overlay::writing(&self.app);
        // The words shown are not what is typed.
        recording.live = None;
        let Some(loaded) = self.loaded.clone() else {
            overlay::dictation_over(&self.app);
            self.learning.set_busy(self.finishing > 0);
            return;
        };
        // `stop` blocks while the channel is full, so it runs on its own thread while this one
        // reads until the capture closes the channel.
        let stopping = recording
            .capture
            .take()
            .map(|capture| std::thread::spawn(move || capture.stop()));
        recording.meeting.end();
        while let Ok(chunk) = recording.chunks.recv() {
            feed(&loaded.recognizer, &mut recording, &chunk);
        }
        if let Some(stopping) = stopping
            && stopping.join().is_err()
        {
            tracing::warn!("the microphone did not stop cleanly");
        }
        self.get_audio_ready();
        // Only once the microphone is closed, so the dictation does not hear it.
        if recording.settings.dictation_sounds {
            self.sounds.play(Sound::Stop);
        }
        let ended = Ended {
            recording,
            loaded,
            redo: self.turns.running(),
            stopping: stopped.elapsed(),
        };
        if self.ended.send(ended).is_ok() {
            self.finishing += 1;
        } else {
            tracing::error!("the thread that writes dictations has stopped");
            self.learning.set_busy(false);
            self.problem("The dictation was lost", "Quit Utter and open it again.");
        }
    }

    /// Says in the banner that something went wrong.
    fn problem(&self, headline: &str, detail: &str) {
        show_notice(&self.app, headline, detail, None);
    }

    /// Says in the banner what went wrong; a click on it opens `page`, where it is fixed.
    fn problem_fixed_in(&self, headline: &str, detail: &str, page: &str) {
        show_notice(&self.app, headline, detail, Some(page));
    }

    /// Says in the banner something to know that needs nothing.
    fn news(&self, headline: &str, detail: &str) {
        show_notice(&self.app, headline, detail, None);
    }
}

impl Finisher {
    /// Finishes each dictation in the order they were spoken. One that panics is logged, and the
    /// next goes on.
    fn run(mut self, ended: &Receiver<Ended>, done: &Sender<Command>) {
        for dictation in ended {
            self.number = dictation.recording.number;
            let finished = catch_unwind(AssertUnwindSafe(|| self.finish(dictation)));
            if finished.is_err() {
                tracing::error!("a dictation was lost: writing it stopped unexpectedly");
                self.problem("The dictation was lost", "Say it again.");
            }
            if done.send(Command::Finished).is_err() {
                return;
            }
        }
    }

    /// Finishes transcription, decides whether it was speech, and hands speech on to
    /// [`Self::dictate`].
    fn finish(&self, ended: Ended) {
        let Ended {
            mut recording,
            loaded,
            redo,
            stopping,
        } = ended;
        let released = recording.released.map_or_else(Instant::now, |(at, _)| at);
        let held = released.duration_since(recording.started).as_secs_f64();
        // Read after the last chunks, which the tail also heard.
        let tail = recording.released.map(|(_, tail)| tail).unwrap_or_default();
        let ended_on_speech = recording.released.is_some() && tail.ended_on_speech();
        let decode_started = Instant::now();
        let read_ahead = recording.reading.take().and_then(ReadAhead::finish);
        let was_read_ahead = read_ahead.is_some();
        let heard = match read_ahead {
            Some(text) => asr::Heard { text, failed: None },
            None => loaded
                .recognizer
                .finish(recording.stream, &recording.samples, ended_on_speech),
        };
        let (raw, read_failure) = (heard.text, heard.failed);
        let transcription = stopping + decode_started.elapsed();
        let decode_time = recording.decode_time + decode_started.elapsed();

        let verdict = void_dictation::verdict(held, &recording.levels, &raw);
        let real_time_factor = decode_time.as_secs_f64() / recording.audio_seconds.max(0.001);
        tracing::info!(
            verdict = verdict.as_str(),
            full_scale_share = recording.levels.full_scale_share(),
            held_s = held,
            tail_s = tail.seconds(),
            ended_on_speech,
            was_read_ahead,
            read_ms = decode_started.elapsed().as_millis() as u64,
            audio_s = recording.audio_seconds,
            real_time_factor,
            chars = raw.chars().count(),
            read_failure,
            partials = recording.partials,
            first_partial_s = recording.first_partial.map(|d| d.as_secs_f64()),
            "dictation transcribed"
        );
        // Settings as they were at key down apply to the whole dictation.
        let settings = recording.settings.clone();
        let mic_failure = recording.mic_failure.take();
        // The speech model failed and gave no words, which is not silence: the recording is kept.
        let unread = read_failure
            .as_deref()
            .filter(|_| verdict == void_dictation::Verdict::NoWords);
        if verdict != void_dictation::Verdict::Speech && unread.is_none() {
            match &mic_failure {
                Some(why) => self.problem(
                    "The microphone stopped",
                    &format!("{}. Nothing was heard before it did.", capitalized(why)),
                ),
                None => {
                    // Nothing said is told until it is familiar; a microphone fault every time.
                    let told = verdict.microphone_at_fault()
                        || notices::claim(Notice::NothingHeard, 0.0)
                            .is_some_and(|known| known != Familiarity::Familiar);
                    if told && let Some(notice) = void_dictation::notice(verdict, &recording.device)
                    {
                        // A microphone to blame: a click picks another.
                        if verdict.microphone_at_fault() {
                            let detail = if verdict == void_dictation::Verdict::Drowned {
                                "Click to pick another in Settings.".to_owned()
                            } else {
                                format!("{} Click to open Settings.", notice.detail)
                            };
                            self.problem_fixed_in(&notice.title, &detail, MICROPHONE_PAGE);
                        } else {
                            self.problem(&notice.title, &notice.detail);
                        }
                    } else {
                        // Nothing to tell: the dictation is over, so no "taking longer" comes for
                        // words that never will.
                        self.over();
                    }
                }
            }
            return;
        }

        // Cleanup waits for the text around the cursor.
        let (context, key_up_target, context_summary) = settle_context(
            recording.context_now.take(),
            &recording.context,
            recording.key_up_target.take(),
        );
        let ahead = recording.ahead.take();
        let password = context::password(
            context.password,
            key_up_target.as_ref().and_then(|target| target.secure),
        )
        // macOS answers for an app that did not in time: a password field turns secure input on.
        .or_else(|| cfg!(target_os = "macos").then(utter_platform::context::secure_input));
        if let Some(why) = unread {
            self.keep_unread(
                &settings,
                &recording.samples,
                &Finished {
                    id: &crate::new_uuid(),
                    raw: "",
                    text: "",
                    cleanup: None,
                    transcription,
                    delivered: Delivered::default(),
                    app: recording.app.as_ref(),
                    context_ms: context.read_ms,
                    duration_ms: Some((recording.audio_seconds * 1000.0).round() as i64),
                    context_summary: &context_summary,
                    model: &loaded.id,
                    mic_failure: mic_failure.as_deref(),
                    read_failure: Some(why),
                },
                password != Some(false),
            );
            return;
        }
        let transcribed = Transcribed {
            id: crate::new_uuid(),
            raw: raw.clone(),
            transcription,
            released,
            app: recording.app.clone(),
            context_ms: context.read_ms,
            duration_ms: Some((recording.audio_seconds * 1000.0).round() as i64),
            context_summary,
            model: loaded.id,
            mic_failure,
            read_failure,
            stood_in: recording
                .stood_in_for
                .take()
                .map(|chosen| (recording.device.clone(), chosen)),
            password,
        };
        self.dictate(
            &settings,
            &transcribed,
            &context,
            key_up_target,
            &recording.samples,
            ahead,
            redo.as_ref(),
        );
    }

    /// Keeps a dictation the speech model failed on in History with its recording, so Retry can
    /// read it, and says so. One that is, or may be, a `password` is never kept.
    fn keep_unread(
        &self,
        settings: &Settings,
        samples: &[f32],
        finished: &Finished<'_>,
        password: bool,
    ) {
        if password {
            self.problem("The speech model failed", "Say it again.");
            return;
        }
        self.remember(settings, samples, finished);
        self.notice(
            "The speech model failed",
            "Your recording is kept. Click to retry it.",
            Some(HISTORY_PAGE),
        );
    }

    /// Delivers a transcribed dictation: spoken commands, then [`Cleaner::process`], then the
    /// paste, History, and the watch for a correction.
    #[allow(clippy::too_many_arguments)]
    fn dictate(
        &self,
        settings: &Settings,
        transcribed: &Transcribed,
        context: &ContextRead,
        key_up_target: Option<Target>,
        samples: &[f32],
        ahead: Option<CleanAhead>,
        redo: Option<&RunningTurn>,
    ) {
        let parsed =
            transcript_commands::parse(&transcribed.raw, settings.press_enter_command, None);
        // Words cut short, by the microphone or a failed read, are never sent with Return.
        let press_enter = parsed.should_press_enter_after_paste
            && transcribed.mic_failure.is_none()
            && transcribed.read_failure.is_none();
        // A redo begun before this dictation ends first, for as long as this one's own cleanup
        // may take.
        let waiting = Instant::now();
        let limit = cleanup_timeout::budget_for(&parsed.transcript);
        let held_up = redo
            .is_some_and(|redo| !redo.wait(Duration::from_secs_f64(limit)))
            .then(|| waiting.elapsed());
        if redo.is_some() {
            tracing::info!(
                ms = waiting.elapsed().as_millis() as u64,
                ended = held_up.is_none(),
                "waited for a redo"
            );
        }
        let processed = if transcribed.is_private() {
            // A password's words go as heard: no model or provider sees them.
            drop(ahead);
            tracing::info!(
                known = transcribed.password.is_some(),
                "dictated into a password field, or one that may be: not cleaned or kept"
            );
            Processed {
                text: parsed.transcript.trim().to_owned(),
                ..Processed::default()
            }
        } else {
            self.cleaner.process(
                settings,
                &parsed.transcript,
                transcribed.app.as_ref().and_then(|a| a.id.as_deref()),
                &transcribed.context_summary,
                &context.cursor,
                ahead,
                held_up,
            )
        };
        let delivered = self.deliver(
            settings,
            &processed.text,
            press_enter,
            transcribed.released,
            key_up_target,
            context,
            &transcribed.id,
        );
        // One banner shows at a time. Delivery's own notice (nowhere to put the
        // words, a failed paste, an app that did not answer, or the field not holding them) wins
        // over the others.
        let own_notice = delivered.failure.is_some()
            || delivered.left_on_clipboard
            || matches!(
                delivered.outcome,
                Some(DeliveryOutcome::Offered(_) | DeliveryOutcome::Mismatched)
            );
        if !own_notice && let Some(why) = &transcribed.mic_failure {
            let detail = if delivered.text.is_some() {
                "Only the words before it went in."
            } else {
                "Only the words before it were heard."
            };
            self.problem(
                "The microphone stopped",
                &format!("{}. {detail}", capitalized(why)),
            );
        } else if !own_notice && transcribed.password.is_none() {
            self.news(
                "Not cleaned or kept in History",
                "The app did not say whether this is a password field.",
            );
        } else if !own_notice && transcribed.read_failure.is_some() {
            self.notice(
                "Some words are missing",
                "The speech model failed on part of it. Click to retry it.",
                Some(HISTORY_PAGE),
            );
        } else if !own_notice
            && let Some((used, chosen)) = &transcribed.stood_in
            && lock(&self.stand_in).claim(chosen)
        {
            tracing::info!(chosen, used, "said that the built-in microphone stands in");
            let chosen = match audio::last_name(chosen) {
                Some(name) => format!("The microphone you chose, {name},"),
                None => "The microphone you chose".to_owned(),
            };
            self.news(
                &format!("Using {used}"),
                &format!("{chosen} is not connected. Utter goes back to it once it is."),
            );
        } else if !own_notice
            && let Some((_, engine)) = &processed.cleanup
            && let Some(notice) = cleanup_notice::notice(engine)
            && notices::claim(Notice::CleanupOutcome, notices::CLEANUP_QUIET_PERIOD).is_some()
        {
            self.news(&notice.title, &notice.detail);
        }
        self.remember_and_watch(
            settings,
            samples,
            transcribed,
            &processed.text,
            processed.cleanup,
            delivered,
        );
    }

    /// Records the dictation in History, then hands the pasted field to the correction watch.
    fn remember_and_watch(
        &self,
        settings: &Settings,
        samples: &[f32],
        transcribed: &Transcribed,
        text: &str,
        cleanup: Option<(u64, String)>,
        mut delivered: Delivered,
    ) {
        // The field in front at delivery can be a password field the earlier reads did not see.
        let refused = Some(DeliveryOutcome::Offered(OfferReason::PasswordField));
        if transcribed.is_private() || delivered.outcome == refused {
            return;
        }
        let pasted_into = delivered.pasted_into.take();
        let written = delivered.text.clone();
        let (recheck, pressed_return) = (delivered.recheck, delivered.pressed_return);
        // The app the words went into (a locked dictation may have switched apps since key
        // down); else the one in front at key down.
        let app = pasted_into
            .as_ref()
            .map(|target| &target.app)
            .or(transcribed.app.as_ref());
        self.remember(
            settings,
            samples,
            &Finished {
                id: &transcribed.id,
                raw: &transcribed.raw,
                text,
                cleanup,
                transcription: transcribed.transcription,
                delivered,
                app,
                context_ms: transcribed.context_ms,
                duration_ms: transcribed.duration_ms,
                context_summary: &transcribed.context_summary,
                model: &transcribed.model,
                mic_failure: transcribed.mic_failure.as_deref(),
                read_failure: transcribed.read_failure.as_deref(),
            },
        );
        let app = app.and_then(|a| a.id.clone());
        if let Some(written) = written {
            self.cleaner.learning.after_paste(Pasted {
                id: transcribed.id.clone(),
                written,
                target: pasted_into,
                app,
                recheck,
                sent_by_utter: pressed_return,
            });
        }
    }

    /// Delivers `text` as the delivery plan says. When the key-up field is still in front: joined
    /// to the text around the cursor, pasted, read back after [`READ_BACK_DELAY`], then Return
    /// if the dictation ended in "press enter". Otherwise offered on the clipboard with a notice.
    /// Logs the time from key up. While the key is held for the next dictation it waits, since the
    /// paste's own keys would reach the app, and the shortcut, together with the one held.
    #[allow(clippy::too_many_arguments)]
    fn deliver(
        &self,
        settings: &Settings,
        text: &str,
        press_enter: bool,
        released: Instant,
        key_up_target: Option<Target>,
        context: &ContextRead,
        id: &str,
    ) -> Delivered {
        self.over();
        if self.hold_key.load(Ordering::SeqCst) {
            tracing::info!("the paste waits for the key of the next dictation");
            while self.hold_key.load(Ordering::SeqCst) {
                std::thread::sleep(HOLD_KEY_POLL);
            }
        }
        // Utter's own window with the keyboard: no paste reaches it (the target check skips
        // Utter), so its page takes the words and puts them at its cursor. With no text field
        // there they are offered, as in any other app.
        if let Some(window) = crate::main_window::focused_own_window(&self.app) {
            let written = text.trim().to_owned();
            if written.is_empty() {
                return Delivered::default();
            }
            let placed = crate::typed::hand(&self.app, &window, id, &written);
            tracing::info!(
                window = window.label(),
                placed,
                id,
                "dictation handed to Utter's window"
            );
            if !placed {
                return self.offer(OfferReason::NoTarget, &written);
            }
            return Delivered {
                text: Some(written),
                outcome: Some(DeliveryOutcome::Unverified),
                ..Delivered::default()
            };
        }
        let started = Instant::now();
        let before = key_up_target.filter(Target::takes_text);
        let now = utter_platform::context::target(true);
        let now_target = now.as_ref().filter(|t| t.takes_text());
        let change = context::target_change(before.as_ref(), now_target);
        tracing::info!(
            key_up_role = before.as_ref().map(|t| t.kind.role.as_str()),
            key_up_why = before.as_ref().map(|t| t.kind.why),
            role = now.as_ref().map(|t| t.kind.role.as_str()),
            framework = now.as_ref().and_then(|t| t.kind.framework.as_deref()),
            why = now.as_ref().map(|t| t.kind.why),
            editable = ?now.as_ref().map(|t| t.editable),
            change = change.map(|c| c.as_str()),
            "delivery target"
        );
        // No paste goes out under secure input; the notice names the app holding it.
        let secure_input = if utter_platform::context::secure_input() {
            let holder = utter_platform::context::secure_input_holder();
            let target_pid = now
                .as_ref()
                .or(before.as_ref())
                .map(|t| i64::from(t.app.pid));
            let state = SecureInputState::resolve(
                true,
                holder.as_ref().map(|h| i64::from(h.pid)),
                holder.as_ref().and_then(|h| h.name.as_deref()),
                target_pid,
            );
            tracing::info!(state = state.key(), "secure input is on at delivery");
            state
        } else {
            SecureInputState::Off
        };
        let mut plan = dictation_delivery::plan(&dictation_delivery::DeliveryInputs {
            final_transcript: text,
            has_editable_target: now_target.is_some(),
            target_change: change,
            front_app_name: now.as_ref().and_then(|t| t.app.name.as_deref()),
            press_enter_requested: press_enter,
            hold_for_cleanup_outcome: false,
            secure_input,
        });
        // An app running as administrator drops the keys Utter sends (Windows' UIPI), so the
        // words are offered instead of lost.
        if matches!(plan.target, Some(Destination::Cursor))
            && utter_platform::context::front_window_elevated()
        {
            tracing::info!("the app in front runs as administrator; the words are offered");
            plan.target = Some(Destination::Offer(OfferReason::Elevated {
                app_name: now.as_ref().and_then(|t| t.app.name.clone()),
            }));
            plan.press_enter = false;
        }
        // Windows has no secure input to keep a paste out of a password field, so the words are
        // offered instead; on macOS secure input already blocks the paste.
        let password_field = context.cursor.is_secure_field
            || now
                .as_ref()
                .or(before.as_ref())
                .is_some_and(|t| t.secure == Some(true));
        if cfg!(windows) && password_field && matches!(plan.target, Some(Destination::Cursor)) {
            tracing::info!("a password field is in front; the words are offered");
            plan.target = Some(Destination::Offer(OfferReason::PasswordField));
            plan.press_enter = false;
        }
        match plan.target {
            None => {
                if plan.press_enter {
                    return_pressed();
                }
                Delivered::default()
            }
            Some(Destination::Offer(reason)) => self.offer(reason, text),
            Some(Destination::Cursor) => {
                let reading = settings.context_awareness;
                let cursor = now_target.map_or_else(
                    || context.cursor.clone(),
                    |target| context::cursor_now(context, target, reading),
                );
                let written =
                    dictation_delivery::text_to_write(&context::joined(text, &cursor, reading));
                let pasted = match delivery::paste(&written) {
                    Ok(pasted) => pasted,
                    Err(error) => {
                        tracing::error!(%error, "paste failed");
                        self.problem(
                            "The text could not be pasted",
                            &failed_paste_detail(&error, text),
                        );
                        return Delivered {
                            failure: Some(error.to_string()),
                            ..Delivered::default()
                        };
                    }
                };
                let took = started.elapsed();
                let target = now.filter(Target::takes_text);
                std::thread::sleep(READ_BACK_DELAY);
                let outcome = match &target {
                    // A terminal's text is its whole screen: a read cannot say whether the words
                    // went in, so it is not taken as a sign they did not.
                    Some(target) if delivery_target::is_terminal(target.app.id.as_deref()) => {
                        DeliveryOutcome::Unverified
                    }
                    Some(target) => context::read_back(target, &written, "first"),
                    None => DeliveryOutcome::Unverified,
                };
                // The field was read and does not hold the words: they stay on the clipboard.
                if outcome == DeliveryOutcome::Mismatched && delivery::keep_pasted() {
                    tracing::info!("the field does not hold the words; they stay on the clipboard");
                    self.news(
                        "The words may not have gone in",
                        "They are on the clipboard.",
                    );
                }
                // An app too busy to say what has its focus may take the paste after the old
                // clipboard is back, or have no field for it: the words stay on the clipboard.
                let silent = target.as_ref().filter(|t| !t.answered);
                let mut left_on_clipboard = false;
                if outcome == DeliveryOutcome::Unverified
                    && let Some(target) = silent
                    && delivery::keep_pasted()
                {
                    left_on_clipboard = true;
                    tracing::info!("the app did not answer; the words stay on the clipboard");
                    let app = target.app.name.as_deref().unwrap_or("The app");
                    self.news(
                        &format!("{app} is slow to answer"),
                        "If the words did not go in, they are on the clipboard.",
                    );
                }
                // Return sends what the field holds, so not when the words are not in it.
                let mismatched = outcome == DeliveryOutcome::Mismatched;
                if plan.press_enter && mismatched {
                    tracing::info!("the field does not hold the words; Return is not pressed");
                }
                let pressed_return = plan.press_enter && !mismatched && return_pressed();
                // The words appear at the paste chord; the read-back and any Return come later.
                tracing::info!(
                    key_up_to_chord_ms =
                        pasted.sent.saturating_duration_since(released).as_millis() as u64,
                    key_up_to_paste_ms = released.elapsed().as_millis() as u64,
                    id,
                    "dictation delivered"
                );
                Delivered {
                    left_on_clipboard,
                    recheck: outcome != DeliveryOutcome::Landed && !pressed_return,
                    text: Some(written),
                    took: Some(took),
                    failure: None,
                    outcome: Some(outcome),
                    pasted_into: target,
                    pressed_return,
                }
            }
        }
    }

    /// Leaves `text` on the clipboard instead of pasting it, and says why, unless there was no
    /// text field.
    fn offer(&self, reason: OfferReason, text: &str) -> Delivered {
        let outcome = DeliveryOutcome::Offered(reason.clone());
        tracing::info!(outcome = %outcome.serialized(), "words offered, not pasted");
        match delivery::copy(text) {
            Ok(()) if !reason.noticed() => {}
            Ok(()) => self.news(&reason.title(), "The words are on the clipboard."),
            Err(error) => {
                tracing::error!(%error, "the offered words could not be copied");
                self.problem(&reason.title(), "The words could not be copied.");
            }
        }
        Delivered {
            outcome: Some(outcome),
            ..Delivered::default()
        }
    }

    /// Records the dictation and its audio in History, then applies the retention setting.
    fn remember(&self, settings: &Settings, samples: &[f32], finished: &Finished<'_>) {
        let Some(history) = self.history.as_ref() else {
            return;
        };
        let failure = finished
            .delivered
            .failure
            .as_ref()
            .map(|error| format!("Error: The text could not be pasted: {error}"))
            .or_else(|| {
                finished
                    .mic_failure
                    .map(|why| format!("Error: {}", capitalized(why)))
            })
            .or_else(|| {
                finished
                    .read_failure
                    .map(|why| format!("Error: The speech model failed: {why}"))
            });
        if retention::is_discardable(finished.raw, finished.text, failure.is_some()) {
            return;
        }
        let language = language_tag::resolve(None, Some(spoken_language(settings)), finished.raw);
        let millis = |d: Duration| d.as_millis() as i64;
        let item = Item {
            id: finished.id.to_owned(),
            recorded_ms: history::now_ms(),
            raw_transcript: finished.raw.to_owned(),
            cleaned_text: finished.text.to_owned(),
            delivered_text: finished.delivered.text.clone(),
            failure_reason: failure,
            transcription_ms: Some(millis(finished.transcription)),
            transcription_engine: Some(engine_label::local_model(finished.model)),
            cleanup_ms: finished.cleanup.as_ref().map(|(ms, _)| *ms as i64),
            cleanup_engine: Some(
                finished
                    .cleanup
                    .as_ref()
                    .map_or_else(|| engine_label::NONE.to_owned(), |(_, e)| e.clone()),
            ),
            delivery_ms: finished.delivered.took.map(millis),
            language: language.as_ref().map(|l| l.code.clone()),
            language_source: language.map(|l| l.source.as_str().to_owned()),
            app: finished.app.and_then(|a| a.name.clone()),
            bundle_id: finished.app.and_then(|a| a.id.clone()),
            context_ms: finished.context_ms,
            delivery_outcome: finished
                .delivered
                .outcome
                .as_ref()
                .map(DeliveryOutcome::serialized),
            intent: Intent::Dictation,
            duration_ms: finished.duration_ms,
            context_summary: Some(finished.context_summary.to_owned()).filter(|s| !s.is_empty()),
            ..Item::default()
        };
        let recording = (!samples.is_empty()).then_some(samples);
        if let Err(error) = history.record(item, recording) {
            tracing::warn!(%error, "dictation not recorded in History");
            return;
        }
        if let Some(retention) = self.settings.retention_to_apply()
            && let Err(error) = history.sweep(retention.into(), history::now_ms())
        {
            tracing::warn!(%error, "History sweep failed");
        }
    }

    /// Nothing more shows for this dictation; the circle may already be the next one's.
    fn over(&self) {
        self.newest
            .if_newest(self.number, || overlay::dictation_over(&self.app));
    }

    /// Ends what this dictation shows and says something in the banner; with `opens`, a click on it
    /// opens that page of the window.
    fn notice(&self, headline: &str, detail: &str, opens: Option<&str>) {
        self.over();
        say(&self.app, headline, detail, opens);
    }

    /// Says in the banner that something went wrong.
    fn problem(&self, headline: &str, detail: &str) {
        self.notice(headline, detail, None);
    }

    /// Says in the banner what went wrong; a click on it opens `page`, where it is fixed.
    fn problem_fixed_in(&self, headline: &str, detail: &str, page: &str) {
        self.notice(headline, detail, Some(page));
    }

    /// Says in the banner something to know that needs nothing.
    fn news(&self, headline: &str, detail: &str) {
        self.notice(headline, detail, None);
    }
}

/// Transcribes a kept recording again with `model`, boosting `terms`. Returns the words without a
/// spoken "press enter" (Return is never pressed on a Retry).
fn transcribe_again(
    settings: &Settings,
    recording: &Path,
    model: &LoadedModel,
    terms: &[String],
) -> Result<String, String> {
    let samples = history::read_wav(recording)?;
    let recognizer = &model.recognizer;
    let language = spoken_language(settings);
    let mut stream = recognizer.start(
        language,
        asr::scripts_for(language),
        &recognizer.hotwords(terms, asr::Reading::Dictation),
    );
    for chunk in samples.chunks(RETRY_CHUNK) {
        recognizer.accept(&mut stream, chunk);
    }
    let heard = recognizer.finish(stream, &samples, false);
    // A read that failed on part of it would replace the words kept with fewer.
    if let Some(why) = heard.failed {
        return Err(format!("The speech model failed: {why}"));
    }
    let raw = heard.text;
    let parsed = transcript_commands::parse(&raw, settings.press_enter_command, None);
    let transcript = parsed.transcript.trim().to_owned();
    if transcript.is_empty() {
        return Err("Nothing was heard in the recording.".into());
    }
    tracing::info!(
        chars = transcript.chars().count(),
        model = model.id,
        "recording transcribed again"
    );
    Ok(transcript)
}

/// The words Clean Again cleans: the raw transcript without a spoken "press enter", as the
/// dictation cleaned them.
fn clean_again_words(settings: &Settings, item: &Item) -> String {
    transcript_commands::parse(
        item.raw_transcript.trim(),
        settings.press_enter_command,
        None,
    )
    .transcript
    .trim()
    .to_owned()
}

/// The model a dictation uses under `root`: [`models::for_dictation`]'s choice, but `chosen`
/// itself instead of its English-only counterpart when `lent` says a meeting holds `chosen`.
fn model_for_dictation(
    root: &Path,
    chosen: &'static models::ModelSpec,
    language: &str,
    lent: impl FnOnce() -> bool,
) -> &'static models::ModelSpec {
    let spec = models::for_dictation(root, chosen, language);
    if spec.id != chosen.id && lent() {
        chosen
    } else {
        spec
    }
}

/// Whether `held`, the shared copy of a model, is held by something other than dictation (whose
/// copy is `ours`): it has more references than this check's and dictation's.
fn lent_elsewhere<T>(held: Option<&Arc<T>>, ours: Option<&Arc<T>>) -> bool {
    held.is_some_and(|held| {
        let mine = ours.is_some_and(|ours| Arc::ptr_eq(ours, held));
        Arc::strong_count(held) > 1 + usize::from(mine)
    })
}

/// The language a dictation is transcribed in: English with an English-only model, else the
/// Settings choice.
fn spoken_language(settings: &Settings) -> &str {
    match settings.model.as_deref().and_then(models::spec) {
        Some(spec) => spec.language(&settings.language),
        None => &settings.language,
    }
}

/// Presses Return after a paste ("press enter"); returns whether it was sent.
fn return_pressed() -> bool {
    match delivery::press_return() {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "Return was not pressed");
            false
        }
    }
}

/// The notice detail for a failed paste. Without Accessibility access nothing was written, so
/// `text` goes on the clipboard instead; after other failures it is already there.
fn failed_paste_detail(error: &delivery::DeliveryError, text: &str) -> String {
    if !matches!(error, delivery::DeliveryError::AccessibilityNotGranted) {
        return error.to_string();
    }
    match delivery::copy(text) {
        Ok(()) => format!("{error}. The words are on the clipboard."),
        Err(copy_error) => {
            tracing::error!(%copy_error, "the words could not be copied either");
            error.to_string()
        }
    }
}

/// `text` with its first letter in capitals, for an error's words at the start of a sentence.
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// Ends what the dictation shows and says something in the banner; with `opens`, a click on it
/// opens that page of the window.
fn show_notice(app: &AppHandle, headline: &str, detail: &str, opens: Option<&str>) {
    overlay::dictation_over(app);
    say(app, headline, detail, opens);
}

/// Says something in the banner; with `opens`, a click on it opens that page of the window.
fn say(app: &AppHandle, headline: &str, detail: &str, opens: Option<&str>) {
    banner::show(
        app,
        banner::Words {
            headline: headline.to_owned(),
            detail: detail.to_owned(),
            opens: opens.map(str::to_owned),
        },
    );
}

/// The context read (`arrived` already, or from `context`), the key-up target and Cursor
/// Context's summary, waiting up to [`CONTEXT_WAIT`] for each still running.
fn settle_context(
    arrived: Option<ContextRead>,
    context: &Receiver<ContextRead>,
    key_up_target: Option<Receiver<Option<Target>>>,
) -> (ContextRead, Option<Target>, String) {
    let deadline = Instant::now() + CONTEXT_WAIT;
    let mut context =
        arrived.unwrap_or_else(|| context.recv_timeout(CONTEXT_WAIT).unwrap_or_default());
    let target = key_up_target
        .and_then(|pending| pending.recv_timeout(CONTEXT_WAIT).ok())
        .flatten();
    // Cursor Context's summary, within the same wait as the context read.
    let summary = context
        .summary
        .take()
        .and_then(|pending| {
            pending
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .ok()
        })
        .unwrap_or_default();
    (context, target, summary)
}

/// Feeds one chunk to the model, timing it and keeping its level for the speech verdict and
/// the release tail; returns true when the model decoded more.
fn feed(recognizer: &asr::Recognizer, recording: &mut Recording, chunk: &AudioChunk) -> bool {
    let started = Instant::now();
    let decoded = recognizer.accept(&mut recording.stream, &chunk.samples);
    recording.decode_time += started.elapsed();
    if let Some(live) = &recording.live {
        live.hear(&chunk.samples);
    }
    if let Some(reading) = &mut recording.reading {
        reading.hear(&chunk.samples, chunk.level);
    }
    recording.audio_seconds += chunk.samples.len() as f64 / f64::from(audio::SAMPLE_RATE);
    recording.samples.extend_from_slice(&chunk.samples);
    let seconds = chunk.samples.len() as f64 / f64::from(audio::SAMPLE_RATE);
    if let Some((_, tail)) = recording.released.as_mut()
        && tail.heard(seconds, chunk.level, recording.levels.peak_rms())
    {
        recording.tail_done = true;
    }
    recording.levels.heard(seconds, chunk.level);
    decoded
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    /// A models folder holding the English model as installed, removed when dropped.
    struct Models(PathBuf);

    impl Models {
        fn with_english() -> Self {
            let root = std::env::temp_dir().join(format!("utter-dictation-{}", crate::new_uuid()));
            let english = models::spec("nemotron-en-1120ms").unwrap();
            let dir = models::model_dir(&root, english);
            std::fs::create_dir_all(&dir).unwrap();
            for file in [
                "encoder.int8.onnx",
                "decoder.int8.onnx",
                "joiner.int8.onnx",
                "tokens.txt",
            ] {
                std::fs::write(dir.join(file), "").unwrap();
            }
            std::fs::write(dir.join("utter-x-package.sha256"), english.sha256).unwrap();
            Self(root)
        }
    }

    impl Drop for Models {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// English dictation uses the English-only model, Retry included, unless a meeting holds the
    /// chosen model: then it shares that copy and no second model is loaded.
    #[test]
    fn english_only_reads_with_the_english_model_unless_a_meeting_lends_the_chosen() {
        let models = Models::with_english();
        let chosen = models::spec("nemotron-3.5-1120ms").unwrap();
        assert!(models::is_installed(
            &models.0,
            models::spec("nemotron-en-1120ms").unwrap()
        ));
        let english = model_for_dictation(&models.0, chosen, "en", || false);
        assert_eq!(english.id, "nemotron-en-1120ms");
        assert_eq!(
            model_for_dictation(&models.0, chosen, "en", || true).id,
            chosen.id
        );
        // Auto-detect never asks whether the chosen model is lent.
        let detect = model_for_dictation(&models.0, chosen, "auto", || unreachable!());
        assert_eq!(detect.id, chosen.id);
    }

    /// Only a holder besides dictation counts as a meeting lending the model.
    #[test]
    fn a_model_is_lent_only_when_another_part_holds_it() {
        let model = Arc::new(());
        assert!(!lent_elsewhere::<()>(None, None));
        let held = Arc::clone(&model);
        // Dictation's own copy alone: held here and by this check.
        assert!(!lent_elsewhere(Some(&held), Some(&model)));
        let meeting = Arc::clone(&model);
        assert!(lent_elsewhere(Some(&held), Some(&model)));
        drop(model);
        // Held by the meeting, not by dictation.
        assert!(lent_elsewhere(Some(&held), None));
        drop(meeting);
        assert!(!lent_elsewhere(Some(&held), None));
    }

    /// Clean Again cleans a dictation's words without its spoken "press enter", as the dictation
    /// did.
    #[test]
    fn clean_again_leaves_out_press_enter() {
        let settings = Settings {
            press_enter_command: true,
            ..Settings::default()
        };
        let dictated = Item {
            raw_transcript: "see you at noon press enter".into(),
            intent: Intent::Dictation,
            ..Item::default()
        };
        assert_eq!(clean_again_words(&settings, &dictated), "see you at noon");
    }

    /// A Clean Again that cleanup did not clean (off, or the helper still loading) keeps the
    /// row's cleaned text and says why; one that cleaned writes the new text.
    #[test]
    fn clean_again_that_did_not_clean_keeps_the_row() {
        let dir = std::env::temp_dir().join(format!("utter-clean-again-{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let history = Arc::new(History::open(&dir).unwrap());
        let item = Item {
            id: "row".into(),
            raw_transcript: "um see you at noon".into(),
            cleaned_text: "See you at noon.".into(),
            intent: Intent::Dictation,
            ..Item::default()
        };
        history.record(item.clone(), None).unwrap();
        let job = RedoJob {
            id: item.id.clone(),
            history: Arc::clone(&history),
            item,
            settings: Settings::default(),
            words: RedoWords::Heard("um see you at noon".into()),
        };
        let cleaned = |text: &str, not_cleaned: Option<&str>| CleanedAgain {
            again: history::Recleaned {
                text: text.into(),
                cleanup_engine: engine_label::NONE.to_owned(),
                cleanup_ms: Some(5),
                failure: None,
            },
            not_cleaned: not_cleaned.map(str::to_owned),
        };
        let failed = job.keep(
            "um see you at noon",
            None,
            Duration::ZERO,
            cleaned("um see you at noon", Some("the helper is still loading")),
        );
        assert_eq!(
            failed,
            Err(
                "Not cleaned again (the helper is still loading); the dictation keeps its text."
                    .into()
            )
        );
        assert_eq!(
            history.get("row").unwrap().unwrap().cleaned_text,
            "See you at noon."
        );
        let done = job.keep(
            "um see you at noon",
            None,
            Duration::ZERO,
            cleaned("See you at noon!", None),
        );
        assert_eq!(done, Ok(None));
        assert_eq!(
            history.get("row").unwrap().unwrap().cleaned_text,
            "See you at noon!"
        );
        drop(job);
        drop(history);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An English-only model transcribes English whatever `language` says.
    #[test]
    fn an_english_model_is_read_in_english() {
        let settings = Settings {
            model: Some("nemotron-en-1120ms".into()),
            language: "auto".into(),
            ..Settings::default()
        };
        assert_eq!(spoken_language(&settings), "en");
        let detect = Settings {
            model: Some("nemotron-3.5-1120ms".into()),
            language: "auto".into(),
            ..Settings::default()
        };
        assert_eq!(spoken_language(&detect), "auto");
    }

    /// A redo's side of the turns, and the dictation thread's.
    fn turns() -> (TurnsHandle, Receiver<Command>, RedoTurns) {
        let (commands, received) = channel();
        (TurnsHandle(commands), received, RedoTurns::default())
    }

    /// Takes the next command as the dictation thread does.
    fn take(received: &Receiver<Command>, turns: &mut RedoTurns) {
        match received.recv().unwrap() {
            Command::RedoTurn(request) => turns.waiting.push_back(request),
            Command::RedoTurnOver => {}
            other => panic!("unexpected {other:?}"),
        }
    }

    /// A redo that asks during a dictation waits for it, and a dictation begun during the redo's
    /// turn waits for that to end.
    #[test]
    fn a_redo_and_a_dictation_never_overlap() {
        let (handle, received, mut turns) = turns();
        let (began, begun) = channel();
        let (end, may_end) = channel::<()>();
        let redo = std::thread::spawn(move || {
            let _turn = handle.wait().unwrap();
            began.send(()).unwrap();
            may_end.recv().unwrap();
        });
        // Asked during a dictation: not given until the thread is between dictations.
        take(&received, &mut turns);
        assert!(begun.recv_timeout(Duration::from_millis(50)).is_err());
        assert!(turns.is_free());
        turns.give_next();
        begun.recv().unwrap();
        // A dictation begun now gives up on its cleanup rather than run beside the redo.
        assert!(!turns.is_free());
        let running = turns.running().unwrap();
        assert!(!running.wait(Duration::from_millis(20)));
        end.send(()).unwrap();
        assert!(running.wait(Duration::from_secs(5)));
        assert!(turns.is_free());
        redo.join().unwrap();
        take(&received, &mut turns);
    }

    /// A dictation still being written leaves the circle alone once the next has begun.
    #[test]
    fn only_the_newest_dictation_ends_the_circle() {
        let newest = Newest::default();
        let (first, mut ended) = (newest.begin(), Vec::new());
        newest.if_newest(first, || ended.push(first));
        let second = newest.begin();
        newest.if_newest(first, || ended.push(first));
        newest.if_newest(second, || ended.push(second));
        assert_eq!(ended, [first, second]);
    }

    /// Redos have their turns one at a time, in the order they asked; one that is gone is
    /// passed over, and one that panics ends its turn.
    #[test]
    fn redos_take_turns() {
        let (handle, received, mut turns) = turns();
        let (granted, _) = channel();
        let (_held, ended) = channel();
        turns.waiting.push_back(TurnRequest { granted, ended });
        let (began, begun) = channel();
        let (end, may_end) = channel::<()>();
        let first = {
            let (handle, began) = (handle.clone(), began.clone());
            std::thread::spawn(move || {
                let _turn = handle.wait().unwrap();
                began.send(1).unwrap();
                may_end.recv().unwrap();
                panic!("the redo stopped");
            })
        };
        take(&received, &mut turns);
        let second = std::thread::spawn(move || {
            let _turn = handle.wait().unwrap();
            began.send(2).unwrap();
        });
        take(&received, &mut turns);
        turns.give_next();
        assert_eq!(begun.recv().unwrap(), 1);
        turns.give_next();
        assert!(begun.recv_timeout(Duration::from_millis(50)).is_err());
        end.send(()).unwrap();
        assert!(first.join().is_err());
        take(&received, &mut turns);
        turns.give_next();
        assert_eq!(begun.recv().unwrap(), 2);
        second.join().unwrap();
    }

    /// A piece still being cleaned for a dictation thrown away ends before the redo begins.
    #[test]
    fn a_redo_waits_for_a_piece_still_being_cleaned() {
        let (handle, received, mut turns) = turns();
        let (end, may_end) = channel::<()>();
        turns.after(std::thread::spawn(move || may_end.recv().unwrap()));
        let (began, begun) = channel();
        let redo = std::thread::spawn(move || {
            let _turn = handle.wait().unwrap();
            began.send(()).unwrap();
        });
        take(&received, &mut turns);
        turns.give_next();
        assert!(begun.recv_timeout(Duration::from_millis(50)).is_err());
        end.send(()).unwrap();
        begun.recv().unwrap();
        redo.join().unwrap();
    }

    /// A redo still waiting when the dictation thread stops is told so.
    #[test]
    fn a_waiting_redo_ends_with_the_dictation_thread() {
        let (handle, received, mut turns) = turns();
        let redo = std::thread::spawn(move || handle.wait().err());
        take(&received, &mut turns);
        drop(turns);
        assert_eq!(
            redo.join().unwrap().as_deref(),
            Some("The dictation thread has stopped.")
        );
    }

    #[test]
    fn an_error_starts_a_sentence_in_capitals() {
        assert_eq!(
            capitalized("the microphone stopped"),
            "The microphone stopped"
        );
        assert_eq!(capitalized(""), "");
    }

    /// A read already in is used; the key-up target and Cursor Context's answer are waited for
    /// within the one wait.
    #[test]
    fn settle_context_takes_what_arrives_in_time() {
        let (_, context) = channel::<ContextRead>();
        let (target_in, target) = channel();
        drop(target_in);
        let (summary_in, summary) = channel();
        let arrived = ContextRead {
            read_ms: Some(12),
            summary: Some(summary),
            ..ContextRead::default()
        };
        let answer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            summary_in.send("Writing to Sam.".to_owned()).unwrap();
        });
        let (read, key_up, said) = settle_context(Some(arrived), &context, Some(target));
        answer.join().unwrap();
        assert_eq!(read.read_ms, Some(12));
        assert!(key_up.is_none());
        assert_eq!(said, "Writing to Sam.");
    }

    /// A read that never comes is given up after the wait, not waited for longer.
    #[test]
    fn settle_context_gives_up_after_the_wait() {
        let (_context_in, context) = channel::<ContextRead>();
        let started = Instant::now();
        let (read, key_up, said) = settle_context(None, &context, None);
        assert!(started.elapsed() < CONTEXT_WAIT + Duration::from_millis(500));
        assert_eq!(read.read_ms, None);
        assert!(key_up.is_none());
        assert!(said.is_empty());
    }
}
