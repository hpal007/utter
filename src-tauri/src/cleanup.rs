//! Dictation cleanup: rewrites the transcript on the app's own `llama-server` helper or at a
//! cloud provider with the person's key. The helper starts at launch and keeps running while it
//! is the first choice. When the first choice cannot clean, the fallback named under "If it
//! can't" is asked; with none, or when it fails too, the words go as heard.

use crate::settings::{CleanupEngine, Settings, SettingsStore};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use utter_core::context::activity;
use utter_core::dictation::{added_content, cleanup_timeout, kept_content};
use utter_core::models::cleanup_catalog::AddedModel;
use utter_core::models::cleanup_model::{self, CleanupProfile};
use utter_core::models::engine_label;
use utter_core::models::engine_policy::{self, CleanupFailure, StageSource};
use utter_core::models::helper_launch::HelperModel;
use utter_core::providers;
use utter_core::style::cleanup_check::{self, Rejection};
use utter_core::style::{AppCategory, cleanup_request, prompts};
use utter_engines::{cleanup, cleanup_model as downloaded, helper};
use utter_platform::secrets;

/// How often the idle check runs.
const IDLE_CHECK: Duration = Duration::from_secs(30);
/// A helper that is not the first choice (a fallback, or one Settings no longer names) is
/// stopped after this long unused.
const IDLE_STOP: Duration = Duration::from_secs(600);
/// Time limit for the Cursor Context request.
const CONTEXT_TIMEOUT: Duration = Duration::from_secs(20);
const CONTEXT_TEMPERATURE: f64 = 0.2;
/// How often a loading helper is polled for readiness.
const READY_POLL: Duration = Duration::from_millis(100);

/// What cleanup did with one dictation.
#[derive(Debug)]
pub struct Outcome {
    /// The text to deliver: the model's, or the words as heard.
    pub text: String,
    /// Why the words were delivered as heard, when cleanup was asked for and did not land.
    pub failure: Option<String>,
    pub milliseconds: u64,
    /// What produced the text, as History records it; a fallback that took over carries the
    /// first choice's fallback marker.
    pub engine: String,
}

/// What the dictionary and the screen add to a cloud model's request.
#[derive(Debug, Clone, Default)]
pub struct Extras {
    /// The transcript carries `[[S1]]` snippet markers that must come back.
    pub snippet_markers: bool,
    /// The boost words, to be spelled as written.
    pub vocabulary: Vec<String>,
    /// The kind of app the dictation is for, from the app in front at key down.
    pub category: AppCategory,
    /// Cursor Context's two sentences on what the person is doing; empty when none came.
    pub context_summary: String,
}

/// The cleanup service: the helper, shared by the prewarm, the dictation thread and the idle
/// check, plus the cloud clients. The helper lock is held only briefly, never while a model
/// loads, so a dictation never waits behind a load.
#[derive(Debug, Clone)]
pub struct Cleanup {
    helper: Arc<Mutex<helper::Helper>>,
    /// A prewarm is waiting for the helper to be ready, so another starts no second wait.
    warming: Arc<AtomicBool>,
    /// Utter is quitting: nothing may start the helper again, or it would outlive the app.
    exiting: Arc<AtomicBool>,
    /// Current settings, for the model a prewarm waits for and whether an idle helper stops.
    settings: Arc<SettingsStore>,
    /// The helper's executable and pid file, to stop it while its lock is held.
    binary: PathBuf,
    pid_file: PathBuf,
    /// The models folder, holding downloaded cleanup models.
    models: PathBuf,
    client: reqwest::blocking::Client,
    cloud_client: reqwest::blocking::Client,
}

/// Why one engine did not clean.
#[derive(Debug)]
enum Failed {
    /// The engine could not take the request: no model file, transcript too long, the helper
    /// did not start, or no address, model or key.
    CannotServe(String),
    /// The request was sent and failed.
    Failure(CleanupFailure, String),
}

impl Failed {
    fn reason(&self) -> &str {
        match self {
            Failed::CannotServe(reason) | Failed::Failure(_, reason) => reason,
        }
    }
}

/// One engine's cleaned transcript.
struct Cleaned {
    text: String,
    engine: String,
}

/// The result of cleanup with fallback, before it is timed.
struct CleanupResult {
    text: String,
    failure: Option<String>,
    engine: String,
}

fn stage_source(engine: CleanupEngine) -> StageSource {
    match engine {
        CleanupEngine::Local => StageSource::BuiltIn,
        CleanupEngine::Cloud => StageSource::Cloud,
    }
}

/// Whether a failure at `chosen` goes to the fallback: any local failure, or an engine that
/// could not serve; at the cloud, only the host's failures.
fn falls_back(chosen: CleanupEngine, failed: &Failed) -> bool {
    match failed {
        Failed::CannotServe(_) => true,
        Failed::Failure(failure, _) => {
            chosen == CleanupEngine::Local || engine_policy::retries_on_fallback_source(*failure)
        }
    }
}

/// The fallback engine for `settings`, when one is named and differs from the first choice.
fn second_choice(settings: &Settings) -> Option<CleanupEngine> {
    let fallback = settings.cleanup_fallback?;
    engine_policy::cleanup_fallback_target(
        stage_source(settings.cleanup_engine),
        Some(stage_source(fallback)),
        false,
    )?;
    Some(fallback)
}

impl Cleanup {
    /// The helper found beside the app (or in `vendor/` for a development build), its pid file
    /// in `data_dir`, downloaded models in `models`. Starts the idle check, which stops the
    /// helper only while `settings` do not make it the first choice.
    pub fn new(
        resource_dir: Option<&Path>,
        data_dir: &Path,
        models: &Path,
        settings: Arc<SettingsStore>,
    ) -> Self {
        let binary = helper_binary(resource_dir);
        tracing::info!(helper = %binary.display(), "cleanup helper path");
        let pid_file = data_dir.join("cleanup-helper.pid");
        let cleanup = Self {
            helper: Arc::new(Mutex::new(helper::Helper::new(
                binary.clone(),
                pid_file.clone(),
            ))),
            warming: Arc::default(),
            exiting: Arc::default(),
            settings: Arc::clone(&settings),
            binary,
            pid_file,
            models: models.to_owned(),
            client: cleanup::client(),
            cloud_client: cleanup::cloud_client(),
        };
        let idle = cleanup.helper.clone();
        let spawned = std::thread::Builder::new()
            .name("utter-cleanup-idle".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(IDLE_CHECK);
                    if !Self::runs_helper(&settings.get()) {
                        lock(&idle).stop_if_idle(IDLE_STOP);
                    }
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "the cleanup idle check could not start");
        }
        cleanup
    }

    /// Gets the first choice ready in the background: starts the helper for the chosen model,
    /// waits for it to load and warms it, or opens the connection to the cloud provider. Called
    /// at launch, when a Settings change needs the helper, and at every key down, so an idle
    /// helper is warm again by key up. The fallback starts only when needed.
    pub fn prewarm(&self, settings: &Settings) {
        if !settings.cleanup {
            return;
        }
        if settings.cleanup_engine == CleanupEngine::Cloud {
            self.warm_cloud(settings);
            return;
        }
        if !Self::runs_helper(settings) || self.warming.swap(true, Ordering::SeqCst) {
            return;
        }
        let cleanup = self.clone();
        let spawned = std::thread::Builder::new()
            .name("utter-cleanup-prewarm".into())
            .spawn(move || {
                let _warming = ClearOnDrop(&cleanup.warming);
                cleanup.wait_for_helper();
            });
        if let Err(error) = spawned {
            self.warming.store(false, Ordering::SeqCst);
            tracing::warn!(%error, "the cleanup prewarm could not start");
        }
    }

    /// Starts the helper for the model Settings names, waits until it is ready (locking it only
    /// briefly per poll) and warms it; a model changed meanwhile is started in its place. Ends
    /// early when the helper fails, is no longer the first choice, or its model or draft model
    /// file is missing (the dictation's cleanup then reports it).
    fn wait_for_helper(&self) {
        loop {
            let settings = self.settings.get();
            if !Self::runs_helper(&settings) {
                return;
            }
            let Some((model, profile)) = self.helper_model(&settings).filter(|(model, _)| {
                std::iter::once(&model.model_file)
                    .chain(&model.draft_file)
                    .all(|file| Path::new(file).is_file())
            }) else {
                return;
            };
            match self.start_helper(&model) {
                None => return,
                Some(Ok(helper::Start::Ready(port))) => {
                    self.warm_helper(port, &model, profile);
                    return;
                }
                Some(Ok(helper::Start::Loading)) => {}
                Some(Err(error)) => {
                    tracing::warn!(%error, "cleanup helper prewarm failed");
                    return;
                }
            }
            std::thread::sleep(READY_POLL);
        }
    }

    /// Asks the ready helper for one token, so its model is paged back in; the logged time
    /// shows how cold it was.
    fn warm_helper(&self, port: u16, model: &HelperModel, profile: CleanupProfile) {
        let started = Instant::now();
        match cleanup::warm_helper(&self.client, port, &model.id, profile) {
            Ok(()) => tracing::info!(
                ms = started.elapsed().as_millis() as u64,
                "cleanup helper warmed"
            ),
            Err(error) => tracing::warn!(%error, "the cleanup helper's warm-up failed"),
        }
    }

    /// Opens the connection to the cloud provider in the background, so the request at key up
    /// skips DNS, TCP and TLS setup.
    fn warm_cloud(&self, settings: &Settings) {
        let Ok(base) = settings.cloud_address() else {
            return;
        };
        let client = self.cloud_client.clone();
        let spawned = std::thread::Builder::new()
            .name("utter-cleanup-warm".into())
            .spawn(move || {
                let started = Instant::now();
                match cleanup::warm(&client, &base) {
                    Ok(()) => tracing::info!(
                        ms = started.elapsed().as_millis() as u64,
                        "cloud connection warmed"
                    ),
                    Err(error) => tracing::warn!(%error, "cloud connection warm-up failed"),
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "the cloud warm-up could not start");
        }
    }

    /// Starts the helper for `model`, or polls its loading; `None` once Utter is quitting.
    fn start_helper(
        &self,
        model: &HelperModel,
    ) -> Option<Result<helper::Start, helper::HelperError>> {
        let mut helper = lock(&self.helper);
        if self.exiting.load(Ordering::SeqCst) {
            return None;
        }
        Some(helper.start_or_poll(model))
    }

    /// At quit: stops the helper and keeps a waiting prewarm or dictation from starting it
    /// again. Waits for the helper lock, held at most for one start or stop.
    pub fn quit(&self) {
        self.exiting.store(true, Ordering::SeqCst);
        lock(&self.helper).stop();
    }

    /// Stops the helper now, when the model changed or cleanup was turned off. Never waits for
    /// the lock: a helper locked at that moment is stopped through its pid file.
    pub fn stop(&self) {
        match self.helper.try_lock() {
            Ok(mut helper) => helper.stop(),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner().stop(),
            Err(std::sync::TryLockError::WouldBlock) => {
                helper::stop_by_pid_file(&self.pid_file, &self.binary);
            }
        }
    }

    /// The helper's port for `model`, waiting for it to load until `deadline`; a helper still
    /// loading then cannot serve, so the fallback is asked.
    fn wait_for_port(&self, model: &HelperModel, deadline: Instant) -> Result<u16, Failed> {
        loop {
            match self.start_helper(model) {
                Some(Ok(helper::Start::Ready(port))) => return Ok(port),
                Some(Ok(helper::Start::Loading)) => {}
                Some(Err(error)) => return Err(Failed::CannotServe(error.to_string())),
                None => return Err(Failed::CannotServe("Utter is quitting".into())),
            }
            if Instant::now() + READY_POLL >= deadline {
                return Err(Failed::CannotServe(
                    "the cleanup model is still loading".into(),
                ));
            }
            std::thread::sleep(READY_POLL);
        }
    }

    /// Whether a dictation would be cleaned: cleanup on, with a local model chosen or the cloud
    /// engine.
    pub fn is_set(settings: &Settings) -> bool {
        settings.cleanup
            && (settings.cleanup_engine == CleanupEngine::Cloud || settings.cleanup_model.is_some())
    }

    /// Whether the helper is the first choice: cleanup on, local engine, a model chosen. Such a
    /// helper is kept running.
    pub fn runs_helper(settings: &Settings) -> bool {
        settings.cleanup
            && settings.cleanup_engine == CleanupEngine::Local
            && settings.cleanup_model.is_some()
    }

    /// The helper model and prompt profile for `settings`; see [`helper_model`].
    fn helper_model(&self, settings: &Settings) -> Option<(HelperModel, CleanupProfile)> {
        helper_model(
            &self.models,
            &settings.cleanup_models,
            settings.cleanup_model.as_deref()?,
        )
    }

    /// Cleans `transcript` with the first choice, then the fallback when the first cannot, or
    /// returns it unchanged with the reason. `None` when cleanup is off, or local with no model
    /// chosen. Only a cloud model gets the full `extras`; the local model gets the prompt it was
    /// trained on.
    pub fn run(&self, settings: &Settings, transcript: &str, extras: &Extras) -> Option<Outcome> {
        if !Self::is_set(settings) {
            return None;
        }
        let started = Instant::now();
        let report = self.clean(settings, transcript, extras);
        Some(Outcome {
            text: report.text,
            failure: report.failure,
            milliseconds: started.elapsed().as_millis() as u64,
            engine: report.engine,
        })
    }

    /// The words as heard, for a dictation that waited `waited` for the engine and did not get
    /// it: recorded as a cleanup that failed for `why`. `None` when no cleanup was asked for.
    pub fn not_run(
        settings: &Settings,
        transcript: &str,
        why: &str,
        waited: Duration,
    ) -> Option<Outcome> {
        Self::is_set(settings).then(|| Outcome {
            text: transcript.to_owned(),
            failure: Some(why.to_owned()),
            milliseconds: waited.as_millis() as u64,
            engine: engine_label::failed(stage_source(settings.cleanup_engine).label_name()),
        })
    }

    /// Whether to ask Cursor Context for this dictation: context awareness and cleanup on, the
    /// cloud engine (a local model only tidies text), and a context model named. The key is
    /// checked when asking.
    pub fn asks_context(settings: &Settings) -> bool {
        settings.context_awareness
            && settings.cleanup
            && settings.cleanup_engine == CleanupEngine::Cloud
            && !settings.context_model.trim().is_empty()
    }

    /// Cursor Context: two sentences on what the person is doing, asked of the cloud context
    /// model from the app's name, identifier and window title, never the field's text. `None`
    /// when there is no key or no answer.
    pub fn context_summary(
        &self,
        settings: &Settings,
        app_name: Option<&str>,
        app_id: Option<&str>,
        window: Option<&str>,
    ) -> Option<String> {
        let base = settings.cloud_address().ok()?;
        let key = secrets::load(&base).ok().flatten().unwrap_or_default();
        let asks_model = settings.cleanup_engine == CleanupEngine::Cloud;
        if !activity::sends(true, asks_model, true, &key) {
            return None;
        }
        let model = settings.context_model.trim();
        let started = Instant::now();
        let answer = cleanup::chat(
            &self.cloud_client,
            &providers::chat_endpoint(&base),
            &key,
            model,
            prompts::context::PROMPT,
            &activity::user_message(app_name, app_id, window),
            CONTEXT_TEMPERATURE,
            CONTEXT_TIMEOUT,
        );
        let ms = started.elapsed().as_millis() as u64;
        match answer {
            Ok(raw) => {
                let summary = activity::summary(&raw, model);
                tracing::info!(
                    ms,
                    chars = summary.as_ref().map(|s| s.chars().count()),
                    "cursor context answered"
                );
                summary
            }
            Err(error) => {
                tracing::warn!(ms, %error, "cursor context not answered");
                None
            }
        }
    }

    fn clean(&self, settings: &Settings, transcript: &str, extras: &Extras) -> CleanupResult {
        let chosen = settings.cleanup_engine;
        let failed = match self.attempt(chosen, settings, transcript, extras) {
            Ok(cleaned) => {
                return CleanupResult {
                    text: cleaned.text,
                    failure: None,
                    engine: cleaned.engine,
                };
            }
            Err(failed) => failed,
        };
        if let Some(second) = second_choice(settings)
            && falls_back(chosen, &failed)
        {
            tracing::info!(why = failed.reason(), "cleanup handed to the second choice");
            match self.attempt(second, settings, transcript, extras) {
                Ok(cleaned) => {
                    return CleanupResult {
                        text: cleaned.text,
                        failure: None,
                        engine: engine_label::after_failed(
                            stage_source(chosen).label_name(),
                            &cleaned.engine,
                        ),
                    };
                }
                Err(again) => {
                    tracing::warn!(
                        why = again.reason(),
                        "the second choice did not clean either"
                    );
                }
            }
        }
        CleanupResult {
            text: transcript.to_owned(),
            failure: Some(failed.reason().to_owned()),
            engine: engine_label::failed(stage_source(chosen).label_name()),
        }
    }

    fn attempt(
        &self,
        engine: CleanupEngine,
        settings: &Settings,
        transcript: &str,
        extras: &Extras,
    ) -> Result<Cleaned, Failed> {
        match engine {
            CleanupEngine::Local => self.attempt_local(settings, transcript, extras),
            CleanupEngine::Cloud => self.attempt_cloud(settings, transcript, extras),
        }
    }

    fn attempt_local(
        &self,
        settings: &Settings,
        transcript: &str,
        extras: &Extras,
    ) -> Result<Cleaned, Failed> {
        let (model, profile) = self
            .helper_model(settings)
            .ok_or_else(|| Failed::CannotServe("no cleanup model is chosen".into()))?;
        let started = Instant::now();
        // History names a downloaded model by its id and a file by its name.
        let engine = if !model.id.starts_with("file:") {
            engine_label::local_model(&model.id)
        } else {
            let file = Path::new(&model.model_file).file_name().map_or_else(
                || model.model_file.clone(),
                |n| n.to_string_lossy().into_owned(),
            );
            engine_label::local_file(&file)
        };
        if !cleanup_model::fits(transcript) {
            return Err(Failed::CannotServe("too long for the model".into()));
        }
        let budget = Duration::from_secs_f64(cleanup_timeout::budget_for(transcript));
        // Starting the helper counts against the same budget.
        let port = self.wait_for_port(&model, started + budget)?;
        let left = budget.saturating_sub(started.elapsed());
        let reply = cleanup::clean(
            &self.client,
            port,
            &model.id,
            profile,
            transcript,
            extras.category,
            left,
        );
        let reply = reply.map_err(|e| Failed::Failure(e.failure(), e.to_string()));
        Ok(Cleaned {
            text: checked_reply(
                reply,
                transcript,
                &extras.vocabulary,
                settings.instruction_guard,
                true,
            )?,
            engine,
        })
    }

    /// The cloud request: the composed cleanup prompt with the Hindi
    /// script rule, the transcript as data with Cursor Context's line, sent to the chosen model
    /// at the chosen provider. No key, no request.
    fn attempt_cloud(
        &self,
        settings: &Settings,
        transcript: &str,
        extras: &Extras,
    ) -> Result<Cleaned, Failed> {
        let cannot = |reason: &str| Failed::CannotServe(reason.to_owned());
        let base = settings.cloud_address().map_err(|why| cannot(&why))?;
        let model = settings.cloud_model.trim();
        if model.is_empty() {
            return Err(cannot("no cloud model is chosen"));
        }
        let key = match secrets::load(&base) {
            Ok(Some(key)) => key,
            Ok(None) => return Err(cannot("no API key is saved for the provider")),
            Err(error) => return Err(cannot(&error.to_string())),
        };
        let budget = Duration::from_secs_f64(cleanup_timeout::budget_for(transcript));
        let system = system_prompt(settings, transcript, extras);
        let user = cleanup_request::user_message(transcript, &extras.context_summary);
        let reply = cleanup::clean_cloud(
            &self.cloud_client,
            &providers::chat_endpoint(&base),
            &key,
            model,
            &system,
            &user,
            budget,
        );
        let reply = reply.map_err(|e| Failed::Failure(e.failure(), e.to_string()));
        Ok(Cleaned {
            text: checked_reply(
                reply,
                transcript,
                &extras.vocabulary,
                settings.instruction_guard,
                false,
            )?,
            engine: engine_label::cloud(&engine_label::provider_name(&base), model),
        })
    }
}

/// The helper model for `chosen` (a catalog id or an absolute GGUF path) and the prompt profile
/// it was trained on; a file of one's own gets the default profile. `None` for an id no list
/// names. Model and profile come from one entry, so they change together.
fn helper_model(
    models: &Path,
    added: &[AddedModel],
    chosen: &str,
) -> Option<(HelperModel, CleanupProfile)> {
    match downloaded::cached(models, added).find(chosen) {
        Some(entry) => Some((
            downloaded::helper_model(models, entry),
            entry.prompt.profile(),
        )),
        None if Path::new(chosen).is_absolute() => {
            Some((downloaded::own_helper_model(chosen), CleanupProfile::Utter))
        }
        None => None,
    }
}

/// The cloud cleanup's system prompt.
fn system_prompt(settings: &Settings, transcript: &str, extras: &Extras) -> String {
    cleanup_request::system_prompt(
        settings.hindi_script.into(),
        transcript,
        extras.category,
        extras.snippet_markers,
        &extras.vocabulary,
    )
}

/// The reply, sanitized, if it passes the cleanup checks. The instruction and added-content
/// checks run only while `instruction_guard` ("Keep my words if the model answers them") is on,
/// and the runaway rule only for an `on_device` reply. `vocabulary` is the Words the model was
/// asked to spell as written.
fn checked_reply(
    reply: Result<String, Failed>,
    transcript: &str,
    vocabulary: &[String],
    instruction_guard: bool,
    on_device: bool,
) -> Result<String, Failed> {
    let unusable = |reason: &str| Failed::Failure(CleanupFailure::UnusableOutput, reason.into());
    let cleaned = cleanup_check::sanitize(&reply?);
    if cleaned.is_empty() {
        return Err(unusable("the cleanup came back empty"));
    }
    let found = if on_device {
        cleanup_check::rejection(&cleaned, transcript)
    } else {
        cleanup_check::cloud_rejection(&cleaned, transcript)
    };
    match found {
        Some(Rejection::InstructionExecuted) if !instruction_guard => {}
        Some(rejection) => return Err(unusable(rejection.as_str())),
        None => {}
    }
    // A reply that lost most of the words is not the dictation tidied.
    // Each refusal logs its measures, never the words, so a check refusing good cleanups shows.
    if kept_content::dropped_content(transcript, &cleaned) {
        if let Some(kept) = kept_content::kept(transcript, &cleaned) {
            tracing::info!(
                spoken = kept.spoken,
                kept = format!("{:.2}", kept.share),
                content = kept.content,
                content_kept = format!("{:.2}", kept.content_share),
                reply_chars = cleaned.chars().count(),
                "the cleanup kept too few words"
            );
        }
        return Err(unusable("the cleanup dropped words"));
    }
    if instruction_guard && added_content::added_content(transcript, &cleaned, vocabulary) {
        tracing::info!(
            added = added_content::added_words(transcript, &cleaned, vocabulary).len(),
            heard_chars = transcript.chars().count(),
            reply_chars = cleaned.chars().count(),
            "the cleanup added words of its own"
        );
        return Err(unusable("the cleanup added words"));
    }
    Ok(cleaned)
}

/// `helpers/llama/llama-server` among the app's resources; in a development build without them,
/// the copy `make vendor` fetched. That path is the builder's own folder, so no release build holds
/// it. With no resources folder known, an empty path, which is never a file.
pub(crate) fn helper_binary(resource_dir: Option<&Path>) -> PathBuf {
    let name = if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    };
    let bundled = resource_dir.map(|dir| dir.join("helpers").join("llama").join(name));
    #[cfg(debug_assertions)]
    if !bundled.as_ref().is_some_and(|path| path.is_file()) {
        let os = if cfg!(windows) { "windows" } else { "macos" };
        return Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../vendor/llama-b12774")
            .join(os)
            .join(name);
    }
    bundled.unwrap_or_default()
}

/// Clears a flag when dropped, so a prewarm is marked done however its thread ends.
struct ClearOnDrop<'a>(&'a AtomicBool);

impl Drop for ClearOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn lock(helper: &Mutex<helper::Helper>) -> MutexGuard<'_, helper::Helper> {
    helper
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(first: CleanupEngine, second: Option<CleanupEngine>) -> Settings {
        Settings {
            cleanup: true,
            cleanup_engine: first,
            cleanup_fallback: second,
            ..Settings::default()
        }
    }

    /// Each model is sent the prompt its entry names, an added model's too, and a file of one's
    /// own gets the default profile.
    #[test]
    fn each_model_gets_the_prompt_it_was_trained_on() {
        let dir = std::env::temp_dir().join(format!("utter-cleanup-prompt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let entry = |id: &str, prompt: &str| {
            format!(
                r#"{{"id": "{id}", "name": "{id}", "file": "{id}.gguf", "revision": "abc", "sha256": "{}",
                    "size_bytes": 1, "runtime": "qwen", "prompt": "{prompt}"}}"#,
                "1".repeat(64)
            )
        };
        let list =
            |entries: &[String]| format!(r#"{{"format": 1, "models": [{}]}}"#, entries.join(","));
        std::fs::write(
            dir.join("cleanup-models.json"),
            list(&[entry("published", "utter")]),
        )
        .expect("write");
        let added = [AddedModel {
            id: "mine".into(),
            name: "Mine".into(),
            detail: String::new(),
            file: "mine.gguf".into(),
            sha256: "1".repeat(64),
            size_bytes: 1,
            runtime: utter_core::models::cleanup_catalog::Runtime::Qwen,
            prompt: utter_core::models::cleanup_catalog::Prompt::UtterV4,
            drafter: None,
        }];
        let profile = |chosen: &str| {
            helper_model(&dir, &added, chosen).map(|(model, profile)| (model.id, profile))
        };
        assert_eq!(
            profile("published"),
            Some(("published".into(), CleanupProfile::Utter))
        );
        assert_eq!(
            profile("mine"),
            Some(("mine".into(), CleanupProfile::UtterV4))
        );
        // A file by its full path, which on Windows starts with a drive.
        let own = dir.join("own.gguf").to_string_lossy().into_owned();
        assert_eq!(
            profile(&own),
            Some((format!("file:{own}"), CleanupProfile::Utter))
        );
        assert_eq!(profile("unknown"), None);
        // The added model is never the recommended one.
        assert_eq!(
            profile(utter_core::models::cleanup_catalog::RECOMMENDED),
            Some(("published".into(), CleanupProfile::Utter))
        );
        std::fs::remove_dir_all(&dir).expect("cleaned");
    }

    /// Only a fallback the person named, and never the first choice itself.
    #[test]
    fn the_second_choice_is_only_one_named() {
        use CleanupEngine::{Cloud, Local};
        assert_eq!(second_choice(&settings(Local, None)), None);
        assert_eq!(second_choice(&settings(Local, Some(Cloud))), Some(Cloud));
        assert_eq!(second_choice(&settings(Cloud, Some(Local))), Some(Local));
        assert_eq!(second_choice(&settings(Cloud, Some(Cloud))), None);
    }

    /// Any local failure falls back; at the cloud only the host's failures and an engine that
    /// cannot serve do.
    #[test]
    fn what_falls_back() {
        let failure = |kind| Failed::Failure(kind, String::new());
        let cannot = Failed::CannotServe(String::new());
        assert!(falls_back(CleanupEngine::Local, &cannot));
        assert!(falls_back(
            CleanupEngine::Local,
            &failure(CleanupFailure::UnusableOutput)
        ));
        assert!(falls_back(CleanupEngine::Cloud, &cannot));
        assert!(falls_back(
            CleanupEngine::Cloud,
            &failure(CleanupFailure::TemporarilyUnavailable(503))
        ));
        assert!(falls_back(
            CleanupEngine::Cloud,
            &failure(CleanupFailure::HostUnreachable)
        ));
        assert!(!falls_back(
            CleanupEngine::Cloud,
            &failure(CleanupFailure::Rejected(401))
        ));
        assert!(!falls_back(
            CleanupEngine::Cloud,
            &failure(CleanupFailure::UnusableOutput)
        ));
    }

    /// After the quit, neither a prewarm nor a dictation starts the helper again.
    #[test]
    fn nothing_starts_the_helper_after_the_quit() {
        let dir = std::env::temp_dir().join(format!("utter-cleanup-quit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let settings = Arc::new(SettingsStore::load(&dir));
        let cleanup = Cleanup::new(None, &dir, &dir, settings);
        let model = HelperModel {
            id: "cleanup".into(),
            model_file: dir.join("model.gguf").display().to_string(),
            draft_file: None,
            drafts_from_prompt: false,
            context_tokens: 4_096,
            swa_full: false,
            no_repeat_penalty: false,
        };
        assert!(cleanup.start_helper(&model).is_some());
        cleanup.quit();
        assert!(cleanup.start_helper(&model).is_none());
        let deadline = Instant::now() + Duration::from_secs(1);
        assert!(matches!(
            cleanup.wait_for_port(&model, deadline),
            Err(Failed::CannotServe(why)) if why.contains("quitting")
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn checked_plain(
        reply: Result<String, Failed>,
        transcript: &str,
        instruction_guard: bool,
        on_device: bool,
    ) -> Result<String, Failed> {
        checked_reply(reply, transcript, &[], instruction_guard, on_device)
    }

    /// A reply that keeps only the start of a long dictation is refused.
    #[test]
    fn a_reply_that_drops_words_is_refused() {
        let source = "so the first thing is that we need to move the launch to next week because \
            the vendor is late and the second thing is that the budget review moved to thursday";
        let short = "The first thing is that we need to move the launch.";
        assert!(checked_plain(Ok(short.into()), source, true, false).is_err());
        let whole = "The first thing is that we need to move the launch to next week because the \
            vendor is late, and the second thing is that the budget review moved to Thursday.";
        assert!(checked_plain(Ok(whole.into()), source, true, false).is_ok());
    }

    /// With the guard off, an answer that looks carried out is kept; other checks still hold.
    #[test]
    fn the_guard_switch_lets_an_answer_through() {
        let source = "write an email to Sam saying I will be late";
        let answer = "Hi Sam,\n\nI wanted to let you know I'm running late today.\n\nBest,";
        assert!(checked_plain(Ok(answer.into()), source, true, true).is_err());
        assert!(checked_plain(Ok(answer.into()), source, false, true).is_ok());
        assert!(checked_plain(Ok("EMPTY".into()), source, false, true).is_err());
    }

    /// A reply with a clause the dictation never had is refused; Words the model was asked to
    /// spell are not added.
    #[test]
    fn a_reply_that_adds_words_is_refused() {
        let source = "send the invoice to accounts today";
        let added = "Send the invoice to accounts today and remind finance about the vendor.";
        assert!(checked_plain(Ok(added.into()), source, true, false).is_err());
        let spelled = "Send the Kubernetes invoice to accounts today.";
        let source = "send the cooper netties invoice to accounts today";
        let vocabulary = ["Kubernetes".to_owned()];
        assert!(checked_reply(Ok(spelled.into()), source, &vocabulary, true, false).is_ok());
    }
}
