//! The app's control socket: answers each request from `utter` (and the window's `ask`), and
//! runs the one validate-and-save step every settings change goes through (`config set`,
//! `config edit`, a hand edit of settings.toml). Also microphones, models, the doctor's
//! checks and API keys. History, Words, meetings and Insights are answered in `answers.rs`.

use crate::banner;
use crate::cleanup::Cleanup;
use crate::commands::{HistoryState, LANGUAGES, Models};
use crate::dictation::{self, Dictation};
use crate::hotkey::HotkeyService;
use crate::meeting::Meetings;
use crate::meeting_transcript::SummaryHelper;
use crate::settings::{
    CleanupEngine, MeetingSummarySource, MeetingWordsModel, Settings, SettingsExt, SettingsStore,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use utter_common::paths;
use utter_common::protocol::{
    self, CalendarAccount, CalendarAccountState, Check, CloudModels, Command, ErrorKind,
    KeyCaptured, KeyDone, Mic, Model, PullProgress, Reply, Status,
};
use utter_common::settings::file::{self, Problem};
use utter_common::socket::{self, Answer, Progress};
use utter_core::models::cleanup_catalog::{self, AddedModel, Entry};
use utter_core::models::engine_label;
use utter_core::providers;
use utter_core::shortcuts::binding::Binding;
use utter_core::shortcuts::{self, Role};
use utter_engines::cleanup::{CleanupError, CloudError};
use utter_engines::models::{self, ModelError, ModelSpec};
use utter_engines::{cleanup_model, diarizer, qwen_words, summary_model, vad};
use utter_platform::audio::{self, Microphone};
use utter_platform::hotkey::{self, Recorded};
use utter_platform::permissions::{self, Permission, PermissionKind};
use utter_platform::secrets;
use utter_platform::startup::{self, LoginItem};

/// How often a download's progress is sent.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

/// How often settings.toml is checked for a hand edit (it is also checked before each request).
const HAND_EDIT_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// The settings keys of the shortcut roles.
const SHORTCUT_KEYS: &[(&str, Role)] = &[
    ("shortcuts.hold", Role::Hold),
    ("shortcuts.toggle", Role::Toggle),
    ("shortcuts.note", Role::Note),
];

/// Starts the socket listener, the cleanup catalog refresh and the settings.toml watch.
pub fn start(app: &AppHandle) {
    let identifier = app.config().identifier.clone();
    let token = match app.path().app_config_dir() {
        Ok(dir) => socket::write_token(&dir).unwrap_or_else(|error| {
            tracing::error!(%error, "the socket token was not written; utter will believe no answer");
            String::new()
        }),
        Err(error) => {
            tracing::error!(%error, "no config folder for the socket token");
            String::new()
        }
    };
    match paths::socket_address(&identifier).and_then(|address| {
        let listener = socket::listen(&address)?;
        Ok((address, listener))
    }) {
        Ok((address, listener)) => {
            tracing::info!(%address, "listening for utter");
            let app = app.clone();
            spawn("utter-socket-listener", move || {
                socket::serve(listener, token, move |command, progress| {
                    answer(&app, command, progress)
                });
            });
        }
        Err(error) => tracing::error!(%error, "the socket for utter could not be made"),
    }
    {
        let app = app.clone();
        spawn("utter-cleanup-catalog", move || load_cleanup_catalog(&app));
    }
    let app = app.clone();
    spawn("utter-settings-watch", move || {
        loop {
            std::thread::sleep(HAND_EDIT_POLL_INTERVAL);
            reload_if_edited(&app);
        }
    });
}

/// Every setting by its key, as `config.get` answers it: each shortcut is the key in effect by
/// its name, this OS's default included, or as the file holds it when it has no name.
fn settings_in_effect(settings: &Settings) -> Vec<protocol::ConfigSet> {
    let form = file::to_file_form(settings);
    file::config_keys()
        .map(|key| {
            let shortcut = SHORTCUT_KEYS
                .iter()
                .find(|(shortcut, _)| *shortcut == key)
                .and_then(|(_, role)| settings.key_in_effect(*role))
                .map(serde_json::Value::String);
            protocol::ConfigSet {
                value: shortcut.or_else(|| file::form_get(&form, &key).cloned()),
                key,
            }
        })
        .collect()
}

fn spawn(name: &str, run: impl FnOnce() + Send + 'static) {
    if let Err(error) = std::thread::Builder::new().name(name.into()).spawn(run) {
        tracing::error!(%error, thread = name, "a thread did not start");
    }
}

/// Answers one request, from `utter` over the socket or from the window's `ask`.
pub(crate) fn answer(app: &AppHandle, command: Command, progress: &mut Progress<'_>) -> Answer {
    reload_if_edited(app);
    let store = app.state::<Arc<SettingsStore>>();
    let to_answer = |result: Result<Reply, String>| -> Answer {
        result
            .unwrap_or_else(|why| Reply::failed(ErrorKind::Failed, why))
            .into()
    };
    if let Some(result) = crate::answers::answer(app, &command) {
        return to_answer(result);
    }
    match command {
        // The socket layer adds the token that proves the reply is from this app.
        Command::Hello => Reply::done(()).into(),
        Command::Mics => to_answer(mics(&store.get())),
        Command::ModelsList => Reply::done(model_rows(app)).into(),
        Command::ModelsPull { id, onboarding } => {
            to_answer(pull_model(app, &id, onboarding, progress))
        }
        Command::ModelsStop { id } => Reply::done(app.state::<Arc<Models>>().stop_pull(&id)).into(),
        Command::ModelsRm { id } => to_answer(remove_model(app, &id)),
        Command::ModelsCatalog => Reply::done(crate::added_models::catalog(app)).into(),
        Command::ModelsReload => to_answer(crate::added_models::reload(app)),
        Command::ModelsInspect { path } => {
            to_answer(crate::added_models::inspect(app, &path, progress))
        }
        Command::ModelsAdd {
            path,
            name,
            detail,
            runtime,
            prompt,
            drafter,
        } => to_answer(crate::added_models::add(
            app,
            &path,
            crate::added_models::Form {
                name,
                detail,
                runtime,
                prompt,
                drafter,
            },
        )),
        Command::ModelsEdit {
            id,
            name,
            detail,
            runtime,
            prompt,
            drafter,
            delete_old_drafter,
        } => to_answer(crate::added_models::edit(
            app,
            &id,
            crate::added_models::Form {
                name,
                detail,
                runtime,
                prompt,
                drafter,
            },
            delete_old_drafter,
        )),
        Command::ModelsForget { id, delete_files } => {
            to_answer(crate::added_models::forget(app, &id, delete_files))
        }
        Command::ModelsCloud => to_answer(cloud_models(&store.get())),
        Command::ModelsSuggest => Reply::done(crate::suggest::suggestion(app)).into(),
        Command::KeysCapture => to_answer(capture_keys(app, progress)),
        Command::KeysCaptureStop => {
            app.state::<Arc<HotkeyService>>().stop_capture(false);
            Reply::done(()).into()
        }
        Command::MeetingLive { levels } => {
            let meetings = app.state::<Arc<crate::meeting::Meetings>>();
            let now = || meetings.live().map(|live| (live.you, live.them));
            to_answer(crate::meeting_live::follow(
                meetings.live_hub(),
                levels.then_some(&now as &dyn Fn() -> Option<(f32, f32)>),
                progress,
            ))
        }
        Command::MeetingNoteFor { id, text } => to_answer(
            app.state::<Arc<crate::meeting::Meetings>>()
                .note_for(&id, &text)
                .map(|()| Reply::done(())),
        ),
        Command::MeetingAsk { question } => {
            to_answer(crate::meeting_ask::ask(app, &question).map(Reply::done))
        }
        Command::Doctor { open, only } => Reply::done(doctor(app, open, only.as_deref())).into(),
        Command::KeySet { provider, key } => to_answer(key_set(&store.get(), &provider, &key)),
        Command::KeyRm { provider } => to_answer(key_rm(&store.get(), &provider)),
        Command::KeyStatus { provider } => to_answer(key_status(&store.get(), &provider)),
        Command::LoginStatus => Reply::done(login_state(startup::login_item())).into(),
        Command::LoginSet { on } => to_answer(startup::set_login_item(on).map(|item| {
            if on && item == LoginItem::NeedsApproval {
                startup::open_login_items();
            }
            Reply::done(login_state(item))
        })),
        Command::UpdateStatus => Reply::done(crate::updates::status(&store.get())).into(),
        Command::UpdateOpen => to_answer(crate::updates::open(&store.get()).map(Reply::done)),
        Command::Status => Reply::done(status(app)).into(),
        Command::ConfigChoices => Reply::done(crate::setup_actions::setting_choices(
            &app.state::<Arc<Models>>().dir,
        ))
        .into(),
        Command::AgentsList => Reply::done(crate::setup_actions::agent_links()).into(),
        Command::CalendarAccounts => Reply::done(calendar_accounts()).into(),
        Command::CalendarConnect { provider } => to_answer(calendar_connect(&provider)),
        Command::CalendarDisconnect { provider } => to_answer(calendar_disconnect(&provider)),
        Command::AgentsConnect { name } => {
            to_answer(crate::setup_actions::connect_agent(&name).map(Reply::done))
        }
        Command::AgentsDisconnect { name } => {
            to_answer(crate::setup_actions::disconnect_agent(&name).map(Reply::done))
        }
        Command::DebugLog { after } => {
            to_answer(crate::debug_actions::log_tail(after).map(Reply::done))
        }
        Command::WindowOpen { page } => {
            to_answer(crate::main_window::open_asked(app, page).map(Reply::done))
        }
        // History, Words, meetings, Insights and Debug: `answers.rs`, asked above.
        Command::HistoryList { .. }
        | Command::HistoryShow { .. }
        | Command::HistoryRm { .. }
        | Command::HistoryClear
        | Command::HistoryExport { .. }
        | Command::HistoryRetry { .. }
        | Command::HistoryCleanAgain { .. }
        | Command::HistoryUndoCleanAgain { .. }
        | Command::HistoryAudio { .. }
        | Command::HistoryCopy { .. }
        | Command::WordsList { .. }
        | Command::WordsAdd { .. }
        | Command::WordsRm { .. }
        | Command::WordsRestore { .. }
        | Command::SnippetAdd { .. }
        | Command::SnippetRm { .. }
        | Command::WordsImport { .. }
        | Command::WordsExport
        | Command::MeetingStatus
        | Command::MeetingStart { .. }
        | Command::MeetingStop
        | Command::MeetingList
        | Command::MeetingSearch { .. }
        | Command::MeetingShow { .. }
        | Command::MeetingWriteup { .. }
        | Command::MeetingAudio { .. }
        | Command::MeetingTranscribe { .. }
        | Command::MeetingName { .. }
        | Command::MeetingDelete { .. }
        | Command::MeetingDeleteUndo { .. }
        | Command::MeetingGists
        | Command::MeetingTick { .. }
        | Command::MeetingTasks
        | Command::MeetingFile { .. }
        | Command::FoldersList
        | Command::FoldersRename { .. }
        | Command::FoldersDelete { .. }
        | Command::MeetingNote { .. }
        | Command::MeetingNoteUndo
        | Command::NoteGet { .. }
        | Command::NoteSet { .. }
        | Command::NoteAdd { .. }
        | Command::NoteOpen
        | Command::ClaudeLogin
        | Command::CalendarNext
        | Command::Stats
        | Command::DebugOverlay { .. }
        | Command::DebugNotice { .. }
        | Command::DebugCorrections => Reply::failed(ErrorKind::Failed, "not answered").into(),
        Command::Stop => Answer {
            reply: Reply::done(()),
            then: Some(Box::new({
                let app = app.clone();
                move || app.exit(0)
            })),
        },
        Command::ConfigSet { key, value } => {
            match save(app, |old| file::with_value(old, &key, &value)) {
                Ok(saved) => {
                    let key = file::setting_key(&key).unwrap_or(key);
                    let value = file::form_get(&file::to_file_form(&saved), &key).cloned();
                    Reply::done(protocol::ConfigSet { key, value }).into()
                }
                Err(why) => Reply::failed(ErrorKind::Failed, why).into(),
            }
        }
        // The window's Settings reads the settings here, since the webview cannot read the file.
        Command::ConfigGet => Reply::done(settings_in_effect(&store.get())).into(),
        Command::ConfigReplace { text, opened } => {
            let reading = file::read_toml(&text);
            if reading
                .problems
                .iter()
                .any(|p| p.key.is_none() && reading.lossy)
            {
                let why = reading
                    .problems
                    .iter()
                    .map(Problem::to_string)
                    .collect::<Vec<_>>();
                return Reply::failed(ErrorKind::Failed, why.join("; ")).into();
            }
            let changing = lock_settings_change();
            let old = store.get();
            // Apply only what the person edited, so a change made while the editor was open stays.
            let edited = file::edited_onto(
                &old,
                &file::read_toml(&opened).keeping_unread(&old),
                &reading.keeping_unread(&old),
            );
            let Ok((checked, refused)) = validate(&old, edited, OnInvalid::KeepOld) else {
                return Reply::failed(ErrorKind::Failed, "not applied").into();
            };
            // Keep the person's text, with any refused value put back to the one in use.
            let text = file::merged_text(&text, &checked);
            let replaced = store.replace_text(&text, checked);
            drop(changing);
            match replaced {
                Ok(saved) => {
                    store.reread_with(&reading.problems);
                    apply_side_effects(app, &old, &saved);
                    let problems: Vec<String> = reading
                        .problems
                        .iter()
                        .chain(&refused)
                        .map(Problem::to_string)
                        .collect();
                    store.set_problems(problems.clone());
                    Reply::done(protocol::ConfigReplace { problems }).into()
                }
                Err(error) => {
                    Reply::failed(ErrorKind::Failed, format!("not saved: {error}")).into()
                }
            }
        }
    }
}

fn login_state(item: LoginItem) -> protocol::Login {
    let state = match item {
        LoginItem::On => "on",
        LoginItem::Off => "off",
        LoginItem::NeedsApproval => "needs approval",
        LoginItem::Unavailable => "unavailable",
    };
    protocol::Login {
        state: state.to_owned(),
    }
}

/// The connected microphones, then the chosen one if it is not connected.
fn mics(settings: &Settings) -> Result<Reply, String> {
    let devices = audio::input_devices().map_err(|e| e.to_string())?;
    let microphone = settings.microphone();
    let chosen = microphone.among(&devices).map(|d| d.id.clone());
    let missing = microphone.missing(&devices).map(|id| Mic {
        id: id.to_owned(),
        name: missing_mic_name(id),
        is_default: false,
        built_in: false,
        chosen: false,
        connected: false,
    });
    let mics: Vec<Mic> = devices
        .into_iter()
        .map(|d| Mic {
            chosen: chosen.as_ref() == Some(&d.id),
            id: d.id,
            name: d.name,
            is_default: d.is_default,
            built_in: d.built_in,
            connected: true,
        })
        .chain(missing)
        .collect();
    Ok(Reply::done(mics))
}

/// A disconnected microphone's last known name, else its id.
fn missing_mic_name(id: &str) -> String {
    audio::last_name(id).unwrap_or_else(|| id.to_owned())
}

/// The microphone line of `utter status`, naming the one in use: "built-in · MacBook Pro
/// Microphone", "the system default · AirPods", the chosen one by name, or "AirPods · not
/// connected, using MacBook Pro Microphone" (the built-in one stands in until it is back).
fn describe_microphone(microphone: Microphone<'_>, devices: &[audio::InputDevice]) -> String {
    let used = microphone.among(devices);
    if let Some(id) = microphone.missing(devices) {
        return protocol::not_connected(&missing_mic_name(id), used.map(|d| d.name.as_str()));
    }
    match (microphone, used) {
        (_, None) => "none connected".to_owned(),
        (Microphone::BuiltIn, Some(d)) if d.built_in => format!("built-in · {}", d.name),
        (Microphone::BuiltIn, Some(d)) => {
            format!("the system default · {} (no built-in one)", d.name)
        }
        (Microphone::SystemDefault, Some(d)) => format!("the system default · {}", d.name),
        (Microphone::Device(_), Some(d)) => d.name.clone(),
    }
}

/// Every model row for `utter models list`: speech models, the meeting models (speech detection,
/// speaker separation), the catalog's cleanup models and the summary model.
pub(crate) fn model_rows(app: &AppHandle) -> Vec<Model> {
    let dir = &app.state::<Arc<Models>>().dir;
    let settings = app.state::<Arc<SettingsStore>>().get();
    let chosen = settings.model.clone();
    let row = |spec: &ModelSpec, installed: bool, purpose: &str| Model {
        id: spec.id.to_owned(),
        label: spec.label.to_owned(),
        detail: spec.detail.to_owned(),
        size_mb: spec.size_bytes as f64 / 1e6,
        installed,
        update: false,
        downloadable: true,
        found_at: None,
        chosen: chosen.as_deref() == Some(spec.id),
        purpose: purpose.to_owned(),
    };
    let mut rows: Vec<Model> = models::CATALOG
        .iter()
        .map(|spec| Model {
            update: models::has_update(dir, spec),
            ..row(spec, models::is_installed(dir, spec), "speech")
        })
        .collect();
    rows.push(row(&vad::MODEL, vad::is_installed(dir), "speech detection"));
    rows.push(row(
        &diarizer::MODEL,
        diarizer::is_installed(dir),
        "speaker separation",
    ));
    let catalog = cleanup_model::cached(dir, &settings.cleanup_models);
    let places = cleanup_places(dir, &settings);
    let chosen_cleanup = settings
        .cleanup_model
        .as_deref()
        .and_then(|chosen| catalog.find(chosen))
        .map(|entry| entry.id.clone());
    for entry in &catalog.models {
        let downloaded = cleanup_model::is_downloaded(dir, entry);
        let found = (!downloaded)
            .then(|| cleanup_model::copy_among(dir, &places, entry))
            .flatten();
        rows.push(Model {
            id: entry.id.clone(),
            label: entry.name.clone(),
            detail: entry.detail.clone(),
            size_mb: entry.size_with_drafter() as f64 / 1e6,
            installed: downloaded || found.is_some(),
            update: false,
            downloadable: !entry.local,
            found_at: found.as_ref().map(|path| path.display().to_string()),
            chosen: chosen_cleanup.as_deref() == Some(entry.id.as_str()),
            purpose: "cleanup".to_owned(),
        });
    }
    rows.push(Model {
        size_mb: summary_model::size_bytes() as f64 / 1e6,
        chosen: settings.meeting_summary == MeetingSummarySource::Gemma,
        ..row(
            &summary_model::MODEL,
            summary_model::is_downloaded(dir),
            "meeting summary",
        )
    });
    // Its helper runs on macOS only.
    if cfg!(target_os = "macos") {
        rows.push(Model {
            chosen: settings.meeting_words_model == MeetingWordsModel::Qwen,
            ..row(
                &qwen_words::MODEL,
                qwen_words::is_installed(dir),
                "meeting words",
            )
        });
    }
    rows
}

/// The models folders that may already hold a cleanup model: `dir`, and those of the other Utter
/// builds beside it (release, Dev, and the older "Utter" and "Utter Dev" folders).
fn cleanup_folders(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut folders = vec![dir.to_path_buf()];
    if let Some(base) = dir.parent().and_then(std::path::Path::parent) {
        let dev = format!("{}.dev", paths::IDENTIFIER);
        for folder in [paths::IDENTIFIER, dev.as_str(), "Utter", "Utter Dev"] {
            let place = base.join(folder).join("models");
            if place != dir {
                folders.push(place);
            }
        }
    }
    folders
}

/// Files that may be a copy of a cleanup model, recognised by hash whatever their name: every
/// GGUF file in [`cleanup_folders`], and the file `cleanup_model` names if it is a path.
fn cleanup_places(dir: &std::path::Path, settings: &Settings) -> Vec<std::path::PathBuf> {
    let named: Vec<std::path::PathBuf> = settings
        .cleanup_model
        .iter()
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
        .collect();
    cleanup_model::places(&cleanup_folders(dir), &named)
}

/// The catalog entry `id` names, fetching the catalog again when the one kept does not name it.
fn cleanup_entry(dir: &std::path::Path, added: &[AddedModel], id: &str) -> Option<Entry> {
    if let Some(entry) = cleanup_model::cached(dir, added).find(id) {
        return Some(entry.clone());
    }
    match cleanup_model::refresh(dir, added) {
        Ok(catalog) => catalog.find(id).cloned(),
        Err(error) => {
            tracing::warn!(%error, "the cleanup models' list was not fetched");
            None
        }
    }
}

/// At launch: [`take_up_cleanup_catalog`], its failure only logged.
fn load_cleanup_catalog(app: &AppHandle) {
    if let Err(error) = take_up_cleanup_catalog(app) {
        tracing::info!(%error, "the cleanup models' list was not fetched; the one kept is used");
    }
}

/// Names models from the cached cleanup catalog, then fetches the latest one, renames a
/// `cleanup_model` setting that names a replaced id, and brings in any copy of a catalog model
/// already in the models folder under another file name. Done at launch and by Reload; the
/// error is why the list was not fetched, the rest done all the same.
pub(crate) fn take_up_cleanup_catalog(app: &AppHandle) -> Result<(), String> {
    let dir = app.state::<Arc<Models>>().dir.clone();
    let store = app.state::<Arc<SettingsStore>>();
    let added = store.get().cleanup_models;
    name_cleanup_models(&cleanup_model::cached(&dir, &added));
    let (catalog, fetched) = match cleanup_model::refresh(&dir, &added) {
        Ok(catalog) => (catalog, Ok(())),
        Err(error) => (cleanup_model::cached(&dir, &added), Err(error.to_string())),
    };
    name_cleanup_models(&catalog);
    let mut changed = false;
    if let Some(renamed) = store
        .get()
        .cleanup_model
        .as_deref()
        .and_then(|c| catalog.renamed(c))
    {
        match update_settings(&store, |s| s.cleanup_model = Some(renamed.clone())) {
            Ok(_) => {
                tracing::info!(cleanup_model = %renamed, "cleanup model renamed as the list names it");
                changed = true;
            }
            Err(error) => tracing::warn!(%error, "the renamed cleanup model was not saved"),
        }
    }
    let places = cleanup_model::places(std::slice::from_ref(&dir), &[]);
    for entry in &catalog.models {
        if cleanup_model::is_downloaded(&dir, entry) {
            continue;
        }
        // Only bring in what needs no download; a missing drafter waits for the person.
        let drafter_here = entry
            .drafter
            .as_ref()
            .is_none_or(|d| dir.join(&d.file).is_file());
        let Some(copy) = cleanup_model::copy_among(&dir, &places, entry) else {
            continue;
        };
        if !drafter_here {
            continue;
        }
        let state = app.state::<Arc<Models>>();
        if state.busy.swap(true, Ordering::SeqCst) {
            break;
        }
        let cancel = AtomicBool::new(false);
        let result = cleanup_model::download(&dir, entry, Some(&copy), &mut |_, _| {}, &cancel);
        state.busy.store(false, Ordering::SeqCst);
        match result {
            Ok(()) => changed = true,
            Err(error) => tracing::warn!(%error, model = %entry.id, "the copy was not taken up"),
        }
    }
    if changed {
        app.state::<Cleanup>().prewarm(&store.get());
    }
    fetched
}

/// Registers each model's name as Settings lists it, for History: the speech models' and the
/// cleanup catalog's, by id and by each old id a cleanup entry replaces.
pub(crate) fn name_cleanup_models(catalog: &cleanup_catalog::Catalog) {
    let speech = utter_engines::models::CATALOG
        .iter()
        .map(|spec| (spec.id.to_owned(), spec.label.to_owned()));
    engine_label::name_models(
        speech
            .chain(catalog.models.iter().flat_map(|entry| {
                std::iter::once(&entry.id)
                    .chain(&entry.replaces)
                    .map(|id| (id.clone(), entry.name.clone()))
            }))
            .collect(),
    );
}

/// Downloads a model, sending progress every [`PROGRESS_INTERVAL`]; `utter` going away cancels
/// it, keeping what was downloaded for the next pull to resume. `models.stop` ends it and deletes
/// that too, and the reply is then the model's row, not downloaded. An `onboarding` download goes
/// on when the asker went away, its failure then said in the banner, and its model is put in use.
fn pull_model(
    app: &AppHandle,
    id: &str,
    onboarding: bool,
    progress: &mut Progress<'_>,
) -> Result<Reply, String> {
    let state = app.state::<Arc<Models>>();
    let pull = state.start_pull(id);
    let mut last: Option<Instant> = None;
    let mut asker_gone = false;
    let mut report = |done: u64, total: u64| {
        if done < total && last.is_some_and(|at| at.elapsed() < PROGRESS_INTERVAL) {
            return;
        }
        last = Some(Instant::now());
        let line = PullProgress {
            done_mb: done as f64 / 1e6,
            total_mb: total as f64 / 1e6,
        };
        if progress.send(&line).is_err() {
            asker_gone = true;
            if !onboarding {
                pull.cancel.store(true, Ordering::SeqCst);
            }
        }
    };
    let result = download(app, id, &mut report, &pull.cancel);
    state.end_pull(&pull);
    if onboarding && !pull.stopped.load(Ordering::SeqCst) {
        let done = match &result {
            Ok(()) => use_model(app, id),
            Err(failed) => Err(failed.to_string()),
        };
        if let Err(why) = done {
            tracing::warn!(id, why, "onboarding's model is not in use");
            if asker_gone {
                banner::show(
                    app,
                    banner::Words {
                        headline: "A model did not download".to_owned(),
                        detail: "Click to open Settings and try again.".to_owned(),
                        opens: Some("setup".to_owned()),
                    },
                );
            }
            return Err(why);
        }
    }
    match result {
        // Stopped once it had begun (not refused as busy or unknown): what it left goes.
        Err(DownloadFailed::Model(_)) if pull.stopped.load(Ordering::SeqCst) => {
            discard_download(app, id).map_err(|error| error.to_string())?;
        }
        failed => failed.map_err(|failed| failed.to_string())?,
    }
    let row = model_rows(app).into_iter().find(|m| m.id == id);
    Ok(Reply::done(row))
}

/// Puts a downloaded model in use: `id` becomes dictation's speech model, or its cleanup model
/// with cleanup on and run on this computer.
fn use_model(app: &AppHandle, id: &str) -> Result<(), String> {
    save(app, |old| Ok(using_model(old, id))).map(|_| ())
}

/// `old` with the model `id` in use, as [`use_model`] says.
fn using_model(old: &Settings, id: &str) -> Settings {
    let mut next = old.clone();
    if models::spec(id).is_some() {
        next.model = Some(id.to_owned());
    } else {
        next.cleanup = true;
        next.cleanup_engine = CleanupEngine::Local;
        next.cleanup_model = Some(id.to_owned());
    }
    next
}

/// Deletes what a stopped download of `id` left in the models folder: the partial file, and
/// any of the model's files that had finished, so the next download starts from nothing.
fn discard_download(app: &AppHandle, id: &str) -> Result<(), ModelError> {
    let dir = &app.state::<Arc<Models>>().dir;
    if id == vad::MODEL.id {
        return models::remove_partial(dir, &vad::MODEL);
    }
    if id == diarizer::MODEL.id {
        // Its files download into its own folder, marked complete only once all are in.
        return match std::fs::remove_dir_all(diarizer::model_dir(dir)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(ModelError::Disk(error.to_string()))
            }
            _ => Ok(()),
        };
    }
    if id == summary_model::ID {
        return summary_model::remove(dir);
    }
    if id == qwen_words::MODEL_ID {
        return qwen_words::remove(dir);
    }
    if let Some(spec) = models::spec(id) {
        // An update stopped: the package it would have replaced stays.
        return if models::is_installed(dir, spec) {
            models::remove_partial(dir, spec)
        } else {
            models::remove(dir, spec)
        };
    }
    let added = app.state::<Arc<SettingsStore>>().get().cleanup_models;
    let catalog = cleanup_model::cached(dir, &added);
    match catalog.find(id) {
        Some(entry) => cleanup_model::remove(dir, &catalog, entry),
        None => Ok(()),
    }
}

/// Why a download did not finish. Its text is technical, for `utter models pull` and the log.
#[derive(Debug)]
pub(crate) enum DownloadFailed {
    /// Another download of the same kind is running.
    Busy,
    /// No model has this id.
    Unknown(String),
    Model(ModelError),
}

impl std::fmt::Display for DownloadFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => f.write_str("Another download is running."),
            Self::Unknown(id) => write!(f, "no model \"{id}\"; `utter models list` names them"),
            Self::Model(error) => error.fmt(f),
        }
    }
}

/// Downloads any model by id, reporting `(bytes so far, total)`. One download at a time among
/// the speech, cleanup and summary models; the meeting models have their own lock.
pub(crate) fn download(
    app: &AppHandle,
    id: &str,
    report: &mut dyn FnMut(u64, u64),
    cancel: &AtomicBool,
) -> Result<(), DownloadFailed> {
    if id == vad::MODEL.id {
        return app
            .state::<Arc<Meetings>>()
            .pull_speech_detection(report, cancel);
    }
    if id == diarizer::MODEL.id {
        return app
            .state::<Arc<Meetings>>()
            .pull_speaker_separation(report, cancel);
    }
    // Its helper runs on macOS only, so nowhere else is it a model to download.
    if id == qwen_words::MODEL_ID && cfg!(target_os = "macos") {
        let state = app.state::<Arc<Models>>();
        if state.busy.swap(true, Ordering::SeqCst) {
            return Err(DownloadFailed::Busy);
        }
        let result = qwen_words::download(&state.dir, report, cancel);
        state.busy.store(false, Ordering::SeqCst);
        return result.map_err(DownloadFailed::Model);
    }
    let speech = models::spec(id);
    let state = app.state::<Arc<Models>>();
    let cleanup = (speech.is_none() && id != summary_model::ID)
        .then(|| {
            let added = app.state::<Arc<SettingsStore>>().get().cleanup_models;
            cleanup_entry(&state.dir, &added, id)
        })
        .flatten();
    if speech.is_none() && id != summary_model::ID && cleanup.is_none() {
        return Err(DownloadFailed::Unknown(id.to_owned()));
    }
    if state.busy.swap(true, Ordering::SeqCst) {
        return Err(DownloadFailed::Busy);
    }
    let result = match (speech, &cleanup) {
        (Some(spec), _) => {
            let loaded = app.state::<Arc<utter_engines::asr::Shared>>();
            models::download(&state.dir, spec, &loaded, report, cancel)
        }
        // A copy already on this computer is brought in instead of downloaded.
        (None, Some(entry)) => {
            let settings = app.state::<Arc<SettingsStore>>().get();
            let places = cleanup_places(&state.dir, &settings);
            let copy = cleanup_model::copy_among(&state.dir, &places, entry);
            cleanup_model::download(&state.dir, entry, copy.as_deref(), report, cancel)
        }
        (None, None) => summary_model::download(&state.dir, report, cancel),
    };
    state.busy.store(false, Ordering::SeqCst);
    result.map_err(DownloadFailed::Model)?;
    if speech.is_some() {
        app.state::<Dictation>()
            .send(dictation::Command::ModelChanged);
    } else if cleanup.is_some() {
        // If settings already name it, start its helper now rather than at the next dictation.
        let settings = app.state::<Arc<SettingsStore>>().get();
        app.state::<Cleanup>().prewarm(&settings);
    }
    Ok(())
}

/// Deletes a model's files; the setting that chooses it is left as is.
fn remove_model(app: &AppHandle, id: &str) -> Result<Reply, String> {
    let state = app.state::<Arc<Models>>();
    if state.busy.load(Ordering::SeqCst) {
        return Err("A download is running; try again when it is done.".into());
    }
    let added = app.state::<Arc<SettingsStore>>().get().cleanup_models;
    let catalog = cleanup_model::cached(&state.dir, &added);
    if id == vad::MODEL.id {
        match std::fs::remove_file(vad::model_path(&state.dir)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
    } else if id == diarizer::MODEL.id {
        match std::fs::remove_dir_all(diarizer::model_dir(&state.dir)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
    } else if id == summary_model::ID {
        app.state::<Arc<SummaryHelper>>().stop();
        summary_model::remove(&state.dir).map_err(|e| e.to_string())?;
    } else if id == qwen_words::MODEL_ID {
        app.state::<Arc<crate::meeting_words::WordsHelper>>().stop();
        qwen_words::remove(&state.dir).map_err(|e| e.to_string())?;
    } else if let Some(entry) = catalog.find(id) {
        app.state::<Cleanup>().stop();
        cleanup_model::remove(&state.dir, &catalog, entry).map_err(|e| e.to_string())?;
    } else {
        let spec = models::spec(id)
            .ok_or_else(|| format!("no model \"{id}\"; `utter models list` names them"))?;
        models::remove(&state.dir, spec).map_err(|e| e.to_string())?;
        app.state::<Dictation>()
            .send(dictation::Command::ModelChanged);
    }
    Ok(Reply::done(
        model_rows(app).into_iter().find(|m| m.id == id),
    ))
}

/// What a saved change does to the cleanup helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HelperChange {
    Stop,
    Start,
}

/// Whether a settings change stops the cleanup helper (cleanup off, moved to the cloud, or no
/// model) or starts it (it became the first choice or its model changed), so it is warm before
/// the next dictation.
fn helper_change(old: &Settings, saved: &Settings) -> Option<HelperChange> {
    let unneeded = (old.cleanup && !saved.cleanup)
        || (old.cleanup_engine != CleanupEngine::Cloud
            && saved.cleanup_engine == CleanupEngine::Cloud)
        || (old.cleanup_model.is_some() && saved.cleanup_model.is_none());
    if unneeded {
        return Some(HelperChange::Stop);
    }
    let needed = Cleanup::runs_helper(saved)
        && (!Cleanup::runs_helper(old) || old.cleanup_model != saved.cleanup_model);
    needed.then_some(HelperChange::Start)
}

/// A permission's doctor check; with `open`, a missing one is requested or its settings page opened.
fn permission_check(name: &str, kind: PermissionKind, open: bool) -> Check {
    let check = |ok, detail: &str| Check::new(name, ok, detail);
    match permissions::status(kind) {
        Permission::Granted => check(true, "granted"),
        Permission::NotNeeded => check(true, "not needed on this computer"),
        Permission::NotDetermined if open => {
            permissions::request(kind);
            check(false, "not asked yet; answer the prompt Utter showed")
        }
        Permission::NotDetermined => check(false, "not asked yet").hinted("`utter doctor` asks"),
        Permission::Denied if open => {
            // Accessibility has no "not asked yet": its prompt is what puts Utter in the list
            // the settings page shows.
            if kind == PermissionKind::Accessibility {
                permissions::request(kind);
            }
            permissions::open_settings(kind);
            check(
                false,
                "not allowed; its settings page was opened: turn on Utter there",
            )
        }
        Permission::Denied => {
            check(false, "not allowed").hinted("`utter doctor` opens its settings page")
        }
    }
}

/// Every `utter doctor` check, in the order a first run needs them. With `open`, each missing
/// permission is requested or its settings page opened; `only` limits that to one check.
fn doctor(app: &AppHandle, open: bool, only: Option<&str>) -> Vec<Check> {
    let open = |name: &str| open && only.is_none_or(|only| only == name);
    let store = app.state::<Arc<SettingsStore>>();
    let settings = store.get();
    let check = |name: &str, ok: bool, detail: String| Check::new(name, ok, detail);
    let mut checks = vec![
        permission_check(
            "microphone access",
            PermissionKind::Microphone,
            open("microphone access"),
        ),
        permission_check(
            "accessibility",
            PermissionKind::Accessibility,
            open("accessibility"),
        ),
    ];
    // Calendars feed the menu's next meeting: macOS Calendar on the Mac, the accounts signed in
    // to on Windows.
    checks.push(if utter_platform::calendar::SUPPORTED {
        permission_check("calendars", PermissionKind::Calendars, open("calendars"))
    } else {
        calendars_check(&calendar_accounts())
    });
    let (listening, problem) = app.state::<Arc<HotkeyService>>().status();
    checks.push(check(
        "shortcuts",
        listening,
        if listening {
            "listening".to_owned()
        } else {
            problem.unwrap_or_else(|| "not listening".to_owned())
        },
    ));
    checks.push(match audio::input_devices() {
        Err(error) => check("microphone", false, error.to_string()),
        Ok(devices) if devices.is_empty() => check("microphone", false, "none connected".into()),
        Ok(devices) => {
            let microphone = settings.microphone();
            match (microphone, microphone.among(&devices)) {
                (Microphone::Device(id), None) => check(
                    "microphone",
                    false,
                    format!(
                        "{} is not connected, and there is no other to use",
                        missing_mic_name(id)
                    ),
                )
                .hinted("`utter mics` lists them"),
                (_, None) => check("microphone", false, "no system default".into()),
                // The built-in one stands in until the chosen one is back.
                (Microphone::Device(id), Some(d)) if microphone.missing(&devices).is_some() => {
                    check(
                        "microphone",
                        true,
                        protocol::not_connected(&missing_mic_name(id), Some(&d.name)),
                    )
                }
                (Microphone::BuiltIn, Some(d)) if d.built_in => {
                    check("microphone", true, format!("{} (built-in)", d.name))
                }
                (Microphone::BuiltIn, Some(d)) => check(
                    "microphone",
                    true,
                    format!("{} (the system default; no built-in one)", d.name),
                ),
                (Microphone::SystemDefault, Some(d)) => check(
                    "microphone",
                    true,
                    format!("{} (the system default)", d.name),
                ),
                (Microphone::Device(_), Some(d)) => check("microphone", true, d.name.clone()),
            }
        }
    });
    let dir = &app.state::<Arc<Models>>().dir;
    checks.push(match settings.model.as_deref() {
        None => {
            let suggested = crate::suggest::suggestion(app);
            check(
                "speech model",
                false,
                format!(
                    "none chosen: {} suits this computer ({})",
                    suggested.label, suggested.why
                ),
            )
            .hinted(format!(
                "pick it in Settings, or `utter models pull {id}`, then `utter config set model {id}`",
                id = suggested.id
            ))
        }
        Some(id) => match models::spec(id) {
            None => check(
                "speech model",
                false,
                format!("\"{id}\" is not in the catalog"),
            ),
            Some(spec) if models::is_installed(dir, spec) => {
                match spec.english_counterpart(&settings.language) {
                    Some(english) if models::is_installed(dir, english) => check(
                        "speech model",
                        true,
                        format!("{id}; English only runs {}", english.id),
                    ),
                    Some(english) => check(
                        "speech model",
                        true,
                        format!("{id}; English only reads better with {}", english.id),
                    )
                    .hinted(format!("`utter models pull {}`", english.id)),
                    None => check("speech model", true, id.to_owned()),
                }
            }
            Some(_) => check("speech model", false, format!("{id} is not downloaded"))
                .hinted(format!("`utter models pull {id}`")),
        },
    });
    checks.push(cleanup_check(&settings, dir));
    let problems = store.problems();
    checks.push(check(
        "settings.toml",
        problems.is_empty(),
        if problems.is_empty() {
            "reads".to_owned()
        } else {
            problems.join("; ")
        },
    ));
    checks.push(match crate::app_log::file() {
        Ok(path) => check("log", true, path.display().to_string()),
        Err(why) => check("log", false, format!("not kept in a file: {why}")),
    });
    protocol::mark_blocking(&mut checks);
    checks
}

/// Whether cleanup can run as set: off, a downloaded catalog model in `models`, the person's own
/// GGUF file, or the cloud provider accepting the stored key.
fn cleanup_check(settings: &Settings, models: &std::path::Path) -> Check {
    let check = |ok, detail: String| Check::new("cleanup", ok, detail);
    if !settings.cleanup {
        return check(true, "off".to_owned());
    }
    match settings.cleanup_engine {
        CleanupEngine::Local => match settings.cleanup_model.as_deref() {
            None => check(false, "on, but no model chosen".to_owned()).hinted(format!(
                "`utter models pull {id}`, then `utter config set cleanup_model {id}`; your own: \
                     `utter config set cleanup_model <path.gguf>`",
                id = cleanup_catalog::RECOMMENDED
            )),
            Some(chosen) => {
                match cleanup_model::cached(models, &settings.cleanup_models).find(chosen) {
                    Some(entry) if cleanup_model::is_downloaded(models, entry) => {
                        check(true, format!("local, {}", entry.name))
                    }
                    Some(entry) => cleanup_not_downloaded(
                        &entry.id,
                        cleanup_model::copy_among(models, &cleanup_places(models, settings), entry),
                    ),
                    None if std::path::Path::new(chosen).is_file() => {
                        check(true, format!("local, {chosen}"))
                    }
                    None if !std::path::Path::new(chosen).is_absolute() => check(
                        false,
                        format!(
                            "{chosen} is not among the cleanup models listed yet; Utter fetches the list when it starts online"
                        ),
                    ),
                    None => check(false, format!("no file at {chosen}")),
                }
            }
        },
        CleanupEngine::Cloud => cloud_check(settings),
    }
}

/// The cleanup check for catalog model `id` when it is not downloaded; `copy` is a copy found
/// elsewhere on this computer.
fn cleanup_not_downloaded(id: &str, copy: Option<std::path::PathBuf>) -> Check {
    match copy {
        Some(copy) => Check::new(
            "cleanup",
            false,
            format!("{id} is on this computer at {}", copy.display()),
        )
        .hinted(format!("`utter models pull {id}` brings it in")),
        None => Check::new("cleanup", false, format!("{id} is not downloaded"))
            .hinted(format!("`utter models pull {id}`")),
    }
}

/// The calendar accounts signed in to on Windows; none on the Mac.
fn calendar_accounts() -> Vec<CalendarAccount> {
    #[cfg(windows)]
    {
        crate::calendar_accounts::accounts()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

fn calendar_connect(provider: &str) -> Result<Reply, String> {
    #[cfg(windows)]
    {
        crate::calendar_accounts::connect(provider).map(Reply::done)
    }
    #[cfg(not(windows))]
    {
        let _ = provider;
        Err("The Mac reads macOS Calendar, with nothing to sign in to.".into())
    }
}

fn calendar_disconnect(provider: &str) -> Result<Reply, String> {
    #[cfg(windows)]
    {
        crate::calendar_accounts::disconnect(provider).map(Reply::done)
    }
    #[cfg(not(windows))]
    {
        let _ = provider;
        Err("The Mac reads macOS Calendar, with nothing to sign in to.".into())
    }
}

/// `utter doctor`'s calendars line on Windows: each account's sign-in. Passes with one
/// connected and none expired, and in a build that can sign in to none, which nobody can fix.
fn calendars_check(accounts: &[CalendarAccount]) -> Check {
    let said = |account: &CalendarAccount| {
        let state = match account.state {
            CalendarAccountState::Connected => "connected",
            CalendarAccountState::NotConnected => "not connected",
            CalendarAccountState::Expired => "sign-in expired",
            CalendarAccountState::NotSetUp => "not set up in this build",
        };
        format!("{} {state}", account.name)
    };
    let has = |wanted| accounts.iter().any(|a| a.state == wanted);
    let detail = accounts.iter().map(said).collect::<Vec<_>>().join("; ");
    let hint = "connect one in Settings, under Connections";
    if accounts
        .iter()
        .all(|a| a.state == CalendarAccountState::NotSetUp)
    {
        Check::new(
            "calendars",
            true,
            format!("{detail}; no next meeting is shown"),
        )
    } else if has(CalendarAccountState::Expired) {
        Check::new("calendars", false, detail)
            .hinted("connect again in Settings, under Connections")
    } else if has(CalendarAccountState::Connected) {
        Check::new("calendars", true, detail)
    } else {
        Check::new("calendars", false, detail).hinted(hint)
    }
}

/// The cleanup check for the cloud engine: an address, a stored key, and the provider accepting it.
fn cloud_check(settings: &Settings) -> Check {
    let provider = &settings.cloud_provider;
    let check = |ok, detail: String| Check::new("cleanup", ok, detail);
    let set_key = format!("`utter key set {provider}`");
    let address = match settings.cloud_address() {
        Ok(address) => address,
        Err(why) => {
            let hint = "`utter config set cloud_provider <id>`; for `custom`, then \
                        `utter config set cloud_base_url <url>`";
            return check(false, why).hinted(hint);
        }
    };
    match secrets::load(&address) {
        Err(error) => check(
            false,
            format!("{provider}: the key store did not answer: {error}"),
        ),
        Ok(None) => check(false, format!("{provider}: no API key")).hinted(set_key),
        Ok(Some(key)) => {
            let client = utter_engines::cleanup::cloud_client();
            match utter_engines::cleanup::check_key(&client, &address, &key) {
                Ok(()) => check(
                    true,
                    format!("cloud, {provider} answers with the stored key"),
                ),
                Err(error) => key_check_failed(provider, &error),
            }
        }
    }
}

/// Why the stored key's check at `provider` failed: the key refused only on HTTP 401 or 403.
fn key_check_failed(provider: &str, error: &CloudError) -> Check {
    match refused_key(error) {
        Some(why) => Check::new(
            "cleanup",
            false,
            format!("{provider} refused the stored key ({why})"),
        )
        .hinted(format!("`utter key set {provider}`")),
        None => Check::new(
            "cleanup",
            false,
            format!("{provider} could not check the stored key: {error}"),
        ),
    }
}

/// A provider's refusal of a key, HTTP 401 or 403, with what it said.
fn refused_key(error: &CloudError) -> Option<String> {
    let CleanupError::Status(code @ (401 | 403)) = error.error else {
        return None;
    };
    Some(match &error.provider_message {
        Some(message) => format!("HTTP {code}: {message}"),
        None => format!("HTTP {code}"),
    })
}

/// How long `utter keys capture` waits for Return or Escape before it gives the keys back.
const CAPTURE_LIMIT: Duration = Duration::from_secs(30);

/// Captures the next shortcut pressed through the key listener, sending what is held as it
/// changes and every second. Stops capturing if `utter` goes away or nothing is finished within
/// [`CAPTURE_LIMIT`], so shortcuts are never left off.
fn capture_keys(app: &AppHandle, progress: &mut Progress<'_>) -> Result<Reply, String> {
    let captured = |binding: Option<&Binding>| KeyCaptured {
        name: binding.and_then(|b| utter_core::shortcuts::key_names::name(b, hotkey::OS)),
        shown: binding.map(|b| b.display_name(hotkey::OS)),
    };
    let hotkeys = app.state::<Arc<HotkeyService>>();
    let (sender, received) = std::sync::mpsc::channel();
    hotkeys.capture_shortcut(move |recorded| {
        let _ = sender.send(recorded);
    })?;
    let started = Instant::now();
    let mut held: Option<Binding> = None;
    loop {
        match received.recv_timeout(Duration::from_secs(1)) {
            Ok(Recorded::Pending(binding)) => held = binding,
            Ok(Recorded::Finished(binding)) => return Ok(Reply::done(captured(binding.as_ref()))),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err("the key listener stopped".into()),
        }
        if started.elapsed() > CAPTURE_LIMIT {
            hotkeys.stop_capture(false);
            return Err("Nothing was finished in 30 s; shortcuts are back on.".into());
        }
        if progress.send(captured(held.as_ref())).is_err() {
            hotkeys.stop_capture(false);
            return Err("utter went away".into());
        }
    }
}

/// The models the cloud provider in settings.toml lists, asked with its stored key.
fn cloud_models(settings: &Settings) -> Result<Reply, String> {
    let provider = &settings.cloud_provider;
    let address = settings.cloud_address()?;
    let key = secrets::load(&address)
        .map_err(|error| format!("the key store did not answer: {error}"))?
        .ok_or_else(|| format!("no API key for {provider}: `utter key set {provider}`"))?;
    let url = format!("{address}/models");
    let models =
        utter_engines::cleanup::list_models(&utter_engines::cleanup::cloud_client(), &url, &key)
            .map_err(|error| match refused_key(&error) {
                Some(why) => format!("{provider} refused the stored key ({why})"),
                None => format!("{provider} did not list its models: {error}"),
            })?;
    Ok(Reply::done(CloudModels {
        provider: provider.clone(),
        models,
        chosen: settings.cloud_model.trim().to_owned(),
    }))
}

/// The address a provider's key is stored under: its preset's, or for an address the person
/// types (`custom`), the one settings.toml names.
fn key_address(settings: &Settings, provider: &str) -> Result<String, String> {
    let preset = providers::preset(provider).ok_or_else(|| {
        let ids: Vec<&str> = utter_core::providers::CLOUD.iter().map(|p| p.id).collect();
        format!("no provider \"{provider}\"; one of {}", ids.join(", "))
    })?;
    let address = match preset.base_url {
        Some(url) => url.to_owned(),
        None if settings.cloud_provider == preset.id => settings.cloud_base_url.clone(),
        None => {
            return Err(format!(
                "set the address first: `utter config set cloud_provider {provider}`, then `utter config set cloud_base_url <url>`"
            ));
        }
    };
    providers::normalized(&address).ok_or_else(|| format!("\"{address}\" is not an address"))
}

/// Checks the key at the provider, then keeps it in the OS key store; only a key the provider
/// takes is kept.
fn key_set(settings: &Settings, provider: &str, key: &str) -> Result<Reply, String> {
    let address = key_address(settings, provider)?;
    let key = key.trim();
    if key.is_empty() {
        return Err("no key given".into());
    }
    utter_engines::cleanup::check_key(&utter_engines::cleanup::cloud_client(), &address, key)
        .map_err(|error| match refused_key(&error) {
            Some(why) => format!("{provider} refused the key ({why}); check it and the address"),
            None => format!("{provider} could not check the key: {error}"),
        })?;
    secrets::save(&address, key).map_err(|e| e.to_string())?;
    Ok(Reply::done(KeyDone {
        provider: provider.to_owned(),
        address,
        saved: true,
    }))
}

/// Deletes a provider's key from the OS key store.
fn key_rm(settings: &Settings, provider: &str) -> Result<Reply, String> {
    let address = key_address(settings, provider)?;
    secrets::delete(&address).map_err(|e| e.to_string())?;
    Ok(Reply::done(KeyDone {
        provider: provider.to_owned(),
        address,
        saved: false,
    }))
}

/// Whether a provider's key is in the OS key store, for Settings' "Saved in Keychain".
fn key_status(settings: &Settings, provider: &str) -> Result<Reply, String> {
    let address = key_address(settings, provider)?;
    let saved = secrets::load(&address)
        .map_err(|e| e.to_string())?
        .is_some();
    Ok(Reply::done(KeyDone {
        provider: provider.to_owned(),
        address,
        saved,
    }))
}

/// What `utter status` shows.
fn status(app: &AppHandle) -> Status {
    let store = app.state::<Arc<SettingsStore>>();
    let settings = store.get();
    let models_dir = &app.state::<Arc<Models>>().dir;
    let model_installed = settings
        .model
        .as_deref()
        .and_then(models::spec)
        .is_some_and(|spec| models::is_installed(models_dir, spec));
    let (listening, hotkey_problem) = app.state::<Arc<HotkeyService>>().status();
    let mut problems = store.problems();
    problems.extend(hotkey_problem);
    let cleanup = match (settings.cleanup, settings.cleanup_engine) {
        (false, _) => "off".to_owned(),
        (true, CleanupEngine::Local) => "local".to_owned(),
        (true, CleanupEngine::Cloud) => format!("cloud ({})", settings.cloud_provider),
    };
    Status {
        version: utter_common::version::LINE.to_owned(),
        pid: std::process::id(),
        settings_file: store.path().display().to_string(),
        log_file: crate::app_log::file()
            .ok()
            .map(|path| path.display().to_string()),
        model: settings.model.clone(),
        model_installed,
        language: settings.language.clone(),
        microphone: settings.microphone.clone(),
        microphone_shown: audio::input_devices()
            .ok()
            .map(|devices| describe_microphone(settings.microphone(), &devices)),
        cleanup,
        listening,
        problems,
    }
}

/// Rereads settings.toml after a hand edit and uses what parses and validates; anything else is
/// logged, keeps its old value, and is shown by `utter status`. The file is left as written.
fn reload_if_edited(app: &AppHandle) {
    let store = app.state::<Arc<SettingsStore>>();
    let changing = lock_settings_change();
    let Some(reading) = store.reread_if_changed() else {
        return;
    };
    store.reread_with(&reading.problems);
    let old = store.get();
    let Ok((checked, refused)) = validate(&old, reading.keeping_unread(&old), OnInvalid::KeepOld)
    else {
        return;
    };
    let problems: Vec<String> = reading
        .problems
        .iter()
        .chain(&refused)
        .map(|p| p.with_outcome("the settings in use are kept"))
        .collect();
    for problem in &problems {
        tracing::warn!(%problem, "a setting edited by hand was not used");
    }
    store.set_problems(problems);
    if file::changed_keys(&old, &checked).is_empty() {
        return;
    }
    tracing::info!("settings.toml edited by hand; the changes are used");
    let saved = store.adopt(checked);
    drop(changing);
    apply_side_effects(app, &old, &saved);
}

/// Held from reading the current settings to storing the changed ones, so two changes made at
/// once (the window, `utter`, a hand edit) cannot undo each other.
static SETTINGS_CHANGE: Mutex<()> = Mutex::new(());

fn lock_settings_change() -> MutexGuard<'static, ()> {
    SETTINGS_CHANGE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// [`SettingsStore::update`] for a change that needs no validation, one at a time with the others.
pub(crate) fn update_settings(
    store: &SettingsStore,
    change: impl FnOnce(&mut Settings),
) -> std::io::Result<Settings> {
    let _changing = lock_settings_change();
    store.update(change)
}

/// Validates the settings `make` builds from the current ones, saves them and applies their side
/// effects: the step `config set` goes through. Any invalid setting saves nothing.
pub(crate) fn save(
    app: &AppHandle,
    make: impl FnOnce(&Settings) -> Result<Settings, String>,
) -> Result<Settings, String> {
    let (old, saved) = {
        let _changing = lock_settings_change();
        let store = app.state::<Arc<SettingsStore>>();
        let old = store.get();
        let (checked, _) = validate(&old, make(&old)?, OnInvalid::Refuse)?;
        let saved = store
            .update(|s| *s = checked)
            .map_err(|error| format!("not saved: {error}"))?;
        (old, saved)
    };
    apply_side_effects(app, &old, &saved);
    Ok(saved)
}

/// What [`validate`] does with an invalid setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnInvalid {
    /// Nothing changes, and the reason is the answer (`config set`).
    Refuse,
    /// That setting keeps its old value and the reason is noted (an edit of the file).
    KeepOld,
}

/// Whether the chosen provider is the one whose address the person types.
fn is_custom(settings: &Settings) -> bool {
    providers::preset(&settings.cloud_provider).is_some_and(|preset| preset.base_url.is_none())
}

/// Validates and normalizes each setting that differs between `old` and `next`. Returns the
/// settings to use and the problems with those that were kept at their old value.
fn validate(
    old: &Settings,
    mut next: Settings,
    on_invalid: OnInvalid,
) -> Result<(Settings, Vec<Problem>), String> {
    let mut refused = Vec::new();
    for key in file::changed_keys(old, &next) {
        let why = match key.as_str() {
            "model" => next
                .model
                .as_deref()
                .filter(|id| models::spec(id).is_none())
                .map(|id| format!("no model \"{id}\" in the catalog")),
            "meeting_model" => next
                .meeting_model
                .as_deref()
                .filter(|id| models::spec(id).is_none())
                .map(|id| format!("no model \"{id}\" in the catalog")),
            "language" => (!LANGUAGES.contains(&next.language.as_str())).then(|| {
                format!(
                    "\"{}\" is not offered; one of {}",
                    next.language,
                    LANGUAGES.join(", ")
                )
            }),
            "cloud_provider" => match providers::preset(&next.cloud_provider) {
                None => Some(format!("no provider \"{}\"", next.cloud_provider)),
                // A new provider brings its models, unless this change sets them, and leaves the
                // old one's address behind.
                Some(preset) => {
                    if next.cloud_base_url == old.cloud_base_url {
                        next.cloud_base_url = String::new();
                    }
                    if next.cloud_model == old.cloud_model {
                        next.cloud_model = preset.default_model.unwrap_or_default().to_owned();
                    }
                    if next.context_model == old.context_model {
                        next.context_model = preset.default_model.unwrap_or_default().to_owned();
                    }
                    None
                }
            },
            "cloud_model" | "context_model" => {
                next.cloud_model = next.cloud_model.trim().to_owned();
                next.context_model = next.context_model.trim().to_owned();
                None
            }
            // Only `custom` takes an address; a named provider's own needs no saying.
            "cloud_base_url" => match providers::normalized(&next.cloud_base_url) {
                None if next.cloud_base_url.trim().is_empty() => {
                    next.cloud_base_url = String::new();
                    None
                }
                Some(url) if next.cloud_address().as_ref() == Ok(&url) && !is_custom(&next) => {
                    next.cloud_base_url = String::new();
                    None
                }
                _ if !is_custom(&next) => Some(format!(
                    "{} has its own address; set `cloud_provider` to `custom` first",
                    next.cloud_provider
                )),
                Some(normalized) => {
                    next.cloud_base_url = normalized;
                    None
                }
                None => Some("the address needs http:// or https:// and a host".to_owned()),
            },
            shortcut => SHORTCUT_KEYS
                .iter()
                .find(|(k, _)| *k == shortcut)
                .and_then(|(_, role)| shortcut_refusal(&next, *role, &next.binding(*role))),
        };
        if let Some(why) = why {
            if on_invalid == OnInvalid::Refuse {
                return Err(format!("{key}: {why}"));
            }
            next = file::with_field_of(&next, old, &key);
            refused.push(Problem::new(Some(&key), format!("{why}; kept as it was")));
        }
    }
    // The fallback engine must differ from the first choice.
    if next.cleanup_fallback == Some(next.cleanup_engine) {
        next.cleanup_fallback = None;
    }
    Ok((next, refused))
}

/// Applies a saved change beyond the file: tells dictation of a new model or language (English
/// may run on a different model) or of another microphone to have ready, starts or stops the cleanup helper ([`helper_change`]), rebinds
/// the shortcuts, and sweeps old dictations after a shorter retention.
fn apply_side_effects(app: &AppHandle, old: &Settings, saved: &Settings) {
    if old.model != saved.model
        || old.language != saved.language
        || old.microphone != saved.microphone
        || old.dictation_sounds != saved.dictation_sounds
    {
        app.state::<Dictation>()
            .send(dictation::Command::ModelChanged);
    }
    match helper_change(old, saved) {
        Some(HelperChange::Stop) => {
            let cleanup = app.state::<Cleanup>().inner().clone();
            spawn("utter-cleanup-stop", move || cleanup.stop());
        }
        Some(HelperChange::Start) => app.state::<Cleanup>().prewarm(saved),
        None => {}
    }
    if crate::hotkey::configuration(old) != crate::hotkey::configuration(saved) {
        app.state::<Arc<HotkeyService>>().rebind(saved);
    }
    if old.delete_meeting_audio_after != saved.delete_meeting_audio_after
        || old.delete_dictation_audio_after != saved.delete_dictation_audio_after
    {
        crate::audio_cleanup::run_now(app);
    }
    if old.history_retention != saved.history_retention
        && let Ok(history) = app.state::<HistoryState>().get()
    {
        let retention = saved.history_retention.into();
        spawn("utter-history-sweep-now", move || {
            match history.sweep(retention, crate::history::now_ms()) {
                Ok(0) => {}
                Ok(removed) => tracing::info!(removed, "old dictations deleted"),
                Err(error) => tracing::warn!(%error, "History sweep failed"),
            }
        });
    }
}

/// Why `binding` cannot be used for `role`, or `None` if it can.
fn shortcut_refusal(settings: &Settings, role: Role, binding: &Binding) -> Option<String> {
    if !utter_platform::hotkey::can_listen_for(binding) {
        return Some("Windows never reports Fn; choose another key.".into());
    }
    shortcuts::refusal(role, binding, &|other| settings.binding(other))
}

#[cfg(test)]
mod tests {
    /// Onboarding's model is in use once it is in: a speech model for dictation, and a cleanup
    /// model with cleanup on, which is off until then.
    #[test]
    fn an_onboarding_model_is_put_in_use() {
        let new = Settings::default();
        let speech = using_model(&new, utter_common::suggest::MODEL);
        assert_eq!(speech.model.as_deref(), Some(utter_common::suggest::MODEL));
        assert!(!speech.cleanup);
        let both = using_model(&speech, "utter-dictation-cleanup-qwen");
        assert_eq!(both.model, speech.model);
        assert!(Cleanup::runs_helper(&both));
        assert_eq!(helper_change(&speech, &both), Some(HelperChange::Start));
    }

    use super::*;
    use crate::settings::Shortcut;

    fn with(change: impl FnOnce(&mut Settings)) -> Settings {
        let mut settings = Settings::default();
        change(&mut settings);
        settings
    }

    #[test]
    fn the_calendars_check_names_each_account() {
        use CalendarAccountState::{Connected, Expired, NotConnected, NotSetUp};
        let accounts = |google, outlook| {
            [("Google Calendar", google), ("Outlook", outlook)].map(|(name, state)| {
                CalendarAccount {
                    provider: String::new(),
                    name: name.into(),
                    state,
                }
            })
        };
        let connected = calendars_check(&accounts(Connected, NotConnected));
        assert!(connected.ok);
        assert_eq!(
            connected.detail,
            "Google Calendar connected; Outlook not connected"
        );
        assert!(!calendars_check(&accounts(Connected, Expired)).ok);
        assert!(!calendars_check(&accounts(NotConnected, NotSetUp)).ok);
        assert!(calendars_check(&accounts(NotSetUp, NotSetUp)).ok);
    }

    /// A new install answers each shortcut with the key that works, not as unset or off; one
    /// turned off is "off".
    #[test]
    fn config_get_answers_the_shortcuts_in_effect() {
        let shortcuts = |settings: &Settings| -> Vec<_> {
            settings_in_effect(settings)
                .into_iter()
                .filter(|setting| setting.key.starts_with("shortcuts."))
                .map(|setting| {
                    let value = setting.value.expect("a key in effect");
                    (setting.key, value.as_str().expect("its name").to_owned())
                })
                .collect()
        };
        let expected = |toggle: &str, note: &str| {
            vec![
                (
                    "shortcuts.hold".to_owned(),
                    crate::settings::hold_presets()[0].clone(),
                ),
                ("shortcuts.toggle".to_owned(), toggle.to_owned()),
                ("shortcuts.note".to_owned(), note.to_owned()),
            ]
        };
        let fresh = if cfg!(target_os = "macos") {
            expected("Cmd + Right Option", "Option + S")
        } else {
            expected("off", "off")
        };
        assert_eq!(shortcuts(&Settings::default()), fresh);
        let off = with(|s| {
            s.toggle_shortcut = Some(Shortcut::from(&Binding::DISABLED));
            s.note_shortcut = Some(Shortcut::from(&Binding::DISABLED));
        });
        assert_eq!(shortcuts(&off), expected("off", "off"));
    }

    /// A cleanup model's copy is looked for in this models folder and in another Utter's, and at
    /// the file `cleanup_model` names; a model's id is not a file.
    #[test]
    fn a_cleanup_models_copy_is_looked_for_where_it_may_be() {
        let dir = std::path::Path::new("/support/com.harishchandrapal.utterx/models");
        let folders = cleanup_folders(dir);
        assert_eq!(folders.len(), 4, "{folders:?}");
        assert_eq!(folders[0], dir);
        assert!(folders.iter().all(|f| f.ends_with("models")), "{folders:?}");
        // Absolute on every OS: "/m/mine.gguf" has no drive on Windows.
        let file = std::env::temp_dir().join("mine.gguf");
        let mine = with(|s| s.cleanup_model = Some(file.to_string_lossy().into_owned()));
        assert_eq!(cleanup_places(dir, &mine), [file]);
        let named = with(|s| s.cleanup_model = Some(cleanup_catalog::RECOMMENDED.into()));
        assert!(cleanup_places(dir, &named).is_empty());
    }

    #[test]
    fn the_doctor_says_a_cleanup_model_not_listed_yet_waits_for_the_list() {
        let models = std::env::temp_dir()
            .join(format!("utter-cleanup-check-{}", std::process::id()))
            .join("models");
        let settings = with(|s| {
            s.cleanup = true;
            s.cleanup_model = Some(cleanup_catalog::RECOMMENDED.into());
        });
        let check = cleanup_check(&settings, &models);
        assert!(!check.ok);
        assert!(
            check
                .detail
                .starts_with("utter-dictation-cleanup is not among the cleanup models listed yet"),
            "{}",
            check.detail
        );
    }

    #[test]
    fn config_set_refuses_what_settings_would_refuse() {
        let old = Settings::default();
        let unknown = with(|s| s.model = Some("nope".into()));
        let why = validate(&old, unknown, OnInvalid::Refuse).expect_err("refused");
        assert!(why.starts_with("model:"));
        let unknown = with(|s| s.meeting_model = Some("nemotron-typo".into()));
        let why = validate(&old, unknown, OnInvalid::Refuse).expect_err("refused");
        assert!(why.starts_with("meeting_model:"));
        let hindi = with(|s| s.language = "hi".into());
        assert!(validate(&old, hindi, OnInvalid::Refuse).is_err());
        let chosen = with(|s| s.model = Some("nemotron-3.5-1120ms".into()));
        let (checked, refused) = validate(&old, chosen, OnInvalid::Refuse).expect("used");
        assert_eq!(checked.model.as_deref(), Some("nemotron-3.5-1120ms"));
        assert!(refused.is_empty());
    }

    #[test]
    fn an_edit_keeps_the_old_value_of_what_does_not_check_out() {
        let old = with(|s| s.language = "en".into());
        let edited = with(|s| {
            s.language = "hi".into();
            s.cleanup = true;
        });
        let (checked, refused) = validate(&old, edited, OnInvalid::KeepOld).expect("applied");
        assert_eq!(checked.language, "en");
        assert!(checked.cleanup);
        assert_eq!(refused.len(), 1);
        assert_eq!(refused[0].key.as_deref(), Some("language"));
    }

    #[test]
    fn a_new_provider_brings_its_address_and_the_engine_is_no_fallback() {
        let old = Settings::default();
        let next = with(|s| {
            s.cloud_provider = "openai".into();
            s.cleanup_fallback = Some(CleanupEngine::Local);
        });
        let (checked, _) = validate(&old, next, OnInvalid::Refuse).expect("used");
        let openai = providers::preset("openai").expect("preset");
        assert_eq!(checked.cloud_address().ok().as_deref(), openai.base_url);
        assert_eq!(checked.cleanup_fallback, None);
    }

    /// An address belongs to `custom` alone: a named provider refuses one, and a change of
    /// provider leaves the old address behind.
    #[test]
    fn only_a_custom_provider_takes_an_address() {
        let url = "https://llm.example.com/v1";
        let on_groq = with(|s| s.cloud_base_url = url.into());
        let why = validate(&Settings::default(), on_groq, OnInvalid::Refuse).expect_err("refused");
        assert!(why.contains("custom"), "{why}");
        let custom = with(|s| {
            s.cloud_provider = "custom".into();
            s.cloud_base_url = format!("{url}/");
        });
        let (custom, _) = validate(&Settings::default(), custom, OnInvalid::Refuse).expect("used");
        assert_eq!(custom.cloud_address().as_deref(), Ok(url));
        let back = Settings {
            cloud_provider: "groq".into(),
            ..custom.clone()
        };
        let (back, _) = validate(&custom, back, OnInvalid::Refuse).expect("used");
        assert_eq!(back.cloud_base_url, "");
    }

    /// The helper starts as soon as a change makes it the first choice or changes its model,
    /// and stops when a change leaves it unneeded.
    #[test]
    fn a_change_starts_or_stops_the_cleanup_helper() {
        let off = Settings::default();
        let here = with(|s| {
            s.cleanup = true;
            s.cleanup_model = Some(cleanup_catalog::RECOMMENDED.into());
        });
        let other = with(|s| {
            s.cleanup = true;
            s.cleanup_model = Some("/m/mine.gguf".into());
        });
        let cloud = with(|s| {
            s.cleanup = true;
            s.cleanup_engine = CleanupEngine::Cloud;
            s.cleanup_model = Some(cleanup_catalog::RECOMMENDED.into());
            s.cleanup_fallback = Some(CleanupEngine::Local);
        });
        let unnamed = with(|s| s.cleanup = true);
        assert_eq!(helper_change(&off, &here), Some(HelperChange::Start));
        assert_eq!(helper_change(&cloud, &here), Some(HelperChange::Start));
        assert_eq!(helper_change(&here, &other), Some(HelperChange::Start));
        assert_eq!(helper_change(&here, &here), None);
        assert_eq!(helper_change(&here, &off), Some(HelperChange::Stop));
        assert_eq!(helper_change(&here, &cloud), Some(HelperChange::Stop));
        assert_eq!(helper_change(&here, &unnamed), Some(HelperChange::Stop));
        // A second choice on this computer starts only when it is needed.
        assert_ne!(helper_change(&off, &cloud), Some(HelperChange::Start));
        assert_eq!(helper_change(&off, &unnamed), None);
    }

    /// `utter doctor` says the key was refused only when the provider said so, and what it said.
    #[test]
    fn the_key_is_called_refused_only_on_401_or_403() {
        let error = |code, said: Option<&str>| CloudError {
            error: CleanupError::Status(code),
            provider_message: said.map(str::to_owned),
            retry_after: None,
        };
        let refused = key_check_failed("groq", &error(401, Some("Invalid API Key")));
        assert_eq!(
            refused.detail,
            "groq refused the stored key (HTTP 401: Invalid API Key)"
        );
        assert_eq!(refused.hint.as_deref(), Some("`utter key set groq`"));
        assert_eq!(
            key_check_failed("groq", &error(500, Some("overloaded"))).said(),
            "groq could not check the stored key: the provider answered HTTP 500: overloaded"
        );
        let unreachable = CloudError::from(CleanupError::TimedOut);
        assert!(
            !key_check_failed("groq", &unreachable)
                .said()
                .contains("refused")
        );
        assert!(
            !key_check_failed("groq", &unreachable)
                .said()
                .contains("helper")
        );
    }
}
