//! Speech recognition through our patched sherpa-onnx build: dictation streams, a meeting's live
//! and after-call reads, and the cache that lets them share one loaded model. Nemotron streams;
//! Cohere Transcribe and TinyASR read a whole piece at a time ([`whole`]); all answer the same
//! calls.

mod tiny;
mod whole;

use std::collections::VecDeque;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use sherpa_onnx::{OnlineRecognizer, OnlineRecognizerConfig, OnlineStream};
pub use utter_core::dictionary::hotwords::Reading;
use utter_core::dictionary::hotwords::{self, Tokens};
use utter_core::meetings::script;
use utter_core::meetings::speech::SpeechChunks;

pub use tiny::TINY_FILES;

use crate::vad::{SileroStream, SileroVad};

/// Why a speech model could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum AsrError {
    #[error("the model could not be loaded from {0}")]
    Load(String),
}

/// The rate every sample fed to a stream is at.
const SAMPLE_RATE: i32 = 16_000;
/// Half a second of silence fed before the first sample: a stream that opens on speech loses
/// its first word and can misjudge the language.
static LEAD_IN: [f32; 8_000] = [0.0; 8_000];

/// Silent chunks a live stream holds back while it skips silence, given to the model before
/// the next speech: 2 s, so the model hears a pause as a pause. With 512 ms, the speech before
/// a skip ran on into the next and the far side of a 10-minute call read worse (28.7% words
/// wrong against 27.6%); with 2 s it read better (23.7%), and 4 s gave no more.
const QUIET_KEPT: usize = 8;

/// ONNX Runtime's session settings for the speech model, which sherpa-onnx reads from the file
/// named in its provider string: idle threads wait for work instead of spinning, so a meeting
/// read live a chunk at a time does not keep cores busy between chunks.
const SESSION_SETTINGS: &str = "SessionConfig.session.intra_op.allow_spinning=0\n\
                                SessionConfig.session.inter_op.allow_spinning=0\n";
/// How far the blank token may lead the best word before a stream's first word and still lose,
/// in the second read kept beside a dictation while it has no words. Needs our sherpa-onnx
/// build.
pub const FIRST_WORD_ALLOWANCE: f32 = 4.0;
/// The language setting for Hindi, English or both, as it is heard.
const DETECT: &str = "auto";
/// The second read's language and scripts: a lone word Detect reads as nothing ("Okay") is read
/// as English, in plain Latin letters.
const SECOND_READ: (&str, &str) = ("en", "latin");
/// How much audio the English read of a Detect dictation takes for each sample that comes in,
/// until it has caught up: enough to catch up as the person speaks, little enough that the
/// reads together keep up with speech.
const CATCH_UP: usize = 2;
/// How far an English word start may trail a Devanagari one and still begin the word, in Detect:
/// English said with an Indian accent comes out in Devanagari without it. Needs our
/// sherpa-onnx build.
pub const ENGLISH_WORD_MARGIN: f32 = 2.0;

/// How far the blank token may lead the best word before a meeting read's first word and still
/// lose, so a turn cut to start on speech keeps its first word. The live view sets it only while
/// Silero hears its side speak, as over room noise it makes up words such as "Yeah" and "Zero".
/// Needs our sherpa-onnx build.
pub const MEETING_FIRST_TOKEN_BLANK_PENALTY: f32 = 4.0;

/// The scripts a dictation in `language` may be written in, as the `scripts` stream option
/// takes them: Detect (`auto`) means Hindi and English. Empty for any script.
pub fn scripts_for(language: &str) -> &'static str {
    match language {
        "auto" => "latin,devanagari",
        "en" => "latin",
        _ => "",
    }
}

/// What each token of a hotword adds to its score in greedy search when it continues the
/// hotword. Needs our sherpa-onnx build.
pub const HOTWORD_SCORE: f32 = 2.0;

/// Seconds of silence that end a meeting's live line with no words yet (sherpa-onnx's default).
/// The line-end rules are set on every recognizer but only change `is_endpoint`, which only the
/// live meeting reader calls.
const LINE_END_SILENCE: f32 = 2.4;
/// Seconds of silence that end a live line that has words.
const LINE_END_AFTER_WORDS: f32 = 1.2;
/// Seconds after which a live line ends regardless: a backstop, as the live reader ends a long
/// line itself at a pause between words, well before this.
pub const LINE_LONGEST: f32 = 60.0;

/// What a dictation's audio was read as.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Heard {
    pub text: String,
    /// Why the model failed on the audio or a piece of it, so words are missing from `text`;
    /// `None` when all of it was read, words or not.
    pub failed: Option<String>,
}

/// How a model reads: streaming, in the chunk it was exported with, or a whole piece at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Read {
    Streaming {
        chunk_ms: u32,
    },
    Whole,
    /// Whole, by TinyASR's helper program.
    WholeTiny,
}

impl std::str::FromStr for Read {
    type Err = String;

    /// `whole`, `tinyasr`, or a streaming chunk in milliseconds (`1120`), as the speech tools
    /// take it.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "whole" {
            return Ok(Self::Whole);
        }
        if s == "tinyasr" {
            return Ok(Self::WholeTiny);
        }
        s.parse()
            .map(|chunk_ms| Self::Streaming { chunk_ms })
            .map_err(|_| format!("\"{s}\" is not a chunk in ms, \"whole\" or \"tinyasr\""))
    }
}

impl Read {
    /// How `spec`'s model reads.
    pub fn of(spec: &crate::models::ModelSpec) -> Self {
        if spec.is_tiny() {
            Self::WholeTiny
        } else if spec.reads_whole() {
            Self::Whole
        } else {
            Self::Streaming {
                chunk_ms: spec.chunk_ms,
            }
        }
    }
}

/// A loaded model. `Sync`: each thread decodes its own streams with it at the same time, as
/// dictation and a meeting's live words do through [`Shared`].
pub struct Recognizer {
    engine: Engine,
    model_dir: PathBuf,
}

enum Engine {
    Streaming(Streaming),
    Whole(whole::Whole),
}

/// The words of a dictation while it is spoken ([`Recognizer::live_words`]), until dropped.
pub struct LiveWords<'a>(&'a tiny::Tiny);

impl LiveWords<'_> {
    /// Hears the next `samples`, 16 kHz mono: all the words so far, the newest of which may still
    /// change.
    pub fn hear(&self, samples: &[f32]) -> Result<String, String> {
        self.0.hear_live(samples)
    }
}

impl fmt::Debug for LiveWords<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveWords").finish_non_exhaustive()
    }
}

impl Drop for LiveWords<'_> {
    fn drop(&mut self) {
        self.0.end_live();
    }
}

/// A streaming model (Nemotron).
struct Streaming {
    // sherpa-onnx's own `Send` and `Sync` impls cover the native handle.
    inner: OnlineRecognizer,
    /// The model's tokens, which hotwords are written in.
    tokens: Tokens,
    /// Silence fed after the last sample so the final chunk is decoded: one whole chunk, as a
    /// shorter tail can cut the last word. Fed twice after audio that ends on talking.
    tail: Vec<f32>,
}

/// The words a stream listens for, as its model takes them ([`Recognizer::hotwords`]); the
/// default has none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hotwords(String);

impl Hotwords {
    /// No hotwords.
    pub fn none() -> Self {
        Self::default()
    }
}

/// One side of a meeting read live: a line ends at a pause, and its text comes then (a whole
/// reader) or grows as audio goes in (a streaming one).
pub struct LiveStream(LiveKind);

enum LiveKind {
    Streaming(OnlineLive),
    Whole(whole::WholeLive),
}

/// One side of a meeting read live by a streaming model: its text grows as audio goes in, and
/// sherpa-onnx ends a line at a pause.
struct OnlineLive {
    inner: OnlineStream,
    /// Samples fed since the stream opened, the lead-in left out.
    fed: u64,
    /// Samples given to the model since the stream opened, the lead-in left out: `fed` less
    /// the silence skipped.
    given: u64,
    /// Where silence was skipped: from each count of samples given, how many had been skipped
    /// in all, in order.
    skips: Vec<(u64, u64)>,
    /// Silent chunks held back while silence is skipped, the newest last.
    quiet: VecDeque<Vec<f32>>,
    /// Speech detection that turns the first-word allowance on while the side speaks; without
    /// it the allowance stays on.
    speech: Option<LiveSpeech>,
}

/// Silero over one live side, and whether the first-word allowance is on now.
struct LiveSpeech {
    vad: SileroStream,
    chunks: SpeechChunks,
    allowed: bool,
}

/// A finished live line: its text, and seconds into the audio fed where its first word starts.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveLine {
    pub text: String,
    /// Seconds into the audio fed, the lead-in left out.
    pub at: f64,
    /// When its last word starts, in the same seconds; `at` or later.
    pub end: f64,
    /// Its words, each timed by its first token in the same seconds, whose texts joined by
    /// spaces are `text`; empty when the reader gives no word times.
    pub words: Vec<LiveWord>,
}

/// One word of a [`LiveLine`].
#[derive(Debug, Clone, PartialEq)]
pub struct LiveWord {
    pub text: String,
    /// Seconds into the audio fed, the lead-in left out.
    pub at: f64,
}

/// One dictation's audio going through the model: decoded as it comes (streaming), or kept and
/// read when it ends (whole).
pub struct Stream(StreamKind);

enum StreamKind {
    Streaming(OnlineDictation),
    /// The language the audio is read in and the words listened for.
    Whole(String, Hotwords),
}

/// One dictation's audio going through a streaming model.
struct OnlineDictation {
    inner: OnlineStream,
    /// The same audio read as English with [`FIRST_WORD_ALLOWANCE`], dropped once `inner` has a
    /// word; a dictation `inner` reads as nothing takes its text, which rescues a lone short
    /// word such as "Okay".
    second: Option<OnlineStream>,
    /// In Detect, until `inner` has a Hindi word: what reading the dictation again as English
    /// takes.
    english: Option<EnglishRead>,
}

/// A Detect dictation read again as English, for when Detect writes its English in Devanagari
/// ([`script::english_in_devanagari`]), as a meeting's script stage does for a turn. The read
/// starts while the person still speaks, so little of it is left when the key comes up.
struct EnglishRead {
    /// The dictation's audio so far.
    samples: Vec<f32>,
    /// How many of `samples` `stream` was given.
    given: usize,
    /// The English read, once Detect's words call for it.
    stream: Option<OnlineStream>,
    hotwords: Hotwords,
}

impl EnglishRead {
    /// Gives the stream, when there is one, its next samples, `most` at the most.
    fn give(&mut self, most: usize) {
        if let Some(stream) = &self.stream {
            let end = self.samples.len().min(self.given.saturating_add(most));
            stream.accept_waveform(SAMPLE_RATE, &self.samples[self.given..end]);
            self.given = end;
        }
    }
}

impl fmt::Debug for Recognizer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Recognizer")
            .field("model_dir", &self.model_dir)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for LiveStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            LiveKind::Streaming(live) => f
                .debug_struct("LiveStream")
                .field("fed", &live.fed)
                .field("speech_detection", &live.speech.is_some())
                .finish_non_exhaustive(),
            LiveKind::Whole(_) => f.debug_struct("LiveStream").finish_non_exhaustive(),
        }
    }
}

impl OnlineLive {
    /// One chunk Silero has scored. While the side is silent and no line is being read
    /// (`line_empty`), it is held back and, past [`QUIET_KEPT`] chunks, skipped: the model
    /// decodes nothing for a muted mic or a quiet far side. Otherwise the chunks held go in
    /// first, then this one.
    fn take_chunk(&mut self, speaking: bool, chunk: Vec<f32>, line_empty: bool) {
        self.fed += chunk.len() as u64;
        if !speaking && line_empty {
            self.quiet.push_back(chunk);
            if self.quiet.len() > QUIET_KEPT
                && let Some(gone) = self.quiet.pop_front()
            {
                let gone = gone.len() as u64;
                match self.skips.last_mut() {
                    Some((at, skipped)) if *at == self.given => *skipped += gone,
                    last => {
                        let before = last.map_or(0, |(_, skipped)| *skipped);
                        self.skips.push((self.given, before + gone));
                    }
                }
            }
            return;
        }
        while let Some(held) = self.quiet.pop_front() {
            self.give(false, &held);
        }
        self.give(speaking, &chunk);
    }

    /// Gives one chunk to the model, the first-word allowance set for it first.
    fn give(&mut self, speaking: bool, chunk: &[f32]) {
        if let Some(speech) = self.speech.as_mut()
            && speech.allowed != speaking
        {
            speech.allowed = speaking;
            let penalty = if speaking {
                MEETING_FIRST_TOKEN_BLANK_PENALTY
            } else {
                0.0
            };
            self.inner
                .set_option("first_token_blank_penalty", &penalty.to_string());
        }
        self.inner.accept_waveform(SAMPLE_RATE, chunk);
        self.given += chunk.len() as u64;
    }
}

/// Samples skipped before the `given`-th sample the model was given, by `skips` (see
/// [`OnlineLive`]).
fn skipped_before(skips: &[(u64, u64)], given: u64) -> u64 {
    skips
        .iter()
        .take_while(|(at, _)| *at <= given)
        .last()
        .map_or(0, |(_, skipped)| *skipped)
}

impl fmt::Debug for Stream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stream").finish_non_exhaustive()
    }
}

impl Recognizer {
    /// Loads the model unpacked in `model_dir`, which reads as `read` says
    /// ([`Read::of`]), using `threads` CPU threads. Logs sherpa-onnx's and ONNX Runtime's
    /// versions.
    pub fn load(model_dir: &Path, threads: u32, read: Read) -> Result<Self, AsrError> {
        tracing::info!(
            sherpa_onnx = sherpa_onnx::version(),
            sherpa_onnx_git = sherpa_onnx::git_sha1(),
            onnxruntime = sherpa_onnx::onnxruntime_version(),
            "speech runtime"
        );
        let engine = match read {
            Read::Streaming { chunk_ms } => {
                Engine::Streaming(Streaming::load(model_dir, threads, chunk_ms)?)
            }
            Read::Whole => Engine::Whole(whole::Whole::load(model_dir, threads)?),
            Read::WholeTiny => Engine::Whole(whole::Whole::load_tiny(model_dir, threads)?),
        };
        Ok(Self {
            engine,
            model_dir: model_dir.to_path_buf(),
        })
    }

    /// `terms` written in this model's tokens, for a stream that reads `reading` to listen for;
    /// a term the tokens cannot write, or too short to boost, is left out. Of the whole readers
    /// TinyASR takes them as they are and Cohere takes none.
    pub fn hotwords(&self, terms: &[String], reading: Reading) -> Hotwords {
        match &self.engine {
            Engine::Streaming(s) => s.hotwords(terms, reading),
            Engine::Whole(w) => w.hotwords(terms),
        }
    }

    /// A new dictation stream; `language` is a model language code or `auto`, `scripts` what the
    /// text may be written in ([`scripts_for`]; empty for any), listening for `hotwords`. A whole
    /// reader is given the audio at [`Self::finish`].
    pub fn start(&self, language: &str, scripts: &str, hotwords: &Hotwords) -> Stream {
        match &self.engine {
            Engine::Streaming(s) => {
                Stream(StreamKind::Streaming(s.start(language, scripts, hotwords)))
            }
            Engine::Whole(_) => Stream(StreamKind::Whole(language.to_owned(), hotwords.clone())),
        }
    }

    /// Feeds 16 kHz mono samples and decodes what is ready; true when a chunk was decoded, so
    /// the partial may have changed (never for a whole reader, which reads at the end).
    pub fn accept(&self, stream: &mut Stream, samples: &[f32]) -> bool {
        match (&self.engine, &mut stream.0) {
            (Engine::Streaming(s), StreamKind::Streaming(d)) => s.accept(d, samples),
            _ => false,
        }
    }

    /// The text so far; empty from a whole reader until the end.
    pub fn partial(&self, stream: &Stream) -> String {
        match (&self.engine, &stream.0) {
            (Engine::Streaming(s), StreamKind::Streaming(d)) => s.text(&d.inner),
            _ => String::new(),
        }
    }

    /// Ends the stream and returns the whole text of `audio`, every sample it was fed: a streaming model decodes its silent tail
    /// (twice for audio that `ended_on_speech`), and a dictation it read as nothing, or in
    /// Detect as English in Devanagari, takes the text of a read as English; a whole reader
    /// reads `audio`, which can fail.
    pub fn finish(&self, stream: Stream, audio: &[f32], ended_on_speech: bool) -> Heard {
        match (&self.engine, stream.0) {
            (Engine::Streaming(s), StreamKind::Streaming(d)) => Heard {
                text: s.finish(d, ended_on_speech),
                failed: None,
            },
            (Engine::Whole(w), StreamKind::Whole(language, hotwords)) => {
                w.read(audio, &language, &hotwords, whole::Purpose::Dictation)
            }
            _ => Heard::default(),
        }
    }

    /// Whether a dictation may be read in stretches while it is spoken ([`Self::read_stretch`]): with
    /// TinyASR, which reads one in a small part of its length.
    pub fn reads_ahead(&self) -> bool {
        matches!(&self.engine, Engine::Whole(whole) if whole.tiny().is_some())
    }

    /// One stretch of a dictation still being spoken, read as [`Self::finish`] reads the whole; empty
    /// from a streaming model.
    pub fn read_stretch(&self, samples: &[f32], language: &str, hotwords: &Hotwords) -> Heard {
        match &self.engine {
            Engine::Streaming(_) => Heard::default(),
            Engine::Whole(w) => w.read(samples, language, hotwords, whole::Purpose::Stretch),
        }
    }

    /// Begins giving the words of a dictation in `language` while it is spoken, to show and not to
    /// type; `None` from a model that has none to show. One at a time.
    pub fn live_words(
        &self,
        language: &str,
        hotwords: &Hotwords,
    ) -> Result<Option<LiveWords<'_>>, String> {
        let Engine::Whole(whole) = &self.engine else {
            return Ok(None);
        };
        let Some(tiny) = whole.tiny() else {
            return Ok(None);
        };
        let begun = tiny.begin_live(language, &hotwords.0)?;
        Ok(begun.then_some(LiveWords(tiny)))
    }

    /// One piece of a recorded meeting read whole, for the after-call transcript: Detect's
    /// language and scripts, the meeting's first-token blank penalty, no second read, and the
    /// silent tail twice for a streaming model; Detect for a whole reader too. Listening for
    /// `hotwords`.
    pub fn read_meeting_piece(&self, samples: &[f32], hotwords: &Hotwords) -> String {
        match &self.engine {
            Engine::Streaming(s) => s.read_meeting_piece(samples, hotwords),
            Engine::Whole(w) => {
                w.read(samples, DETECT, hotwords, whole::Purpose::MeetingPiece)
                    .text
            }
        }
    }

    /// One piece of a recorded meeting read again as English, for the meeting's script stage
    /// (which an English-only model never runs).
    pub fn read_meeting_piece_in_english(&self, samples: &[f32], hotwords: &Hotwords) -> String {
        match &self.engine {
            Engine::Streaming(s) => s.read_meeting_piece_in_english(samples, hotwords),
            Engine::Whole(w) => {
                w.read(
                    samples,
                    SECOND_READ.0,
                    hotwords,
                    whole::Purpose::MeetingPiece,
                )
                .text
            }
        }
    }

    /// A stream for one side of a meeting read live, listening for `hotwords`. With `vad`, a
    /// streaming model's first-word allowance is on only while Silero hears the side speak, and
    /// a whole reader's lines end at the side's pauses.
    pub fn start_live(&self, vad: Option<SileroVad>, hotwords: &Hotwords) -> LiveStream {
        match &self.engine {
            Engine::Streaming(s) => LiveStream(LiveKind::Streaming(s.start_live(vad, hotwords))),
            Engine::Whole(_) => LiveStream(LiveKind::Whole(whole::WholeLive::new(vad))),
        }
    }

    /// Feeds 16 kHz mono samples to a live stream; [`Self::read_live`] reads them.
    pub fn feed_live(&self, stream: &mut LiveStream, samples: &[f32]) {
        match (&self.engine, &mut stream.0) {
            (Engine::Streaming(s), LiveKind::Streaming(live)) => s.feed_live(live, samples),
            (_, LiveKind::Whole(live)) => live.feed(samples),
            (Engine::Whole(_), LiveKind::Streaming(_)) => {}
        }
    }

    /// Feeds the audio a live stream holds for speech detection (under 256 ms), as before a gap
    /// or at the end.
    pub fn flush_live(&self, stream: &mut LiveStream) {
        match (&self.engine, &mut stream.0) {
            (Engine::Streaming(s), LiveKind::Streaming(live)) => s.flush_live(live),
            (_, LiveKind::Whole(live)) => live.flush(),
            (Engine::Whole(_), LiveKind::Streaming(_)) => {}
        }
    }

    /// Ends a live stream's audio, so its last words are read.
    pub fn end_live(&self, stream: &mut LiveStream) {
        match (&self.engine, &mut stream.0) {
            (Engine::Streaming(s), LiveKind::Streaming(live)) => s.end_live(live),
            (_, LiveKind::Whole(live)) => live.end(),
            (Engine::Whole(_), LiveKind::Streaming(_)) => {}
        }
    }

    /// Reads what is ready in `streams` and calls `line` with a stream's index and each line
    /// that ended; a line with no words is not given. True when anything was read, so the text
    /// may have changed.
    pub fn read_live(
        &self,
        streams: &mut [&mut LiveStream],
        line: &mut dyn FnMut(usize, LiveLine),
    ) -> bool {
        match &self.engine {
            Engine::Streaming(s) => {
                let mut index = Vec::new();
                let mut online: Vec<&mut OnlineLive> = Vec::new();
                for (i, stream) in streams.iter_mut().enumerate() {
                    if let LiveKind::Streaming(live) = &mut stream.0 {
                        index.push(i);
                        online.push(live);
                    }
                }
                s.read_live(&mut online, &mut |i, ended| line(index[i], ended))
            }
            Engine::Whole(w) => {
                let mut read = false;
                for (i, stream) in streams.iter_mut().enumerate() {
                    if let LiveKind::Whole(live) = &mut stream.0
                        && live.has_ended()
                    {
                        read = true;
                        for ended in live.read_ended(w) {
                            line(i, ended);
                        }
                    }
                }
                read
            }
        }
    }

    /// Ends the live stream's line where it is: the next words start a new one.
    pub fn reset_live(&self, stream: &mut LiveStream) {
        match (&self.engine, &mut stream.0) {
            (Engine::Streaming(s), LiveKind::Streaming(live)) => s.inner.reset(&live.inner),
            (_, LiveKind::Whole(live)) => live.reset(),
            (Engine::Whole(_), LiveKind::Streaming(_)) => {}
        }
    }

    /// The live stream's line so far, without its time; empty from a whole reader, whose lines
    /// come whole.
    pub fn live_text(&self, stream: &LiveStream) -> String {
        match (&self.engine, &stream.0) {
            (Engine::Streaming(s), LiveKind::Streaming(live)) => s.text(&live.inner),
            _ => String::new(),
        }
    }

    /// The line so far, timed by its first word: seconds into the audio fed; `None` while it
    /// has no words. A whole reader reads the line being heard now.
    pub fn live_line(&self, stream: &LiveStream) -> Option<LiveLine> {
        match (&self.engine, &stream.0) {
            (Engine::Streaming(s), LiveKind::Streaming(live)) => s.live_line(live),
            (Engine::Whole(w), LiveKind::Whole(live)) => live.current(w),
            _ => None,
        }
    }

    /// A finished live line's audio, starting `from` seconds into its live stream, read again
    /// as English, as the after-call transcript reads a turn written in the wrong alphabet
    /// ([`Self::read_meeting_piece_in_english`]): its words timed in the live stream's seconds.
    /// `None` from a whole reader, whose lines are each in their own script already.
    pub fn live_line_in_english(
        &self,
        samples: &[f32],
        from: f64,
        hotwords: &Hotwords,
    ) -> Option<LiveLine> {
        match &self.engine {
            Engine::Streaming(s) => s.live_line_in_english(samples, from, hotwords),
            Engine::Whole(_) => None,
        }
    }
}

/// The words of a line from its tokens and their start times: a word starts at a token that
/// begins with "▁" (or a space). Empty when the tokens and times don't match in count, or the
/// words joined by spaces aren't `text` with its spaces made single, so a line is never cut
/// into words that differ from it.
fn words_of(tokens: &[String], starts: &[f32], text: &str) -> Vec<(String, f32)> {
    if tokens.len() != starts.len() {
        return Vec::new();
    }
    let mut words: Vec<(String, f32)> = Vec::new();
    for (token, &start) in tokens.iter().zip(starts) {
        let piece = token.replace('\u{2581}', " ");
        match words.last_mut() {
            Some((word, _)) if !piece.starts_with(' ') => word.push_str(&piece),
            _ => {
                let piece = piece.trim_start();
                if piece.is_empty() && words.is_empty() {
                    continue;
                }
                words.push((piece.to_owned(), start));
            }
        }
    }
    words.retain(|(word, _)| !word.trim().is_empty());
    for (word, _) in &mut words {
        *word = word.trim().to_owned();
    }
    let joined = words
        .iter()
        .map(|(w, _)| w.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let single = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined == single { words } else { Vec::new() }
}

impl Streaming {
    /// Loads Nemotron from `model_dir`; `chunk_ms` is the chunk it was exported with
    /// ([`crate::models::ModelSpec::chunk_ms`]).
    fn load(model_dir: &Path, threads: u32, chunk_ms: u32) -> Result<Self, AsrError> {
        let fail = |why: &str| AsrError::Load(format!("{} ({why})", model_dir.display()));
        let encoder = model_file(model_dir, "encoder").ok_or_else(|| fail("no encoder*.onnx"))?;
        let decoder = model_file(model_dir, "decoder").ok_or_else(|| fail("no decoder*.onnx"))?;
        let joiner = model_file(model_dir, "joiner").ok_or_else(|| fail("no joiner*.onnx"))?;
        let tokens = model_dir.join("tokens.txt");
        let token_list = fs::read_to_string(&tokens).map_err(|_| fail("no tokens.txt"))?;
        // ONNX Runtime throws a C++ exception on a corrupt file, which aborts the process, so
        // only a folder unpacked from a package whose SHA-256 matched is loaded.
        if !model_dir.join(crate::models::PACKAGE_HASH_FILE).is_file() {
            return Err(fail("not unpacked from a checked download"));
        }
        let path = |p: &Path| {
            p.to_str()
                .map(str::to_owned)
                .ok_or_else(|| fail("the path is not valid UTF-8"))
        };

        let session_settings = SessionSettings::write()?;
        let mut config = OnlineRecognizerConfig::default();
        config.model_config.transducer.encoder = Some(path(&encoder)?);
        config.model_config.transducer.decoder = Some(path(&decoder)?);
        config.model_config.transducer.joiner = Some(path(&joiner)?);
        config.model_config.tokens = Some(path(&tokens)?);
        config.model_config.num_threads = i32::try_from(threads.max(1)).unwrap_or(i32::MAX);
        config.model_config.provider = Some(format!("cpu:{}", path(&session_settings.0)?));
        config.decoding_method = Some("greedy_search".into());
        // Hotwords come per stream already in the model's tokens, and greedy search scores them
        // with our sherpa-onnx build.
        config.model_config.modeling_unit = Some("tokens".into());
        config.hotwords_score = HOTWORD_SCORE;
        // A meeting's live lines come from sherpa's line ends; dictation never asks for them.
        config.enable_endpoint = true;
        config.rule1_min_trailing_silence = LINE_END_SILENCE;
        config.rule2_min_trailing_silence = LINE_END_AFTER_WORDS;
        config.rule3_min_utterance_length = LINE_LONGEST;
        // `feat_config.feature_dim` stays at its default: sherpa takes Nemotron's 128 from the
        // model's metadata.

        let started = std::time::Instant::now();
        let inner = match OnlineRecognizer::create(&config) {
            Some(inner) => inner,
            None => {
                // sherpa gives no reason; a second try with `debug` prints it to stderr.
                config.model_config.debug = true;
                drop(OnlineRecognizer::create(&config));
                return Err(fail(
                    "sherpa-onnx refused the model; its reason is on stderr",
                ));
            }
        };
        tracing::info!(
            model = %model_dir.display(),
            threads,
            seconds = started.elapsed().as_secs_f64(),
            "speech model loaded"
        );
        Ok(Self {
            inner,
            tokens: Tokens::parse(&token_list),
            tail: vec![0.0; (SAMPLE_RATE as usize) * chunk_ms as usize / 1000],
        })
    }

    /// `terms` written in this model's tokens, for a stream that reads `reading` to listen for;
    /// a term the tokens cannot write, or too short to boost, is left out.
    fn hotwords(&self, terms: &[String], reading: Reading) -> Hotwords {
        Hotwords(hotwords::hotwords_text(&self.tokens, reading, terms))
    }

    /// A new stream; `language` is a model language code or `auto`, `scripts` what the text may
    /// be written in ([`scripts_for`]; empty for any), listening for `hotwords`. Needs our
    /// sherpa-onnx build.
    fn start(&self, language: &str, scripts: &str, hotwords: &Hotwords) -> OnlineDictation {
        // sherpa's `set_option` panics on an interior NUL, which neither holds.
        let without_nul = |s: &str| s.chars().filter(|&c| c != '\0').collect::<String>();
        let (language, scripts) = (without_nul(language), without_nul(scripts));
        let inner = self.open(&language, &scripts, 0.0, hotwords);
        if language == "auto" {
            inner.set_option("english_word_margin", &ENGLISH_WORD_MARGIN.to_string());
        }
        OnlineDictation {
            inner,
            second: Some(self.open(SECOND_READ.0, SECOND_READ.1, FIRST_WORD_ALLOWANCE, hotwords)),
            english: (language == "auto").then(|| EnglishRead {
                samples: Vec::new(),
                given: 0,
                stream: None,
                hotwords: hotwords.clone(),
            }),
        }
    }

    /// A native stream with its options and hotwords, the lead-in fed.
    fn open(
        &self,
        language: &str,
        scripts: &str,
        first_word_allowance: f32,
        hotwords: &Hotwords,
    ) -> OnlineStream {
        // `hotwords_text` leaves out a term with a NUL, which sherpa's binding panics on.
        let inner = if hotwords.0.is_empty() {
            self.inner.create_stream()
        } else {
            self.inner.create_stream_with_hotwords(&hotwords.0)
        };
        inner.set_option("language", language);
        if !scripts.is_empty() {
            inner.set_option("scripts", scripts);
        }
        if first_word_allowance > 0.0 {
            inner.set_option(
                "first_token_blank_penalty",
                &first_word_allowance.to_string(),
            );
        }
        inner.accept_waveform(SAMPLE_RATE, &LEAD_IN);
        inner
    }

    /// Feeds 16 kHz mono samples and decodes what is ready; true when a chunk was decoded, so
    /// the partial may have changed.
    fn accept(&self, stream: &mut OnlineDictation, samples: &[f32]) -> bool {
        stream.inner.accept_waveform(SAMPLE_RATE, samples);
        if let Some(second) = &stream.second {
            second.accept_waveform(SAMPLE_RATE, samples);
        }
        let decoded = {
            let streams: Vec<&OnlineStream> = std::iter::once(&stream.inner)
                .chain(&stream.second)
                .collect();
            self.decode_ready(&streams)
        };
        if decoded {
            let text = self.text(&stream.inner);
            if !text.is_empty() {
                stream.second = None;
            }
            self.judge_script(stream, &text);
        }
        if let Some(english) = &mut stream.english {
            english.samples.extend_from_slice(samples);
            english.give(samples.len() * CATCH_UP);
            if let Some(reading) = &english.stream {
                self.decode_ready(&[reading]);
            }
        }
        decoded
    }

    /// Starts a Detect dictation's English read once its words so far, `text`, are English in
    /// Devanagari, and drops it once they have a Hindi word. The last word is left out, as more
    /// of it may come.
    fn judge_script(&self, stream: &mut OnlineDictation, text: &str) {
        let Some(english) = &mut stream.english else {
            return;
        };
        let Some((whole_words, _)) = text.rsplit_once(char::is_whitespace) else {
            return;
        };
        if script::has_hindi(whole_words) {
            stream.english = None;
        } else if english.stream.is_none() && script::english_in_devanagari(whole_words) {
            english.stream = Some(self.open(SECOND_READ.0, SECOND_READ.1, 0.0, &english.hotwords));
        }
    }

    /// Ends the stream (a silent tail, then a flush) and returns the whole text; audio that
    /// `ended_on_speech` gets twice the tail, so a word cut off at the end is still read. A
    /// dictation read as nothing takes the second read's text, and one read in Detect as English
    /// in Devanagari its English read's, when that has words.
    fn finish(&self, stream: OnlineDictation, ended_on_speech: bool) -> String {
        let end = |streams: &[&OnlineStream]| {
            for inner in streams {
                inner.accept_waveform(SAMPLE_RATE, &self.tail);
                if ended_on_speech {
                    inner.accept_waveform(SAMPLE_RATE, &self.tail);
                }
                inner.input_finished();
            }
            self.decode_ready(streams);
        };
        let streams: Vec<&OnlineStream> = std::iter::once(&stream.inner)
            .chain(&stream.second)
            .collect();
        end(&streams);
        let text = self.text(&stream.inner);
        if text.is_empty() {
            let Some(second) = &stream.second else {
                return text;
            };
            let text = self.text(second);
            tracing::info!(found = !text.is_empty(), "empty read, second read used");
            return text;
        }
        let Some(mut english) = stream.english else {
            return text;
        };
        if !script::english_in_devanagari(&text) {
            return text;
        }
        let left = english.samples.len() - english.given;
        if english.stream.is_none() {
            english.stream = Some(self.open(SECOND_READ.0, SECOND_READ.1, 0.0, &english.hotwords));
        }
        english.give(usize::MAX);
        let Some(reading) = &english.stream else {
            return text;
        };
        end(&[reading]);
        let again = self.text(reading);
        tracing::info!(
            found = !again.is_empty(),
            left_s = left as f64 / f64::from(SAMPLE_RATE),
            "English in Devanagari, read again as English"
        );
        if again.is_empty() { text } else { again }
    }

    /// One piece of a recorded meeting read whole, for the after-call transcript: Detect's
    /// language and scripts, the meeting's first-token blank penalty, no second read, and the
    /// silent tail twice, as a piece may end on talking; listening for `hotwords`.
    fn read_meeting_piece(&self, samples: &[f32], hotwords: &Hotwords) -> String {
        let inner = self.open(
            "auto",
            scripts_for("auto"),
            MEETING_FIRST_TOKEN_BLANK_PENALTY,
            hotwords,
        );
        inner.set_option("english_word_margin", &ENGLISH_WORD_MARGIN.to_string());
        self.read_whole(&inner, samples)
    }

    /// One piece of a recorded meeting read again as English, for the meeting's script stage:
    /// the second read's language and scripts, the meeting's first-token blank penalty, and the
    /// silent tail twice; listening for `hotwords`.
    fn read_meeting_piece_in_english(&self, samples: &[f32], hotwords: &Hotwords) -> String {
        let inner = self.open(
            SECOND_READ.0,
            SECOND_READ.1,
            MEETING_FIRST_TOKEN_BLANK_PENALTY,
            hotwords,
        );
        self.read_whole(&inner, samples)
    }

    /// The text of `samples` read to the end on a new stream: the silent tail twice, then a
    /// flush.
    fn read_whole(&self, inner: &OnlineStream, samples: &[f32]) -> String {
        inner.accept_waveform(SAMPLE_RATE, samples);
        inner.accept_waveform(SAMPLE_RATE, &self.tail);
        inner.accept_waveform(SAMPLE_RATE, &self.tail);
        inner.input_finished();
        self.decode_ready(&[inner]);
        self.text(inner)
    }

    /// A finished live line's audio, starting `from` seconds into the live stream, read again
    /// as English as the meeting's script stage reads a turn; its words timed in the live
    /// stream's seconds.
    fn live_line_in_english(
        &self,
        samples: &[f32],
        from: f64,
        hotwords: &Hotwords,
    ) -> Option<LiveLine> {
        let inner = self.open(
            SECOND_READ.0,
            SECOND_READ.1,
            MEETING_FIRST_TOKEN_BLANK_PENALTY,
            hotwords,
        );
        self.read_whole(&inner, samples);
        self.line_of(&inner, samples.len() as u64, from, &[])
    }

    /// A stream for one side of a meeting read live, with the meeting read's settings: Detect's
    /// language and scripts and the meeting's first-token blank penalty. With `vad`, the penalty
    /// is on only while Silero hears the side speak, and the audio goes in a 256 ms chunk at a
    /// time once Silero has scored it; without, it is always on. It listens for
    /// `hotwords`.
    fn start_live(&self, vad: Option<SileroVad>, hotwords: &Hotwords) -> OnlineLive {
        let speech = vad.map(|vad| LiveSpeech {
            vad: SileroStream::new(vad),
            chunks: SpeechChunks::default(),
            allowed: false,
        });
        let penalty = if speech.is_some() {
            0.0
        } else {
            MEETING_FIRST_TOKEN_BLANK_PENALTY
        };
        let inner = self.open("auto", scripts_for("auto"), penalty, hotwords);
        inner.set_option("english_word_margin", &ENGLISH_WORD_MARGIN.to_string());
        OnlineLive {
            inner,
            fed: 0,
            given: 0,
            skips: Vec::new(),
            quiet: VecDeque::new(),
            speech,
        }
    }

    /// Feeds 16 kHz mono samples to a live stream; [`Self::read_live`] decodes them. With
    /// speech detection, a chunk's audio goes in once Silero has scored it, after the penalty is
    /// set for it.
    fn feed_live(&self, stream: &mut OnlineLive, samples: &[f32]) {
        let Some(speech) = stream.speech.as_mut() else {
            stream.inner.accept_waveform(SAMPLE_RATE, samples);
            stream.fed += samples.len() as u64;
            stream.given += samples.len() as u64;
            return;
        };
        let LiveSpeech { vad, chunks, .. } = speech;
        let scored = chunks.push(samples, |chunk| vad.score(chunk));
        for (speaking, chunk) in scored {
            let line_empty = self.text(&stream.inner).is_empty();
            stream.take_chunk(speaking, chunk, line_empty);
        }
    }

    /// Feeds the audio a live stream holds for speech detection (under 256 ms), as before a gap
    /// or at the end.
    fn flush_live(&self, stream: &mut OnlineLive) {
        let Some(LiveSpeech { vad, chunks, .. }) = stream.speech.as_mut() else {
            return;
        };
        if let Some((speaking, chunk)) = chunks.flush(|chunk| vad.score(chunk)) {
            let line_empty = self.text(&stream.inner).is_empty();
            stream.take_chunk(speaking, chunk, line_empty);
        }
    }

    /// Ends a live stream's audio with the silent tail, so its last words are read.
    fn end_live(&self, stream: &mut OnlineLive) {
        self.flush_live(stream);
        stream.inner.accept_waveform(SAMPLE_RATE, &self.tail);
        stream.inner.accept_waveform(SAMPLE_RATE, &self.tail);
        stream.inner.input_finished();
    }

    /// Decodes what is ready in `streams`, a chunk at a time and together, and calls `line`
    /// with a stream's index and its line each time sherpa-onnx ends one; a line with no words
    /// is not given. True when anything was decoded, so the text may have changed.
    fn read_live(
        &self,
        streams: &mut [&mut OnlineLive],
        line: &mut dyn FnMut(usize, LiveLine),
    ) -> bool {
        let mut decoded = false;
        loop {
            let ready: Vec<usize> = (0..streams.len())
                .filter(|&i| self.inner.is_ready(&streams[i].inner))
                .collect();
            match ready.as_slice() {
                [] => return decoded,
                [one] => self.inner.decode(&streams[*one].inner),
                many => {
                    let inner: Vec<&OnlineStream> =
                        many.iter().map(|&i| &streams[i].inner).collect();
                    self.inner.decode_multiple_streams(&inner);
                }
            }
            decoded = true;
            for i in ready {
                let stream = &streams[i];
                if !self.inner.is_endpoint(&stream.inner) {
                    continue;
                }
                if let Some(ended) = self.live_line(stream) {
                    line(i, ended);
                }
                self.inner.reset(&stream.inner);
            }
        }
    }

    /// The line so far, timed by its first token: seconds into the audio fed, the lead-in left
    /// out; `None` while it has no words.
    fn live_line(&self, stream: &OnlineLive) -> Option<LiveLine> {
        self.line_of(&stream.inner, stream.fed, 0.0, &stream.skips)
    }

    /// `inner`'s line, timed by its first token: seconds into the `fed` samples, the lead-in
    /// left out and the silence `skips` says was skipped put back, plus `from`; `None` while
    /// it has no words.
    fn line_of(
        &self,
        inner: &OnlineStream,
        fed: u64,
        from: f64,
        skips: &[(u64, u64)],
    ) -> Option<LiveLine> {
        let result = self.inner.get_result(inner)?;
        let text = result.text.trim().to_owned();
        if text.is_empty() {
            return None;
        }
        let lead_in = LEAD_IN.len() as f64 / f64::from(SAMPLE_RATE);
        let starts = result.timestamps.as_deref().unwrap_or_default();
        let first = starts.first().copied().unwrap_or(0.0);
        let last = starts.last().copied().unwrap_or(first);
        let offset = f64::from(result.start_time.unwrap_or(0.0));
        let fed = fed as f64 / f64::from(SAMPLE_RATE);
        // To the millisecond: the token times are f32.
        let rate = f64::from(SAMPLE_RATE);
        let seconds = |token: f32| {
            let given = (offset + f64::from(token) - lead_in).max(0.0);
            let skipped = skipped_before(skips, (given * rate).round() as u64) as f64 / rate;
            ((from + (given + skipped).clamp(0.0, fed)) * 1000.0).round() / 1000.0
        };
        let at = seconds(first);
        let end = seconds(last).max(at);
        let words = words_of(&result.tokens, starts, &text)
            .into_iter()
            .map(|(text, token)| LiveWord {
                text,
                at: seconds(token),
            })
            .collect();
        Some(LiveLine {
            text,
            at,
            end,
            words,
        })
    }

    /// A stream's text so far, trimmed.
    fn text(&self, inner: &OnlineStream) -> String {
        self.inner
            .get_result(inner)
            .map(|r| r.text.trim().to_owned())
            .unwrap_or_default()
    }

    /// Decodes every chunk ready in `streams`, together when more than one is; true if any was.
    fn decode_ready(&self, streams: &[&OnlineStream]) -> bool {
        let mut decoded = false;
        loop {
            let ready: Vec<&OnlineStream> = streams
                .iter()
                .copied()
                .filter(|s| self.inner.is_ready(s))
                .collect();
            match ready.as_slice() {
                [] => return decoded,
                [one] => self.inner.decode(one),
                many => self.inner.decode_multiple_streams(many),
            }
            decoded = true;
        }
    }
}

/// A file holding [`SESSION_SETTINGS`] for one load, which reads it while it opens the model;
/// removed when dropped. A load fails without it, since sherpa-onnx ends the process when the
/// file it is given cannot be read.
struct SessionSettings(PathBuf);

impl SessionSettings {
    /// Writes the file under a name no other load uses, so none reads it half-written or
    /// removes it from under another.
    fn write() -> Result<Self, AsrError> {
        static WRITTEN: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "utter-onnx-session-{}-{}.config",
            std::process::id(),
            WRITTEN.fetch_add(1, Ordering::Relaxed)
        ));
        let file = Self(path);
        fs::write(&file.0, SESSION_SETTINGS)
            .map_err(|e| AsrError::Load(format!("cannot write {}: {e}", file.0.display())))?;
        Ok(file)
    }
}

impl Drop for SessionSettings {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// The loaded speech models, each lent to every part that asks for the same model while any part
/// still holds it, so dictation and a meeting's live words share one copy. Two models held at
/// once (an English-only one and a meeting's) each keep their entry. Models are held only
/// weakly: the last part to let go of one frees it.
#[derive(Debug, Default)]
pub struct Shared {
    models: Lent<Recognizer>,
    /// How many loads are running now, for the menu bar's status line.
    loading: AtomicUsize,
}

/// Counts a load while it runs.
struct Loading<'a>(&'a AtomicUsize);

impl<'a> Loading<'a> {
    fn count(loads: &'a AtomicUsize) -> Self {
        loads.fetch_add(1, Ordering::SeqCst);
        Self(loads)
    }
}

impl Drop for Loading<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Shared {
    /// The model in `model_dir`: the copy another part holds, else loaded now with `threads`,
    /// reading as `read` says ([`Recognizer::load`]). Two parts that ask for one model at once
    /// load it once; a load of another model is not waited for.
    pub fn get(
        &self,
        model_dir: &Path,
        threads: u32,
        read: Read,
    ) -> Result<Arc<Recognizer>, AsrError> {
        self.models.get_or_load(model_dir, || {
            let _counted = Loading::count(&self.loading);
            Recognizer::load(model_dir, threads, read)
        })
    }

    /// Does `work`, which swaps the files in `model_dir`, while the model loaded from there has let
    /// go of them; it then goes on with the new ones. Only TinyASR's program holds its files.
    pub(crate) fn while_let_go<T>(&self, model_dir: &Path, work: impl FnOnce() -> T) -> T {
        let held = self.held_once_loaded(model_dir);
        match held.as_deref().map(|model| &model.engine) {
            Some(Engine::Whole(whole)) if let Some(tiny) = whole.tiny() => tiny.while_stopped(work),
            _ => work(),
        }
    }

    /// Whether a model is being loaded now.
    pub fn loading(&self) -> bool {
        self.loading.load(Ordering::SeqCst) > 0
    }

    /// The model in `model_dir` if a part holds it now. Never loads one, and never waits for a
    /// load: a model still loading is not held yet.
    pub fn held(&self, model_dir: &Path) -> Option<Arc<Recognizer>> {
        self.models.held(model_dir)
    }

    /// [`Self::held`], after waiting for a load of this same model if one is under way: for the
    /// after-call transcript, which would otherwise load a second copy beside it.
    pub fn held_once_loaded(&self, model_dir: &Path) -> Option<Arc<Recognizer>> {
        self.models.held_once_loaded(model_dir)
    }
}

/// Values loaded from folders and lent out, one copy per folder. The list's lock is only ever
/// held to look at or change the list; a load holds its own folder's turn instead.
#[derive(Debug)]
struct Lent<T>(Mutex<Vec<Slot<T>>>);

/// One folder's place in [`Lent`].
#[derive(Debug)]
struct Slot<T> {
    dir: PathBuf,
    /// The copy lent out; dead before its first load and once every part let go of it.
    held: Weak<T>,
    /// Held while the folder is loaded, so parts that ask for it meanwhile wait for that load.
    turn: Arc<Mutex<()>>,
}

impl<T> Default for Lent<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T> Lent<T> {
    fn slots(&self) -> MutexGuard<'_, Vec<Slot<T>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The copy for `dir`, while some part still holds it.
    fn held(&self, dir: &Path) -> Option<Arc<T>> {
        self.slots().iter().find(|s| s.dir == dir)?.held.upgrade()
    }

    /// [`Self::held`], once a load of `dir` under way is done.
    fn held_once_loaded(&self, dir: &Path) -> Option<Arc<T>> {
        let turn = {
            let slots = self.slots();
            let slot = slots.iter().find(|s| s.dir == dir)?;
            Arc::clone(&slot.turn)
        };
        let _turn = turn.lock().unwrap_or_else(PoisonError::into_inner);
        self.held(dir)
    }

    /// The copy for `dir` another part holds, else the one `load` makes. A load that fails
    /// leaves the next part waiting to try its own.
    fn get_or_load<E>(&self, dir: &Path, load: impl FnOnce() -> Result<T, E>) -> Result<Arc<T>, E> {
        let turn = {
            let mut slots = self.slots();
            // A folder nobody holds, loads or waits for is forgotten.
            slots.retain(|s| s.held.strong_count() > 0 || Arc::strong_count(&s.turn) > 1);
            Arc::clone(&slot(&mut slots, dir).turn)
        };
        let _turn = turn.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(held) = self.held(dir) {
            tracing::info!(model = %dir.display(), "speech model shared");
            return Ok(held);
        }
        let loaded = Arc::new(load()?);
        slot(&mut self.slots(), dir).held = Arc::downgrade(&loaded);
        Ok(loaded)
    }
}

/// `dir`'s place in `slots`, added empty when it has none.
fn slot<'a, T>(slots: &'a mut Vec<Slot<T>>, dir: &Path) -> &'a mut Slot<T> {
    let at = slots.iter().position(|s| s.dir == dir).unwrap_or_else(|| {
        slots.push(Slot {
            dir: dir.to_path_buf(),
            held: Weak::new(),
            turn: Arc::default(),
        });
        slots.len() - 1
    });
    &mut slots[at]
}

/// `<prefix>.int8.onnx` when present, else the first `<prefix>*.onnx` by name.
fn model_file(dir: &Path, prefix: &str) -> Option<PathBuf> {
    let int8 = dir.join(format!("{prefix}.int8.onnx"));
    if int8.is_file() {
        return Some(int8);
    }
    let mut found: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(prefix) && n.ends_with(".onnx"))
        })
        .collect();
    found.sort();
    found.into_iter().next()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn tokens(list: &[&str]) -> Vec<String> {
        list.iter().map(|t| (*t).to_owned()).collect()
    }

    #[test]
    fn a_lines_words_come_from_its_tokens_each_timed_by_its_first() {
        let words = words_of(
            &tokens(&["▁Good", "▁mor", "ning", ",", "▁sorry", "▁", "के"]),
            &[0.1, 0.5, 0.7, 0.9, 1.2, 1.6, 1.7],
            "Good morning, sorry के",
        );
        assert_eq!(
            words,
            vec![
                ("Good".to_owned(), 0.1),
                ("morning,".to_owned(), 0.5),
                ("sorry".to_owned(), 1.2),
                ("के".to_owned(), 1.6),
            ]
        );
    }

    // 1 s given, then 3 s skipped, 2 s given, then 1 s more skipped.
    #[test]
    fn skipped_silence_is_put_back_into_a_lines_time() {
        let skips = [(16_000, 48_000), (48_000, 64_000)];
        assert_eq!(skipped_before(&skips, 8_000), 0);
        assert_eq!(skipped_before(&skips, 16_000), 48_000);
        assert_eq!(skipped_before(&skips, 40_000), 48_000);
        assert_eq!(skipped_before(&skips, 50_000), 64_000);
        assert_eq!(skipped_before(&[], 50_000), 0);
    }

    #[test]
    fn words_that_would_not_make_the_line_are_not_given() {
        assert!(words_of(&tokens(&["▁Good"]), &[0.1, 0.2], "Good").is_empty());
        assert!(words_of(&tokens(&["▁<en-US>", "▁Good"]), &[0.0, 0.1], "Good").is_empty());
    }

    fn assert_send<T: Send>() {}
    fn assert_sync<T: Sync>() {}

    /// A load that fails is no longer counted as loading.
    #[test]
    fn a_failed_load_is_not_left_loading() {
        let shared = Shared::default();
        assert!(!shared.loading());
        assert!(
            shared
                .get(
                    Path::new("/nonexistent-model"),
                    1,
                    Read::Streaming { chunk_ms: 560 }
                )
                .is_err()
        );
        assert!(!shared.loading());
    }

    #[test]
    fn detect_is_hindi_and_english() {
        assert_eq!(scripts_for("auto"), "latin,devanagari");
        assert_eq!(scripts_for("en"), "latin");
        assert_eq!(scripts_for("ja"), "");
    }

    /// A second model loaded leaves the first one's entry, while it is held.
    #[test]
    fn two_models_held_at_once_are_both_lent() {
        let (en, other) = (Path::new("/models/en"), Path::new("/models/3.5"));
        let lent = Lent::default();
        let english = lent.get_or_load(en, || Ok::<_, ()>(1)).unwrap();
        let multilingual = lent.get_or_load(other, || Ok::<_, ()>(2)).unwrap();
        assert_eq!(lent.held(en).as_deref(), Some(&1));
        assert_eq!(lent.held(other).as_deref(), Some(&2));
        assert!(Arc::ptr_eq(
            &multilingual,
            &lent.get_or_load(other, || Err(())).unwrap()
        ));
        drop(english);
        assert!(lent.held(en).is_none());
        // Let go of, it is loaded again; a load that fails leaves nothing held.
        assert!(lent.get_or_load(en, || Err(())).is_err());
        assert!(lent.held(en).is_none());
        assert_eq!(*lent.get_or_load(en, || Ok::<_, ()>(3)).unwrap(), 3);
    }

    /// While one model loads, another is looked up and loaded without waiting for it, and the
    /// one loading is not held yet; parts that want that one get the same copy.
    #[test]
    fn a_load_holds_up_only_those_who_want_that_model() {
        use std::sync::mpsc;
        let (slow, quick) = (Path::new("/models/slow"), Path::new("/models/quick"));
        let lent = Lent::default();
        let (started, has_started) = mpsc::channel();
        let (finish, may_finish) = mpsc::channel::<()>();
        std::thread::scope(|scope| {
            let lent = &lent;
            let first = scope.spawn(move || {
                lent.get_or_load(slow, || {
                    started.send(()).unwrap();
                    may_finish.recv().map(|()| 1)
                })
                .unwrap()
            });
            has_started.recv().unwrap();
            // Each of these would hang here if it waited for the load.
            assert!(lent.held(slow).is_none());
            assert!(lent.held(quick).is_none());
            assert!(lent.held_once_loaded(quick).is_none());
            let other = lent.get_or_load(quick, || Ok::<_, ()>(2)).unwrap();
            assert_eq!(*other, 2);
            let second = scope.spawn(move || lent.get_or_load(slow, || Err(())).unwrap());
            // Both are in the slot: the first loading, the second waiting its turn.
            while Arc::strong_count(&slot(&mut lent.slots(), slow).turn) < 3 {
                std::thread::yield_now();
            }
            finish.send(()).unwrap();
            let first = first.join().unwrap();
            assert!(Arc::ptr_eq(&first, &second.join().unwrap()));
            assert!(Arc::ptr_eq(&first, &lent.held_once_loaded(slow).unwrap()));
        });
    }

    #[test]
    fn the_session_settings_go_with_the_load() {
        let (one, two) = (
            SessionSettings::write().unwrap(),
            SessionSettings::write().unwrap(),
        );
        let path = one.0.clone();
        assert_ne!(path, two.0);
        assert_eq!(fs::read_to_string(&path).unwrap(), SESSION_SETTINGS);
        drop(one);
        assert!(!path.exists());
        assert!(two.0.exists());
    }

    #[test]
    fn nothing_held_is_not_loaded() {
        assert!(Shared::default().held(Path::new("/no/model")).is_none());
    }

    #[test]
    fn recognizer_and_stream_cross_threads() {
        assert_send::<Recognizer>();
        assert_send::<Stream>();
        assert_send::<LiveStream>();
        assert_sync::<Recognizer>();
        assert_send::<Shared>();
        assert_sync::<Shared>();
    }

    #[test]
    fn a_folder_not_from_a_checked_download_is_refused() {
        let dir =
            std::env::temp_dir().join(format!("utter-engines-asr-files-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for file in [
            "encoder.int8.onnx",
            "decoder.int8.onnx",
            "joiner.int8.onnx",
            "tokens.txt",
        ] {
            fs::write(dir.join(file), b"not a model").unwrap();
        }
        let err = Recognizer::load(&dir, 1, Read::Streaming { chunk_ms: 560 })
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("checked download"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_without_a_model_is_refused_with_its_reason() {
        let dir = std::env::temp_dir().join(format!("utter-engines-asr-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let err = Recognizer::load(&dir, 1, Read::Streaming { chunk_ms: 560 })
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("no encoder"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }
}
