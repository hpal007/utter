//! The local meeting summary model, run on the `llama-server` helper: Gemma 4 E4B and its
//! multi-token-prediction drafter, with download and removal.

use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use utter_core::models::helper_launch::{HelperModel, MEETING_SUMMARY_CONTEXT_TOKENS};

use crate::models::{self, ModelError, ModelSpec};

/// The model's id in the `meeting_summary` setting and `utter models`.
pub const ID: &str = "gemma-4-e4b";
pub const NAME: &str = "Gemma 4 E4B";

/// Google's quantization-aware 4-bit Gemma 4 E4B as ggml-org converts it, at a pinned commit.
pub const MODEL: ModelSpec = ModelSpec {
    id: ID,
    label: NAME,
    detail: "Writes meeting summaries on this computer, offline. English and Hindi. 4.65 GB with \
             its drafter.",
    url: "https://huggingface.co/ggml-org/gemma-4-E4B-it-GGUF/resolve/\
          b8093469224f83f5c38f691eb906c380e9e63114/gemma-4-E4B-it-Q4_0.gguf",
    sha256: "a555b900214b477d8880e7832e0b8925e139b0159640036b09fe472b6f2097f2",
    size_bytes: 4_590_807_392,
    chunk_ms: 0,
};

/// The drafter the helper guesses ahead with (`--spec-type draft-mtp`).
pub const DRAFTER: ModelSpec = ModelSpec {
    id: "gemma-4-e4b-drafter",
    label: "Gemma 4 E4B drafter",
    detail: "",
    url: "https://huggingface.co/ggml-org/gemma-4-E4B-it-GGUF/resolve/\
          b8093469224f83f5c38f691eb906c380e9e63114/mtp-gemma-4-E4B-it-Q4_0.gguf",
    sha256: "d19a11e4fd5019967d9296f77f4d3e139c8903909f70c3a9cf009c9af4b9b88d",
    size_bytes: 59_678_240,
    chunk_ms: 0,
};

const MODEL_FILE: &str = "gemma-4-E4B-it-Q4_0.gguf";
const DRAFTER_FILE: &str = "mtp-gemma-4-E4B-it-Q4_0.gguf";

/// Both files, in the order they are downloaded, with their names in the models folder.
const FILES: [(&ModelSpec, &str); 2] = [(&MODEL, MODEL_FILE), (&DRAFTER, DRAFTER_FILE)];

/// Both files together.
pub fn size_bytes() -> u64 {
    MODEL.size_bytes + DRAFTER.size_bytes
}

/// Whether both files are in `root` at their pinned sizes; their SHA-256 was checked when they
/// were downloaded.
pub fn is_downloaded(root: &Path) -> bool {
    FILES
        .iter()
        .all(|(spec, name)| fs::metadata(root.join(name)).is_ok_and(|m| m.len() == spec.size_bytes))
}

/// What the helper runs: the model, its drafter and the summary's context.
pub fn helper_model(root: &Path) -> HelperModel {
    HelperModel {
        id: ID.to_owned(),
        model_file: path(root, MODEL_FILE),
        draft_file: Some(path(root, DRAFTER_FILE)),
        drafts_from_prompt: false,
        context_tokens: MEETING_SUMMARY_CONTEXT_TOKENS,
        swa_full: false,
        no_repeat_penalty: false,
    }
}

fn path(root: &Path, name: &str) -> String {
    root.join(name).to_string_lossy().into_owned()
}

/// Downloads both files into `root`, skipping one already there at its size, each checked
/// against its SHA-256. Reports `(bytes so far, total)` over both; blocking.
pub fn download(
    root: &Path,
    progress: &mut dyn FnMut(u64, u64),
    cancel: &AtomicBool,
) -> Result<(), ModelError> {
    let total = size_bytes();
    let mut finished_bytes = 0;
    for (spec, name) in FILES {
        let target = root.join(name);
        if fs::metadata(&target).is_ok_and(|m| m.len() == spec.size_bytes) {
            finished_bytes += spec.size_bytes;
            progress(finished_bytes, total);
            continue;
        }
        models::download_file(
            root,
            spec,
            name,
            &mut |done, _| progress(finished_bytes + done, total),
            cancel,
        )?;
        finished_bytes += spec.size_bytes;
    }
    Ok(())
}

/// Deletes both files and any partial download of them.
pub fn remove(root: &Path) -> Result<(), ModelError> {
    for (spec, name) in FILES {
        remove_file(&root.join(name))?;
        models::remove_partial(root, spec)?;
    }
    Ok(())
}

fn remove_file(path: &Path) -> Result<(), ModelError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(ModelError::Disk(error.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `name` in the models folder `/m`, joined as this OS joins paths.
    fn in_m(name: &str) -> String {
        Path::new("/m").join(name).to_string_lossy().into_owned()
    }

    #[test]
    fn the_helper_runs_gemma_with_its_drafter_from_the_models_folder() {
        let model = helper_model(Path::new("/m"));
        assert_eq!(model.id, "gemma-4-e4b");
        assert_eq!(model.model_file, in_m("gemma-4-E4B-it-Q4_0.gguf"));
        assert_eq!(
            model.draft_file.as_deref(),
            Some(in_m("mtp-gemma-4-E4B-it-Q4_0.gguf").as_str())
        );
        assert_eq!(model.context_tokens, 16_384);
        assert_eq!(size_bytes(), 4_650_485_632);
    }

    #[test]
    fn a_file_at_another_size_is_not_downloaded() {
        let dir = std::env::temp_dir().join(format!("utter-gemma-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("dir");
        assert!(!is_downloaded(&dir));
        fs::write(dir.join(MODEL_FILE), b"short").expect("write");
        fs::write(dir.join(DRAFTER_FILE), b"short").expect("write");
        assert!(!is_downloaded(&dir));
        remove(&dir).expect("removed");
        assert!(!dir.join(MODEL_FILE).exists());
        fs::remove_dir_all(&dir).expect("cleaned");
    }
}
