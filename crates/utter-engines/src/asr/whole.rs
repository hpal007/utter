//! Speech read a whole piece at a time: Cohere Transcribe through our patched sherpa-onnx
//! (speech.md, "Cohere Transcribe"), or TinyASR in a helper program ([`super::tiny`]). A dictation is read when the key comes up; a meeting's
//! live line when its speaker pauses, as Silero hears it. Every read is logged, and a read that
//! fails is logged as a warning with its reason and counted: there is no other model to fall
//! back on.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use sherpa_onnx::{OfflineRecognizer, OfflineRecognizerConfig};
use utter_core::dictionary::hotwords::hotwords_line;
use utter_core::meetings::speech::SpeechChunks;

use super::tiny::{self, Tiny};
use super::{AsrError, Heard, Hotwords, LiveLine, SAMPLE_RATE};
use crate::vad::{SileroStream, SileroVad};

/// The language every Cohere read is in: the model writes English only here
/// ([`crate::models::ModelSpec::is_english_only`]).
const LANGUAGE: &str = "en";
/// The transcript style: "clean" leaves out fillers and repetitions and writes numbers as digits.
const MODE: &str = "clean";
/// What our sherpa-onnx build writes as a failed read's language (its decode threw, or the
/// stream had no language); a read that heard nothing has an empty one.
const FAILED: &str = "<|error|>";

/// The longest piece read at once, and how far back from it a cut is looked for, in samples:
/// Cohere's own processor reads at most 35 s and cuts at the quietest 0.1 s of the last 5 s
/// (`onnx_bundle` in the model's config: `max_chunk_samples`, `boundary_search_samples`,
/// `energy_window_samples`).
const LONGEST: usize = 35 * SAMPLE_RATE as usize;
const CUT_SEARCH: usize = 5 * SAMPLE_RATE as usize;
const CUT_WINDOW: usize = SAMPLE_RATE as usize / 10;

/// Samples after which a live line ends even while its speaker talks on, as the streaming
/// model's lines do ([`super::LINE_LONGEST`]).
const LINE_LONGEST: usize = (super::LINE_LONGEST * SAMPLE_RATE as f32) as usize;

/// Reads and failures since Utter started, given in every log line so the failure rate shows.
static READS: AtomicU64 = AtomicU64::new(0);
static FAILURES: AtomicU64 = AtomicU64::new(0);

/// What a read was for, in its log line.
#[derive(Debug, Clone, Copy)]
pub(super) enum Purpose {
    Dictation,
    /// Part of a dictation, read while it is spoken.
    Stretch,
    LiveLine,
    MeetingPiece,
}

impl Purpose {
    fn name(self) -> &'static str {
        match self {
            Self::Dictation => "dictation",
            Self::Stretch => "stretch",
            Self::LiveLine => "live line",
            Self::MeetingPiece => "meeting piece",
        }
    }
}

/// A loaded whole-piece model.
pub(super) struct Whole(Model);

enum Model {
    Cohere(OfflineRecognizer),
    Tiny(Tiny),
}

impl Whole {
    /// Starts TinyASR's helper from `model_dir` with `threads` CPU threads.
    pub(super) fn load_tiny(model_dir: &Path, threads: u32) -> Result<Self, AsrError> {
        Tiny::load(model_dir, threads).map(|tiny| Self(Model::Tiny(tiny)))
    }

    /// `terms` as the model takes them; Cohere takes none.
    pub(super) fn hotwords(&self, terms: &[String]) -> Hotwords {
        match self.0 {
            Model::Cohere(_) => Hotwords::none(),
            Model::Tiny(_) => Hotwords(hotwords_line(terms)),
        }
    }

    /// TinyASR, the only one that gives words while someone speaks.
    pub(super) fn tiny(&self) -> Option<&Tiny> {
        match &self.0 {
            Model::Cohere(_) => None,
            Model::Tiny(tiny) => Some(tiny),
        }
    }

    /// The model's name, in log lines.
    fn name(&self) -> &'static str {
        match self.0 {
            Model::Cohere(_) => "Cohere",
            Model::Tiny(_) => "TinyASR",
        }
    }

    /// Loads Cohere Transcribe from `model_dir` (`encoder*.onnx`, `decoder*.onnx`,
    /// `tokens.txt`) with `threads` CPU threads.
    pub(super) fn load(model_dir: &Path, threads: u32) -> Result<Self, AsrError> {
        let fail = |why: &str| AsrError::Load(format!("{} ({why})", model_dir.display()));
        let encoder =
            super::model_file(model_dir, "encoder").ok_or_else(|| fail("no encoder*.onnx"))?;
        let decoder =
            super::model_file(model_dir, "decoder").ok_or_else(|| fail("no decoder*.onnx"))?;
        let tokens = model_dir.join("tokens.txt");
        if !tokens.is_file() {
            return Err(fail("no tokens.txt"));
        }
        if !model_dir.join(crate::models::PACKAGE_HASH_FILE).is_file() {
            return Err(fail("not unpacked from a checked download"));
        }
        let path = |p: &Path| {
            p.to_str()
                .map(str::to_owned)
                .ok_or_else(|| fail("the path is not valid UTF-8"))
        };
        let mut config = OfflineRecognizerConfig::default();
        config.model_config.cohere_transcribe.encoder = Some(path(&encoder)?);
        config.model_config.cohere_transcribe.decoder = Some(path(&decoder)?);
        config.model_config.cohere_transcribe.language = Some(LANGUAGE.into());
        config.model_config.cohere_transcribe.use_punct = true;
        config.model_config.tokens = Some(path(&tokens)?);
        config.model_config.num_threads = i32::try_from(threads.max(1)).unwrap_or(i32::MAX);
        config.model_config.provider = Some("cpu".into());
        config.decoding_method = Some("greedy_search".into());

        let started = Instant::now();
        let Some(inner) = OfflineRecognizer::create(&config) else {
            config.model_config.debug = true;
            drop(OfflineRecognizer::create(&config));
            tracing::warn!(target: "whole", model = %model_dir.display(), "Cohere load failed");
            return Err(fail(
                "sherpa-onnx refused the model; its reason is on stderr",
            ));
        };
        tracing::info!(
            model = %model_dir.display(),
            threads,
            seconds = started.elapsed().as_secs_f64(),
            "speech model loaded (whole reads)"
        );
        Ok(Self(Model::Cohere(inner)))
    }

    /// The text of `samples` in `language` (Cohere reads English whatever it is), listening for
    /// `hotwords`, read in pieces of at most [`LONGEST`] cut at quiet points. A piece whose read
    /// fails adds no text; the failure is logged, and the last one's reason given.
    pub(super) fn read(
        &self,
        samples: &[f32],
        language: &str,
        hotwords: &Hotwords,
        purpose: Purpose,
    ) -> Heard {
        let started = Instant::now();
        let mut texts = Vec::new();
        let mut failed = 0;
        let mut why = None;
        for piece in pieces(samples) {
            match self.read_piece(piece, language, hotwords) {
                Ok(text) if !text.is_empty() => texts.push(text),
                Ok(_) => {}
                Err(reason) => {
                    failed += 1;
                    let failures = FAILURES.fetch_add(1, Ordering::Relaxed) + 1;
                    tracing::warn!(
                        target: "whole",
                        model = self.name(),
                        purpose = purpose.name(),
                        piece_seconds = piece.len() as f64 / f64::from(SAMPLE_RATE),
                        reason,
                        failures,
                        reads = READS.load(Ordering::Relaxed) + 1,
                        "whole read failed"
                    );
                    why = Some(reason);
                }
            }
        }
        let text = match &self.0 {
            Model::Tiny(_) => tiny::joined(texts),
            Model::Cohere(_) => texts.join(" "),
        };
        let reads = READS.fetch_add(1, Ordering::Relaxed) + 1;
        tracing::info!(
            target: "whole",
            model = self.name(),
            purpose = purpose.name(),
            audio_seconds = samples.len() as f64 / f64::from(SAMPLE_RATE),
            ms = started.elapsed().as_millis() as u64,
            words = text.split_whitespace().count(),
            failed_pieces = failed,
            reads,
            failures = FAILURES.load(Ordering::Relaxed),
            "whole read"
        );
        Heard { text, failed: why }
    }

    /// One piece read; `Err` with why when the model gave no text because it failed.
    fn read_piece(
        &self,
        piece: &[f32],
        language: &str,
        hotwords: &Hotwords,
    ) -> Result<String, String> {
        let recognizer = match &self.0 {
            Model::Cohere(recognizer) => recognizer,
            Model::Tiny(tiny) => return tiny.read(piece, language, &hotwords.0),
        };
        let stream = recognizer.create_stream();
        stream.set_option("language", LANGUAGE);
        stream.set_option("mode", MODE);
        stream.accept_waveform(SAMPLE_RATE, piece);
        recognizer.decode(&stream);
        match stream.get_result() {
            None => Err("no result from sherpa-onnx".into()),
            Some(result) if result.lang == FAILED => {
                Err("the model failed on this audio (sherpa-onnx's reason is on stderr)".into())
            }
            Some(result) => Ok(result.text.trim().to_owned()),
        }
    }
}

/// `samples` cut into pieces of at most [`LONGEST`], each cut at the quietest [`CUT_WINDOW`] of
/// the last [`CUT_SEARCH`] before the limit.
fn pieces(samples: &[f32]) -> Vec<&[f32]> {
    let mut out = Vec::new();
    let mut rest = samples;
    while rest.len() > LONGEST {
        let from = LONGEST - CUT_SEARCH;
        let quietest = (from..=LONGEST - CUT_WINDOW)
            .step_by(CUT_WINDOW)
            .min_by(|&a, &b| {
                energy(&rest[a..a + CUT_WINDOW]).total_cmp(&energy(&rest[b..b + CUT_WINDOW]))
            })
            .unwrap_or(from);
        let cut = quietest + CUT_WINDOW / 2;
        out.push(&rest[..cut]);
        rest = &rest[cut..];
    }
    if !rest.is_empty() {
        out.push(rest);
    }
    out
}

fn energy(window: &[f32]) -> f32 {
    window.iter().map(|s| s * s).sum()
}

/// One side of a meeting read live a line at a time: a line ends at the first chunk Silero hears
/// no speech in (it says so only after `MIN_SILENCE_SECONDS` of quiet, so that is the pause), or
/// at [`LINE_LONGEST`].
pub(super) struct WholeLive {
    /// Without speech detection every chunk counts as speech, so lines end only at
    /// [`LINE_LONGEST`].
    speech: Option<(SileroStream, SpeechChunks)>,
    /// Samples fed since the stream opened.
    fed: u64,
    /// The line being heard, from the chunk before its first speech, and where it starts in
    /// the audio fed; empty while nobody speaks.
    turn: Vec<f32>,
    turn_at: u64,
    /// The last chunk with no speech, kept to start the next turn so its first word is whole.
    before: Vec<f32>,
    /// Turns that ended, waiting to be read.
    ended: Vec<(Vec<f32>, u64)>,
}

impl WholeLive {
    pub(super) fn new(vad: Option<SileroVad>) -> Self {
        if vad.is_none() {
            tracing::warn!(
                target: "whole",
                "no speech detection: live lines end only every {} s",
                super::LINE_LONGEST
            );
        }
        Self {
            speech: vad.map(|vad| (SileroStream::new(vad), SpeechChunks::default())),
            fed: 0,
            turn: Vec::new(),
            turn_at: 0,
            before: Vec::new(),
            ended: Vec::new(),
        }
    }

    pub(super) fn feed(&mut self, samples: &[f32]) {
        let Some((vad, chunks)) = self.speech.as_mut() else {
            self.take(true, samples);
            return;
        };
        let scored: Vec<(bool, Vec<f32>)> = chunks.push(samples, |chunk| vad.score(chunk));
        for (speaking, chunk) in scored {
            self.take(speaking, &chunk);
        }
    }

    pub(super) fn flush(&mut self) {
        let Some((vad, chunks)) = self.speech.as_mut() else {
            return;
        };
        if let Some((speaking, chunk)) = chunks.flush(|chunk| vad.score(chunk)) {
            self.take(speaking, &chunk);
        }
    }

    /// Ends the audio: what is left is heard, and the line being heard ends.
    pub(super) fn end(&mut self) {
        self.flush();
        self.end_turn();
    }

    fn take(&mut self, speaking: bool, chunk: &[f32]) {
        let heard = !self.turn.is_empty();
        if speaking {
            if !heard {
                self.turn_at = self.fed - self.before.len() as u64;
                self.turn = std::mem::take(&mut self.before);
            }
            self.turn.extend_from_slice(chunk);
            self.fed += chunk.len() as u64;
            if self.turn.len() >= LINE_LONGEST {
                self.end_turn();
            }
        } else {
            if heard {
                // The pause's first chunk ends the line, so its last word is whole.
                self.turn.extend_from_slice(chunk);
                self.end_turn();
            }
            self.before = chunk.to_vec();
            self.fed += chunk.len() as u64;
        }
    }

    fn end_turn(&mut self) {
        if !self.turn.is_empty() {
            self.ended
                .push((std::mem::take(&mut self.turn), self.turn_at));
        }
    }

    /// Drops the line being heard, as after a gap once it was read.
    pub(super) fn reset(&mut self) {
        self.turn.clear();
    }

    /// Whether a line ended and waits to be read.
    pub(super) fn has_ended(&self) -> bool {
        !self.ended.is_empty()
    }

    /// The lines that ended, read in order; a line with no words is left out.
    pub(super) fn read_ended(&mut self, whole: &Whole) -> Vec<LiveLine> {
        std::mem::take(&mut self.ended)
            .into_iter()
            .filter_map(|(audio, at)| line(whole, &audio, at))
            .collect()
    }

    /// The line being heard, read now; `None` while it has no words.
    pub(super) fn current(&self, whole: &Whole) -> Option<LiveLine> {
        line(whole, &self.turn, self.turn_at)
    }
}

fn line(whole: &Whole, audio: &[f32], at: u64) -> Option<LiveLine> {
    if audio.is_empty() {
        return None;
    }
    let text = whole
        .read(audio, super::DETECT, &Hotwords::none(), Purpose::LiveLine)
        .text;
    // To the millisecond, as the streaming model's lines.
    let seconds =
        |samples: u64| (samples as f64 / f64::from(SAMPLE_RATE) * 1000.0).round() / 1000.0;
    (!text.is_empty()).then(|| LiveLine {
        text,
        at: seconds(at),
        // A whole read has no word times: the line's audio ending bounds its last word.
        end: seconds(at + audio.len() as u64),
        words: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_recording_is_cut_at_its_quietest_point_before_the_limit() {
        let mut samples = vec![0.5f32; LONGEST + SAMPLE_RATE as usize];
        let quiet = LONGEST - 2 * SAMPLE_RATE as usize;
        samples[quiet..quiet + CUT_WINDOW].fill(0.0);
        let cut = pieces(&samples);
        assert_eq!(cut.len(), 2);
        assert_eq!(cut[0].len(), quiet + CUT_WINDOW / 2);
        assert_eq!(cut[0].len() + cut[1].len(), samples.len());
    }

    #[test]
    fn a_short_recording_is_one_piece_and_silence_none() {
        assert_eq!(pieces(&[0.1; 16_000]).len(), 1);
        assert!(pieces(&[]).is_empty());
    }

    #[test]
    fn a_line_ends_at_its_pause_and_starts_with_the_chunk_before_it() {
        let mut live = WholeLive::new(None);
        let chunk = vec![0.1f32; 4_096];
        // Without speech detection every chunk is speech: no line until the longest.
        for _ in 0..(LINE_LONGEST / chunk.len()) {
            live.take(true, &chunk);
        }
        assert!(!live.has_ended());
        live.take(true, &chunk);
        assert!(live.has_ended());

        let mut live = WholeLive::new(None);
        live.take(false, &chunk);
        live.take(true, &chunk);
        live.take(true, &chunk);
        assert_eq!(live.turn_at, 0, "the chunk before speech starts the line");
        assert!(!live.has_ended());
        live.take(false, &chunk);
        assert!(live.has_ended());
        assert!(live.turn.is_empty());
        assert_eq!(live.ended[0].0.len(), 4 * chunk.len());
        live.take(false, &chunk);
        live.take(true, &chunk);
        assert_eq!(
            live.turn_at,
            4 * chunk.len() as u64,
            "the next line starts a chunk early"
        );
    }
}
