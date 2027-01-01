//! Speaker diarization of a meeting's far side with NVIDIA's Nemotron 3 Diarization: who spoke
//! when, up to eight voices, every 10 ms. Runs NealCaren's ONNX export (`embed.onnx` stacks and
//! projects the features, `step_int8.onnx` is the int8 encoder and head) through the ONNX Runtime
//! that sherpa-onnx links. Features are in `mel`, the speaker cache in `cache`; the frames become
//! turns in `utter_core::meetings::speaker_activity`.

mod cache;
mod mel;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;

use utter_core::meetings::slicing::Sample;

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::TensorRef;

use crate::models::{self, FileSet, ModelError, ModelSpec};
use cache::{DIM, Geometry, SpeakerCache};
use mel::{MELS, Mel};

pub use cache::SLOTS;

/// Mel frames per encoder frame.
const SUBSAMPLING: usize = 8;
/// The model card's offline preset, in 80 ms encoder frames: 340 per step with 40 of look-ahead,
/// a FIFO of 40 moved 300 at a time, a cache of 264.
const CHUNK: usize = 340;
const RIGHT_CONTEXT: usize = 40;
const GEOMETRY: Geometry = Geometry {
    cache_len: 264,
    fifo_len: 40,
    update_period: 300,
};
/// Encoder frames embedded at a time, so a long half's features are never held whole.
const EMBED_BLOCK: usize = 4096;

/// The Hugging Face commit the files are pinned at.
const REVISION: &str = "46642c09b3bd014c5ceb19d20524fa2f1dc27dee";

/// The diarizer as `utter models list` shows it: `url` is the export's page, `sha256` the pinned
/// commit, the size all [`FILES`] together. Downloaded by `utter models pull`, never by a meeting.
pub const MODEL: ModelSpec = ModelSpec {
    id: "nemotron-3-diarization",
    label: LABEL,
    detail: "Tells the far side's voices apart in a meeting, up to eight. 106 MB.",
    url: "https://huggingface.co/NealCaren/Nemotron-3-Diarization-ONNX",
    sha256: REVISION,
    size_bytes: STEP.size_bytes + EMBED.size_bytes + FILTERS.size_bytes + SILENCE.size_bytes,
    chunk_ms: 10,
};

/// The export's file `$name` at [`REVISION`].
macro_rules! at_revision {
    ($name:literal) => {
        concat!(
            "https://huggingface.co/NealCaren/Nemotron-3-Diarization-ONNX/resolve/",
            "46642c09b3bd014c5ceb19d20524fa2f1dc27dee/",
            $name
        )
    };
}

const STEP: ModelSpec = file(
    "step_int8.onnx",
    at_revision!("step_int8.onnx"),
    "1f18a5aed4909677d3618c9e6ed6e3003720b6d6e766f0f8b337aa4fcb0a9d2a",
    103_325_385,
);
const EMBED: ModelSpec = file(
    "embed.onnx",
    at_revision!("embed.onnx"),
    "2e8796e42286abe2e2d7d44a97fab7e5a7d06b2d4cbee82a3a0f730cfff84a33",
    2_102_458,
);
const FILTERS: ModelSpec = file(
    "mel_filters.bin",
    at_revision!("mel_filters.bin"),
    "bce5ec5f194a5913f6508cee5a85512e7bad2352db8fc28f5c6ff75af8b09137",
    131_584,
);
const SILENCE: ModelSpec = file(
    "silence_embeds.bin",
    at_revision!("silence_embeds.bin"),
    "d4417b3c0eabdf7c47032fac2b5b5a7ee83d819a6ddda8fd8eaf74e2b5cc4ac7",
    2_048,
);

/// The files the diarizer reads, each pinned by size and SHA-256; `id` is the file's name.
pub const FILES: [ModelSpec; 4] = [STEP, EMBED, FILTERS, SILENCE];

const LABEL: &str = "Nemotron 3 Diarization";

const fn file(
    name: &'static str,
    url: &'static str,
    sha256: &'static str,
    size_bytes: u64,
) -> ModelSpec {
    ModelSpec {
        id: name,
        label: LABEL,
        detail: "",
        url,
        sha256,
        size_bytes,
        chunk_ms: 10,
    }
}

/// The marker's name stays as is, since renaming it would make every install check its files again.
const FILE_SET: FileSet = FileSet {
    model: &MODEL,
    files: &FILES,
    marker: "utter-x-revision",
};

/// The diarizer's folder under the models folder `root`.
pub fn model_dir(root: &Path) -> PathBuf {
    models::model_dir(root, &MODEL)
}

/// Whether every file is in `root`, checked whole when it was downloaded.
pub fn is_installed(root: &Path) -> bool {
    FILE_SET.is_installed(root)
}

/// Downloads the files into `root`'s diarizer folder, as [`FileSet::download`].
pub fn download(
    root: &Path,
    progress: &mut dyn FnMut(u64, u64),
    cancel: &AtomicBool,
) -> Result<(), ModelError> {
    FILE_SET.download(root, progress, cancel)
}

#[derive(Debug, thiserror::Error)]
pub enum DiarizerError {
    #[error("Nemotron 3 Diarization is not downloaded")]
    NotDownloaded,
    #[error("Nemotron 3 Diarization could not be loaded: {0}")]
    Load(String),
    #[error("Nemotron 3 Diarization failed: {0}")]
    Run(String),
    #[error("Nemotron 3 Diarization was stopped: what it read is no longer wanted")]
    Stopped,
}

/// What the model heard: `probabilities[frame * SLOTS + slot]`, one frame per 10 ms, slots in the
/// order voices first appear.
#[derive(Debug, Clone, Default)]
pub struct Activity {
    pub probabilities: Vec<f32>,
    pub frames: usize,
}

/// The loaded diarizer. Owned by one thread at a time.
pub struct Diarizer {
    embed: Session,
    step: Session,
    mel: Mel,
    silence: Vec<f32>,
}

impl std::fmt::Debug for Diarizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Diarizer").finish_non_exhaustive()
    }
}

impl Diarizer {
    /// Loads the files from `root` (never downloads), the step reading at `threads`.
    pub fn load(root: &Path, threads: usize) -> Result<Self, DiarizerError> {
        if !is_installed(root) {
            return Err(DiarizerError::NotDownloaded);
        }
        let env = linked_runtime()?;
        let dir = model_dir(root);
        let filters = floats(&dir.join(FILTERS.id))?;
        let mel = Mel::new(filters)
            .ok_or_else(|| DiarizerError::Load("the mel filterbank is the wrong size".into()))?;
        let silence = floats(&dir.join(SILENCE.id))?;
        if silence.len() != DIM {
            return Err(DiarizerError::Load(
                "the silence embedding is the wrong size".into(),
            ));
        }
        let session = |name: &str, threads: usize| -> Result<Session, DiarizerError> {
            Session::builder(env)
                .and_then(|b| Ok(b.with_optimization_level(GraphOptimizationLevel::Level3)?))
                .and_then(|b| Ok(b.with_intra_threads(threads)?))
                .and_then(|mut b| b.commit_from_file(dir.join(name)))
                .map_err(|e| DiarizerError::Load(format!("{name}: {e}")))
        };
        Ok(Self {
            embed: session(EMBED.id, 1)?,
            step: session(STEP.id, threads.max(1))?,
            mel,
            silence,
        })
    }

    /// Who spoke when in 16 kHz mono `samples`, read as the model streams them: a step of
    /// [`CHUNK`] encoder frames at a time against the speaker cache.
    pub fn activity<S: Sample>(&mut self, samples: &[S]) -> Result<Activity, DiarizerError> {
        self.activity_as_read(samples, &mut |_| true)
    }

    /// [`Self::activity`], giving `read` each step's probabilities, `[frames * SLOTS]`, in order
    /// as soon as the step is read: they are final, as later steps never change them. Their
    /// frames start where the last step's ended. When `read` answers false, nothing more is
    /// read: [`DiarizerError::Stopped`].
    pub fn activity_as_read<S: Sample>(
        &mut self,
        samples: &[S],
        read: &mut dyn FnMut(&[f32]) -> bool,
    ) -> Result<Activity, DiarizerError> {
        let mel_frames = Mel::frame_count(samples.len());
        if mel_frames == 0 {
            return Ok(Activity::default());
        }
        let frames = mel_frames.div_ceil(SUBSAMPLING);
        let mut embeds = Vec::with_capacity(frames * DIM);
        let limit = mel_frames * SLOTS;
        let per_frame = SUBSAMPLING * SLOTS;
        let mut cache = SpeakerCache::new(GEOMETRY, self.silence.clone());
        let mut probabilities = Vec::with_capacity(frames * per_frame);
        let mut input = Vec::new();
        let mut pooled = Vec::new();
        for start in (0..frames).step_by(CHUNK) {
            let end = (start + CHUNK).min(frames);
            let ahead = (end + RIGHT_CONTEXT).min(frames);
            self.embed_up_to(samples, mel_frames, &mut embeds, ahead)?;
            input.clear();
            input.extend(cache.frames());
            input.extend_from_slice(&embeds[start * DIM..ahead * DIM]);
            let rows = input.len() / DIM;
            let outputs = self
                .step
                .run(ort::inputs![
                    "embeds" => TensorRef::from_array_view(([1, rows, DIM], input.as_slice())).map_err(run_error)?
                ])
                .map_err(run_error)?;
            let (_, logits) = outputs["logits"]
                .try_extract_tensor::<f32>()
                .map_err(run_error)?;
            if logits.len() != rows * per_frame {
                return Err(DiarizerError::Run(format!(
                    "the step gave {} values for {rows} frames",
                    logits.len()
                )));
            }
            // The chunk's own frames at 10 ms are the answer; the cache scores by their 80 ms mean.
            let first = cache.len() * per_frame;
            let before = probabilities.len();
            probabilities.extend(
                logits[first..first + (end - start) * per_frame]
                    .iter()
                    .map(|&l| sigmoid(l)),
            );
            // The last step's frames past the audio are not given, as they are cut below.
            if !read(&probabilities[before.min(limit)..probabilities.len().min(limit)]) {
                return Err(DiarizerError::Stopped);
            }
            pooled.clear();
            for row in logits.chunks_exact(per_frame) {
                for slot in 0..SLOTS {
                    let sum: f32 = (0..SUBSAMPLING)
                        .map(|k| sigmoid(row[k * SLOTS + slot]))
                        .sum();
                    pooled.push(sum / SUBSAMPLING as f32);
                }
            }
            drop(outputs);
            cache.update(&input, &pooled, end - start);
        }
        probabilities.truncate(limit);
        Ok(Activity {
            frames: probabilities.len() / SLOTS,
            probabilities,
        })
    }

    /// `embeds` extended, a block at a time, until it holds the embeddings of the first `frames`
    /// encoder frames (of `ceil(mel_frames / 8)`); each depends only on its own eight feature
    /// frames, so blocks give the whole half's result, and a step can start before the rest are
    /// read.
    fn embed_up_to<S: Sample>(
        &mut self,
        samples: &[S],
        mel_frames: usize,
        embeds: &mut Vec<f32>,
        frames: usize,
    ) -> Result<(), DiarizerError> {
        let all = mel_frames.div_ceil(SUBSAMPLING);
        while embeds.len() / DIM < frames {
            let start = embeds.len() / DIM;
            // Whole blocks, as when every embedding was read at once.
            let end = (start + EMBED_BLOCK).min(all);
            let (first, last) = (start * SUBSAMPLING, (end * SUBSAMPLING).min(mel_frames));
            let features = self.mel.features(samples, first, last);
            let outputs = self
                .embed
                .run(ort::inputs![
                    "features" => TensorRef::from_array_view(([1, last - first, MELS], features.as_slice())).map_err(run_error)?
                ])
                .map_err(run_error)?;
            let (_, block) = outputs["embeds"]
                .try_extract_tensor::<f32>()
                .map_err(run_error)?;
            if block.len() != (end - start) * DIM {
                return Err(DiarizerError::Run(format!(
                    "the embedder gave {} values for {} frames",
                    block.len(),
                    end - start
                )));
            }
            embeds.extend_from_slice(block);
        }
        Ok(())
    }
}

/// Points `ort` at the ONNX Runtime that sherpa-onnx links, so one runtime serves both, and builds
/// the one `ort` environment the process may have, once. It lives for the process: ONNX Runtime keeps
/// one `OrtEnv` per process, every session holds a handle to it, and `ort` refuses a second
/// environment even after the first is dropped, so a diarizer loaded again reuses this one.
fn linked_runtime() -> Result<&'static Environment, DiarizerError> {
    static ENV: OnceLock<Result<Environment, String>> = OnceLock::new();
    ENV.get_or_init(|| {
        // SAFETY: `OrtGetApiBase` is ONNX Runtime's own entry point, linked into this binary by
        // sherpa-onnx-sys; it returns a pointer to a static table that lives as long as the
        // process, and `GetApi` returns null for a version the runtime does not have.
        let api = unsafe {
            let base = ort::sys::OrtGetApiBase();
            if base.is_null() {
                None
            } else {
                ((*base).GetApi)(ort::sys::ORT_API_VERSION)
                    .as_ref()
                    .cloned()
            }
        };
        let Some(api) = api else {
            return Err(format!(
                "the linked ONNX Runtime has no API version {}",
                ort::sys::ORT_API_VERSION
            ));
        };
        ort::set_api(api);
        ort::init()
            .with_name("utter")
            .build()
            .map_err(|e| format!("the ONNX Runtime environment: {e}"))
    })
    .as_ref()
    .map_err(|e| DiarizerError::Load(e.clone()))
}

/// A little-endian f32 file.
fn floats(path: &Path) -> Result<Vec<f32>, DiarizerError> {
    let bytes =
        fs::read(path).map_err(|e| DiarizerError::Load(format!("{}: {e}", path.display())))?;
    Ok(bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&b| f32::from_le_bytes(b))
        .collect())
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

fn run_error(error: impl std::fmt::Display) -> DiarizerError {
    DiarizerError::Run(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_listed_size_is_the_files_together() {
        assert_eq!(
            MODEL.size_bytes,
            FILES.iter().map(|f| f.size_bytes).sum::<u64>()
        );
        assert!(
            FILES
                .iter()
                .all(|f| f.url.ends_with(f.id) && f.url.contains(REVISION))
        );
    }

    #[test]
    fn nothing_downloaded_is_not_installed_and_does_not_load() {
        let root = std::env::temp_dir().join("utter-no-diarizer");
        assert!(!is_installed(&root));
        assert!(matches!(
            Diarizer::load(&root, 1),
            Err(DiarizerError::NotDownloaded)
        ));
    }
}
