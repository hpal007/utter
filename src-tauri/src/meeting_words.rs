//! The `utter-asr-helper` process that writes a meeting's words with Qwen3-ASR when
//! `meeting_words_model` picks it (spec-qwen-words.md): started by the Words stage, stopped once
//! the stage is done, and at quit.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use utter_engines::qwen_words;
use utter_engines::{cleanup, helper};

#[derive(Debug)]
pub struct WordsHelper {
    helper: Mutex<helper::Helper>,
    /// The helper's pid file and binary, to stop it at quit while the Words stage holds `helper`.
    pid_file: PathBuf,
    binary: PathBuf,
    client: reqwest::blocking::Client,
    /// Utter is quitting: the helper is not started again.
    exiting: AtomicBool,
}

impl WordsHelper {
    /// The helper among the app's resources, with its pid file in `data_dir`.
    pub fn new(resource_dir: Option<&Path>, data_dir: &Path) -> Arc<Self> {
        let binary = binary(resource_dir);
        let pid_file = data_dir.join("meeting-words-helper.pid");
        let process = helper::Helper::named(
            "meeting words",
            qwen_words::READY_TIMEOUT,
            binary.clone(),
            pid_file.clone(),
        )
        .with_arguments(qwen_words::arguments);
        Arc::new(Self {
            helper: Mutex::new(process),
            pid_file,
            binary,
            client: cleanup::client(),
            exiting: AtomicBool::new(false),
        })
    }

    /// The helper serving the model in `models_dir`, started and loaded if it is not; else why.
    pub fn start(&self, models_dir: &Path) -> Result<u16, String> {
        if !cfg!(target_os = "macos") {
            return Err(format!("{} runs on macOS only.", qwen_words::LABEL));
        }
        if !qwen_words::is_installed(models_dir) {
            return Err(format!(
                "{} is not downloaded: `utter models pull {}`.",
                qwen_words::LABEL,
                qwen_words::MODEL_ID
            ));
        }
        self.lock()
            .ensure(&qwen_words::helper_model(models_dir))
            .map_err(|e| format!("{} could not start: {e}.", qwen_words::LABEL))
    }

    /// The text of one piece, read by the helper on `port` with `context` ([`qwen_words::context`]).
    pub fn read(
        &self,
        port: u16,
        samples: &[f32],
        context: Option<&str>,
    ) -> Result<String, String> {
        qwen_words::read(&self.client, port, samples, context)
    }

    /// The helper stopped and started afresh, after a read that failed.
    pub fn restart(&self, models_dir: &Path) -> Result<u16, String> {
        if self.exiting.load(Ordering::SeqCst) {
            return Err("Utter is quitting.".into());
        }
        self.stop();
        self.start(models_dir)
    }

    /// Stops the helper for good, as Utter quits.
    pub fn quit(&self) {
        self.exiting.store(true, Ordering::SeqCst);
        self.stop();
    }

    /// Stops the helper, without waiting for a read under way.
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

/// `helpers/asr/utter-asr-helper` among the app's resources, beside its resource bundles (MLX's
/// Metal shaders); in a development build without them, the copy `make asr-helper` built, by a path
/// only those builds hold. With no resources folder known, an empty path, which is never a file.
fn binary(resource_dir: Option<&Path>) -> PathBuf {
    let bundled = resource_dir.map(|dir| dir.join("helpers").join("asr").join("utter-asr-helper"));
    #[cfg(debug_assertions)]
    if !bundled.as_ref().is_some_and(|path| path.is_file()) {
        return Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../vendor/asr-helper/macos/utter-asr-helper");
    }
    bundled.unwrap_or_default()
}
