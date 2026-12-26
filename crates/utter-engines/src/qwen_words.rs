//! Qwen3-ASR 1.7B (8-bit, MLX) for a meeting's words, run by `utter-asr-helper`
//! (`native/asr-helper/`, macOS only): started on demand like the `llama-server` helper, it
//! loads the model from the models folder and reads one piece of a turn per `/transcribe`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use utter_core::models::helper_launch::HelperModel;

use crate::models::{self, FileSet, ModelError, ModelSpec};

/// The id `meeting_words_model` and `utter models pull` use.
pub const MODEL_ID: &str = "qwen3-asr-1.7b-8bit";
/// The name the meeting record and Settings show.
pub const LABEL: &str = "Qwen3-ASR 1.7B";
/// The Hugging Face repository the model comes from; the helper's library names it too.
pub const REPOSITORY: &str = "aufklarer/Qwen3-ASR-1.7B-MLX-8bit";
/// The commit the files are pinned at.
const REVISION: &str = "e5450a26d1fd417c45fc9c405651ddc3180a27a6";
/// The longest piece read in one go: 15 s. Past it the helper's library escalates to a slower
/// decoding path meant for long audio.
pub const LIMIT_SAMPLES: usize = 15 * 16_000;
/// How long loading the 2.5 GB model may take before `/health` answers.
pub const READY_TIMEOUT: Duration = Duration::from_secs(120);
/// How long one piece may take: the worst seen is about 3 s for 20 s of audio.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// The repository's file `$name` at [`REVISION`].
macro_rules! at_revision {
    ($name:literal) => {
        concat!(
            "https://huggingface.co/aufklarer/Qwen3-ASR-1.7B-MLX-8bit/resolve/",
            "e5450a26d1fd417c45fc9c405651ddc3180a27a6/",
            $name
        )
    };
}

/// The model as `utter models list` and Settings show it: `url` is its page, `sha256` the pinned
/// commit, the size all [`FILES`] together.
pub const MODEL: ModelSpec = ModelSpec {
    id: MODEL_ID,
    label: LABEL,
    detail: "Writes each meeting\u{2019}s words after the call: Hindi in Devanagari, English in Latin. Mac only. 2.5 GB.",
    url: "https://huggingface.co/aufklarer/Qwen3-ASR-1.7B-MLX-8bit",
    sha256: REVISION,
    size_bytes: FILES[0].size_bytes
        + FILES[1].size_bytes
        + FILES[2].size_bytes
        + FILES[3].size_bytes
        + FILES[4].size_bytes
        + FILES[5].size_bytes,
    chunk_ms: 0,
};

/// The files the helper reads, each pinned by size and SHA-256; `id` is the file's name.
pub const FILES: [ModelSpec; 6] = [
    file(
        "model.safetensors",
        at_revision!("model.safetensors"),
        "bf304b009cc7eca79283056f787b44c952d24ac22cec787b39732bba3c23c13c",
        2_463_307_541,
    ),
    file(
        "model.safetensors.index.json",
        at_revision!("model.safetensors.index.json"),
        "0a5d0ec11188602242ff81a9969883d0fdeb98cd5d85cd1413089d897c201af5",
        78_968,
    ),
    file(
        "config.json",
        at_revision!("config.json"),
        "1b76b3b6c655fc54595da025f7a96474ad9fa86363303fbdd61a7d8483ccfaf7",
        7_188,
    ),
    file(
        "vocab.json",
        at_revision!("vocab.json"),
        "ca10d7e9fb3ed18575dd1e277a2579c16d108e32f27439684afa0e10b1440910",
        2_776_833,
    ),
    file(
        "merges.txt",
        at_revision!("merges.txt"),
        "8831e4f1a044471340f7c0a83d7bd71306a5b867e95fd870f74d0c5308a904d5",
        1_671_853,
    ),
    file(
        "tokenizer_config.json",
        at_revision!("tokenizer_config.json"),
        "4942d005604266809309cabc9f4e9cb89ce855d59b14681fdc0e1cc62ea26c4c",
        12_487,
    ),
];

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
        chunk_ms: 0,
    }
}

const FILE_SET: FileSet = FileSet {
    model: &MODEL,
    files: &FILES,
    marker: "utter-x-revision",
};

/// The model's folder in the models folder.
pub fn model_dir(models_dir: &Path) -> PathBuf {
    models::model_dir(models_dir, &MODEL)
}

/// Whether every file is in the models folder, checked whole when it was downloaded.
pub fn is_installed(models_dir: &Path) -> bool {
    FILE_SET.is_installed(models_dir)
}

/// Downloads the files into the model's folder, as [`FileSet::download`].
pub fn download(
    models_dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
    cancel: &AtomicBool,
) -> Result<(), ModelError> {
    FILE_SET.download(models_dir, progress, cancel)
}

/// Deletes the model's folder, downloaded or partly.
pub fn remove(models_dir: &Path) -> Result<(), ModelError> {
    match fs::remove_dir_all(model_dir(models_dir)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(ModelError::Disk(error.to_string()))
        }
        _ => Ok(()),
    }
}

/// The model as the helper process runs it: `model_file` is the folder's `config.json`, so the
/// helper's start checks the download is there.
pub fn helper_model(models_dir: &Path) -> HelperModel {
    HelperModel {
        id: MODEL_ID.to_owned(),
        model_file: model_dir(models_dir)
            .join("config.json")
            .to_string_lossy()
            .into_owned(),
        draft_file: None,
        drafts_from_prompt: false,
        context_tokens: 0,
        swa_full: false,
        no_repeat_penalty: false,
    }
}

/// `utter-asr-helper serve` for `model` on `port`, loopback only.
pub fn arguments(model: &HelperModel, port: u16) -> Vec<String> {
    let dir = Path::new(&model.model_file).parent().map_or_else(
        || model.model_file.clone(),
        |d| d.to_string_lossy().into_owned(),
    );
    [
        "serve",
        "--model-dir",
        &dir,
        "--model-id",
        REPOSITORY,
        "--host",
        "127.0.0.1",
        "--port",
        &port.to_string(),
    ]
    .iter()
    .map(|a| (*a).to_owned())
    .collect()
}

/// The words Qwen3-ASR is given as its context text: the meeting's terms (the person's Words and
/// the invitees' names), comma-separated; `None` when there are none.
pub fn context(terms: &[String]) -> Option<String> {
    (!terms.is_empty()).then(|| terms.join(", "))
}

/// The text of `samples` (16 kHz mono), read by the helper on `port` with `context`
/// ([`context`]), in Latin and Devanagari letters only ([`in_meeting_scripts`]). A read that
/// is the context written back ([`echoes_context`]) is read again without it.
pub fn read(
    client: &reqwest::blocking::Client,
    port: u16,
    samples: &[f32],
    context: Option<&str>,
) -> Result<String, String> {
    let text = read_with(client, port, samples, context)?;
    match context {
        Some(context) if echoes_context(&text, context) => {
            tracing::info!(
                words = text.split_whitespace().count(),
                "the piece read back the words it was given, so it is read again without them"
            );
            read_with(client, port, samples, None)
        }
        _ => Ok(text),
    }
}

/// The fewest of the context's terms a read holds when it is the context written back.
const ECHO_TERMS: usize = 3;

/// Whether `text` is `context` ([`context`]) written back rather than what was said: it holds
/// at least [`ECHO_TERMS`] different terms of it, and they make up at least half its words. On
/// a piece with little or unclear speech, Qwen can write out the terms it was given ("K01,
/// Velmora, TRS, KIT, K03, K02, PQ, Claude, API"); speech that names a few of them among other
/// words is kept.
pub fn echoes_context(text: &str, context: &str) -> bool {
    let words: Vec<String> = text.split_whitespace().filter_map(bare_word).collect();
    let mut covered = vec![false; words.len()];
    let mut found = 0;
    for term in context.split(", ") {
        let term: Vec<String> = term.split_whitespace().filter_map(bare_word).collect();
        if term.is_empty() || term.len() > words.len() {
            continue;
        }
        let mut seen = false;
        for start in 0..=words.len() - term.len() {
            if words[start..start + term.len()] == term[..] {
                covered[start..start + term.len()].fill(true);
                seen = true;
            }
        }
        found += usize::from(seen);
    }
    let covered = covered.iter().filter(|&&c| c).count();
    found >= ECHO_TERMS && covered * 2 >= words.len()
}

/// `word` lower-cased, without the punctuation around it; `None` when nothing is left.
fn bare_word(word: &str) -> Option<String> {
    let bare = word.trim_matches(|c: char| !c.is_alphanumeric());
    (!bare.is_empty()).then(|| bare.to_lowercase())
}

/// [`read`] once, with `context` when there is one.
fn read_with(
    client: &reqwest::blocking::Client,
    port: u16,
    samples: &[f32],
    context: Option<&str>,
) -> Result<String, String> {
    let body: Vec<u8> = samples
        .iter()
        .flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())
        .collect();
    let mut request = client
        .post(format!("http://127.0.0.1:{port}/transcribe"))
        .timeout(READ_TIMEOUT)
        .body(body);
    if let Some(context) = context {
        request = request.header("X-Utter-Context", percent_encoded(context));
    }
    let response = request
        .send()
        .map_err(|e| format!("{LABEL} did not answer: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("{LABEL} answered {}", response.status()));
    }
    let body = response
        .text()
        .map_err(|e| format!("{LABEL}'s answer did not read: {e}"))?;
    let reply: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("{LABEL}'s answer did not read: {e}"))?;
    reply["text"]
        .as_str()
        .map(in_meeting_scripts)
        .ok_or_else(|| format!("{LABEL}'s answer had no text"))
}

/// `text` with every byte but ASCII letters, digits and `-._~` written `%XX`: a header carries
/// only ASCII, and the helper decodes it.
fn percent_encoded(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// `text` with every letter outside Latin and Devanagari taken out, and empty when no letter or
/// digit is left. With the language on auto, Qwen writes a short "ah" or "hmm" in another
/// script ("啊。", "嗯。"); a meeting's words are Hindi and English.
pub fn in_meeting_scripts(text: &str) -> String {
    text.split_whitespace()
        .map(|word| {
            word.chars()
                .filter(|c| !c.is_alphabetic() || is_latin_or_devanagari(*c))
                .collect::<String>()
        })
        // A word that was only another script's letters leaves its punctuation behind.
        .filter(|word| word.chars().any(char::is_alphanumeric))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Latin letters, with accents (U+00C0 to U+024F), and Devanagari (U+0900 to U+097F); marks
/// count, so a Devanagari vowel sign stays with its letter.
fn is_latin_or_devanagari(c: char) -> bool {
    c.is_ascii_alphabetic() || matches!(c, '\u{00C0}'..='\u{024F}' | '\u{0900}'..='\u{097F}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_the_folder_its_config_is_in() {
        let model = helper_model(Path::new("/m"));
        let args = arguments(&model, 4000);
        assert_eq!(args[0], "serve");
        assert_eq!(Path::new(&args[2]), Path::new("/m/qwen3-asr-1.7b-8bit"));
        assert_eq!(args.last().map(String::as_str), Some("4000"));
    }

    /// A read that is the terms written back is caught; speech that names a few of them is not.
    #[test]
    fn a_read_of_the_terms_given_is_told_from_speech_naming_some() {
        let context = "K01, Velmora, TRS, KIT, K03, K02, PQ, Claude, API, Elena Maria Costa";
        // The terms alone, and with a few words round them.
        assert!(echoes_context(
            "K01, Velmora, TRS, KIT, K03, K02, PQ, Claude, API",
            context
        ));
        assert!(echoes_context(
            "Go on, K01, Velmora, TRS, KIT, K03, K02, PQ, Claude, API, API again.",
            context
        ));
        assert!(echoes_context("elena maria costa, velmora. TRS", context));
        assert!(!echoes_context(
            "we will be sending it on to the TRS desk through the API, correct?",
            context
        ));
        assert!(!echoes_context(
            "so the KIT list goes to TRS and then K03 reads it out every other week",
            context
        ));
        assert!(
            !echoes_context("API, TRS", context),
            "fewer than three terms"
        );
        assert!(!echoes_context("", context));
        assert!(
            !echoes_context("Velmoraite TRSs APIs", context),
            "whole words only"
        );
    }

    #[test]
    fn the_context_is_the_terms_and_goes_as_ascii() {
        assert_eq!(context(&[]), None);
        let terms = ["FDE".to_owned(), "Priya".to_owned(), "llama.cpp".to_owned()];
        assert_eq!(context(&terms).as_deref(), Some("FDE, Priya, llama.cpp"));
        assert_eq!(percent_encoded("FDE, llama.cpp"), "FDE%2C%20llama.cpp");
        assert_eq!(
            percent_encoded("माया"),
            "%E0%A4%AE%E0%A4%BE%E0%A4%AF%E0%A4%BE"
        );
    }

    #[test]
    fn keeps_hindi_and_english_only() {
        assert_eq!(in_meeting_scripts("啊。"), "");
        assert_eq!(in_meeting_scripts("嗯。"), "");
        assert_eq!(in_meeting_scripts("Okay 嗯, add कर दो."), "Okay add कर दो.");
        assert_eq!(
            in_meeting_scripts("टोकरी में माया का सेब add कर दो that's enough"),
            "टोकरी में माया का सेब add कर दो that's enough"
        );
        assert_eq!(in_meeting_scripts("café, 5 pm"), "café, 5 pm");
    }
}
