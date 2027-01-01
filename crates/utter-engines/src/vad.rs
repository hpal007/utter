//! Voice activity detection for meetings: Silero VAD's speech probability per 256 ms chunk,
//! from eight windows of 512 samples (each after 64 samples of context) combined by noisy-OR.
//! Our patched sherpa-onnx build runs the model; `utter_core::meetings::speech` turns the
//! probabilities into speech regions.

use std::ffi::{CString, c_char};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::atomic::AtomicBool;

use utter_core::meetings::slicing::{Sample, floats};
use utter_core::meetings::speech::{self, silero};

use crate::models::{self, ModelError, ModelSpec};

/// sherpa-onnx's Silero probability model, opaque; added by our sherpa-onnx patch.
#[repr(C)]
struct RawSilero {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn SherpaOnnxCreateSileroVadProbability(
        model: *const c_char,
        num_threads: i32,
    ) -> *const RawSilero;
    fn SherpaOnnxDestroySileroVadProbability(p: *const RawSilero);
    fn SherpaOnnxSileroVadProbabilityCompute(
        p: *const RawSilero,
        samples: *const f32,
        n: i32,
    ) -> f32;
    fn SherpaOnnxSileroVadProbabilityReset(p: *const RawSilero);
}

/// Silero VAD v6.2.1's ONNX file. A fixed part of meetings, downloaded from Settings, never by a
/// meeting.
pub const MODEL: ModelSpec = ModelSpec {
    id: "silero-vad-v6.2.1",
    label: "Silero VAD",
    detail: "Finds where people speak in a meeting's halves. 2.3 MB.",
    url: "https://raw.githubusercontent.com/snakers4/silero-vad/v6.2.1/src/silero_vad/data/silero_vad.onnx",
    sha256: "1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3",
    size_bytes: 2_327_524,
    chunk_ms: 256,
};

/// The model file's name in the models folder.
pub const FILE_NAME: &str = "silero-vad-v6.2.1.onnx";

/// Where the model file lives under `root`.
pub fn model_path(root: &Path) -> PathBuf {
    root.join(FILE_NAME)
}

/// Whether the pinned model file is in `root`.
pub fn is_installed(root: &Path) -> bool {
    models::file_matches(&model_path(root), &MODEL)
}

/// Downloads the model file into `root`.
pub fn download(
    root: &Path,
    progress: &mut dyn FnMut(u64, u64),
    cancel: &AtomicBool,
) -> Result<PathBuf, ModelError> {
    if is_installed(root) {
        progress(MODEL.size_bytes, MODEL.size_bytes);
        return Ok(model_path(root));
    }
    models::download_file(root, &MODEL, FILE_NAME, progress, cancel)
}

/// Why the Silero model could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum VadError {
    #[error("Silero VAD is not downloaded")]
    NotDownloaded,
    #[error("Silero VAD could not be loaded from {0}")]
    Load(String),
}

/// A loaded Silero model. Owned by one thread at a time.
#[derive(Debug)]
pub struct SileroVad {
    raw: NonNull<RawSilero>,
}

// SAFETY: the model has no thread affinity; `&mut self` on every call keeps it to one thread.
unsafe impl Send for SileroVad {}

impl SileroVad {
    /// Loads the model from `root`, only once its size and SHA-256 match the pinned file (a
    /// corrupt file would abort the process inside ONNX Runtime).
    pub fn load(root: &Path) -> Result<Self, VadError> {
        let path = model_path(root);
        if !is_installed(root) {
            return Err(VadError::NotDownloaded);
        }
        let shown = path.display().to_string();
        let text = path.to_str().ok_or_else(|| VadError::Load(shown.clone()))?;
        let c_path = CString::new(text).map_err(|_| VadError::Load(shown.clone()))?;
        // SAFETY: `c_path` is a NUL-terminated path that outlives the call.
        let raw = unsafe { SherpaOnnxCreateSileroVadProbability(c_path.as_ptr(), 1) };
        NonNull::new(raw.cast_mut())
            .map(|raw| Self { raw })
            .ok_or(VadError::Load(shown))
    }

    /// One speech probability per 4,096 samples (256 ms) of 16 kHz mono `samples`, from a fresh
    /// state; a last short chunk is padded with its last sample.
    pub fn chunk_probabilities<S: Sample>(&mut self, samples: &[S]) -> Vec<f32> {
        // SAFETY: `raw` is a live model.
        unsafe { SherpaOnnxSileroVadProbabilityReset(self.raw.as_ptr()) };
        let mut context = [0.0f32; silero::CONTEXT_SAMPLES];
        samples
            .chunks(silero::CHUNK_SAMPLES)
            .map(|piece| self.score(&floats(piece), &mut context))
            .collect()
    }

    /// The probability of one chunk of up to 4,096 samples after the ones already scored, a
    /// short one padded with its last sample; `context` is the end of the chunk before.
    fn score(&mut self, piece: &[f32], context: &mut [f32; silero::CONTEXT_SAMPLES]) -> f32 {
        let mut chunk = [0.0f32; silero::CHUNK_SAMPLES];
        let piece = &piece[..piece.len().min(silero::CHUNK_SAMPLES)];
        chunk[..piece.len()].copy_from_slice(piece);
        let last = piece.last().copied().unwrap_or(0.0);
        chunk[piece.len()..].fill(last);
        let mut window = [0.0f32; silero::CONTEXT_SAMPLES + silero::WINDOW_SAMPLES];
        let mut each = [0.0f32; silero::WINDOWS_PER_CHUNK];
        for (i, probability) in each.iter_mut().enumerate() {
            let start = i * silero::WINDOW_SAMPLES;
            window[..silero::CONTEXT_SAMPLES].copy_from_slice(context);
            window[silero::CONTEXT_SAMPLES..]
                .copy_from_slice(&chunk[start..start + silero::WINDOW_SAMPLES]);
            // SAFETY: `window` holds `window.len()` samples and outlives the call.
            *probability = unsafe {
                SherpaOnnxSileroVadProbabilityCompute(
                    self.raw.as_ptr(),
                    window.as_ptr(),
                    window.len() as i32,
                )
            };
            context.copy_from_slice(&window[window.len() - silero::CONTEXT_SAMPLES..]);
        }
        speech::noisy_or(&each)
    }

    /// Where `samples` (16 kHz mono) hold speech, by [`speech::SegmentationConfig::utter`].
    pub fn speech<S: Sample>(&mut self, samples: &[S]) -> Vec<speech::SpeechRegion> {
        let probabilities = self.chunk_probabilities(samples);
        speech::segment_speech(
            &probabilities,
            samples.len(),
            silero::THRESHOLD,
            &speech::SegmentationConfig::utter(),
        )
    }
}

/// Silero over one side of a meeting's audio as it comes in, for the live transcript: each chunk
/// is scored after the ones before it, giving what [`SileroVad::chunk_probabilities`] gives for
/// the whole recording.
#[derive(Debug)]
pub struct SileroStream {
    vad: SileroVad,
    context: [f32; silero::CONTEXT_SAMPLES],
}

impl SileroStream {
    /// A stream from a fresh state.
    pub fn new(vad: SileroVad) -> Self {
        // SAFETY: `raw` is a live model.
        unsafe { SherpaOnnxSileroVadProbabilityReset(vad.raw.as_ptr()) };
        Self {
            vad,
            context: [0.0; silero::CONTEXT_SAMPLES],
        }
    }

    /// The probability of the next chunk of up to 4,096 samples; a short one is padded with its
    /// last sample.
    pub fn score(&mut self, chunk: &[f32]) -> f32 {
        self.vad.score(chunk, &mut self.context)
    }
}

impl Drop for SileroVad {
    fn drop(&mut self) {
        // SAFETY: `raw` came from the create call and is destroyed once, here.
        unsafe { SherpaOnnxDestroySileroVadProbability(self.raw.as_ptr()) };
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// The model file, when a test machine has it in `UTTER_MODELS` (testing.md).
    fn models_root() -> Option<PathBuf> {
        let root = PathBuf::from(std::env::var_os("UTTER_MODELS")?);
        is_installed(&root).then_some(root)
    }

    #[test]
    fn a_missing_model_is_named() {
        let root = std::env::temp_dir().join("utter-no-silero");
        assert!(matches!(
            SileroVad::load(&root),
            Err(VadError::NotDownloaded)
        ));
    }

    /// Silence reads as no speech; needs the model.
    #[test]
    #[ignore = "needs Silero VAD in UTTER_MODELS"]
    fn silence_has_no_speech() {
        let root = models_root().unwrap();
        let mut vad = SileroVad::load(&root).unwrap();
        let silence = vec![0.0f32; 16_000 * 3];
        let p = vad.chunk_probabilities(&silence);
        assert_eq!(p.len(), 12);
        assert!(p.iter().all(|&x| x < 0.5), "{p:?}");
        assert!(vad.speech(&silence).is_empty());
    }

    /// Audio scored a chunk at a time as it comes in gets the probabilities the whole half gets;
    /// needs the model.
    #[test]
    #[ignore = "needs Silero VAD in UTTER_MODELS"]
    fn a_stream_scores_as_the_whole_half_does() {
        let root = models_root().unwrap();
        let mut state = 9_u32;
        let audio: Vec<f32> = (0..16_000 * 4 + 1_000)
            .map(|i| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (state >> 8) as f32 / (1 << 24) as f32 - 0.5;
                let tone = (i as f32 * 0.07).sin() * if (i / 8_000) % 2 == 0 { 0.4 } else { 0.0 };
                noise * 0.05 + tone
            })
            .collect();
        let whole = SileroVad::load(&root).unwrap().chunk_probabilities(&audio);
        let mut stream = SileroStream::new(SileroVad::load(&root).unwrap());
        let streamed: Vec<f32> = audio
            .chunks(silero::CHUNK_SAMPLES)
            .map(|chunk| stream.score(chunk))
            .collect();
        assert_eq!(streamed, whole);
    }
}
