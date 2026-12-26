//! Cleanup models the person adds in Settings → AI & Models: a `.gguf` file picked there, brought into
//! the models folder, and kept with its name, runtime and prompt in settings.toml
//! (`cleanup_models`). Utter is their only writer.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, UNIX_EPOCH};

use tauri::{AppHandle, Manager, WebviewWindow};
use tauri_plugin_dialog::DialogExt;
use utter_common::protocol::{
    AddedCleanupModel, ModelChoice, ModelFile, ModelsCatalog, PullProgress, Reply,
};
use utter_common::socket::Progress;
use utter_core::models::cleanup_catalog::{AddedModel, Catalog, Drafter, Prompt, Runtime};
use utter_engines::cleanup_model;

use crate::commands::Models;
use crate::control::{name_cleanup_models, take_up_cleanup_catalog, update_settings};
use crate::settings::SettingsStore;

/// How often a file being read reports how far it has come.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// What the Add and Edit sheet sends: names as [`ModelsCatalog`] offers them, and the drafter's
/// file (a path, or the name an edited model's drafter already has).
pub struct Form {
    pub name: String,
    pub detail: String,
    pub runtime: String,
    pub prompt: String,
    pub drafter: Option<String>,
}

/// Opens the OS's file picker over the window for one `.gguf` file; its path, or `None` when
/// the person cancels.
#[tauri::command]
pub async fn models_pick_file(window: WebviewWindow) -> Option<String> {
    let dialog = window
        .dialog()
        .file()
        .set_parent(&window)
        .add_filter("GGUF model", &["gguf"]);
    tauri::async_runtime::spawn_blocking(move || dialog.blocking_pick_file())
        .await
        .ok()
        .flatten()
        .and_then(|picked| picked.into_path().ok())
        .map(|path| path.display().to_string())
}

/// When the published list was fetched, the models added, and what they can run on.
pub fn catalog(app: &AppHandle) -> ModelsCatalog {
    let dir = &app.state::<Arc<Models>>().dir;
    let added = app.state::<Arc<SettingsStore>>().get().cleanup_models;
    let models = cleanup_model::cached(dir, &added);
    ModelsCatalog {
        fetched_ms: cleanup_model::fetched_at(dir)
            .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
            .map(|since| since.as_millis() as f64),
        added: added.iter().map(|model| shown(model, &models)).collect(),
        runtimes: Runtime::ALL
            .iter()
            .map(|r| choice(r.name(), r.label(), r.about()))
            .collect(),
        prompts: Prompt::ALL
            .iter()
            .map(|p| choice(p.name(), p.label(), p.about()))
            .collect(),
    }
}

fn choice(name: &str, label: &str, about: &str) -> ModelChoice {
    ModelChoice {
        name: name.to_owned(),
        label: label.to_owned(),
        about: about.to_owned(),
    }
}

/// `model` as the sheet shows it; `catalog` tells whether another model shares its drafter.
fn shown(model: &AddedModel, catalog: &Catalog) -> AddedCleanupModel {
    AddedCleanupModel {
        id: model.id.clone(),
        name: model.name.clone(),
        detail: model.detail.clone(),
        file: model.file.clone(),
        size_mb: model.size_bytes as f64 / 1e6,
        runtime: model.runtime.name().to_owned(),
        prompt: model.prompt.name().to_owned(),
        drafter: model.drafter.as_ref().map(|d| d.file.clone()),
        drafter_shared: model
            .drafter
            .as_ref()
            .is_some_and(|d| cleanup_model::file_used(catalog, &d.file, Some(&model.id))),
    }
}

/// Fetches the published list again and brings in any copy in the models folder; the catalog
/// as it then stands, or why the list was not fetched.
pub fn reload(app: &AppHandle) -> Result<Reply, String> {
    take_up_cleanup_catalog(app)
        .map_err(|why| format!("The published list was not fetched: {why}"))?;
    Ok(Reply::done(catalog(app)))
}

/// Reads a picked file's size and SHA-256, with progress lines as it goes.
pub fn inspect(app: &AppHandle, path: &str, progress: &mut Progress<'_>) -> Result<Reply, String> {
    let dir = &app.state::<Arc<Models>>().dir;
    let path = Path::new(path);
    let mut last: Option<Instant> = None;
    let mut report = |done: u64, total: u64| {
        if done < total && last.is_some_and(|at| at.elapsed() < PROGRESS_INTERVAL) {
            return;
        }
        last = Some(Instant::now());
        let _ = progress.send(&PullProgress {
            done_mb: done as f64 / 1e6,
            total_mb: total as f64 / 1e6,
        });
    };
    let (size, sha256) =
        cleanup_model::inspect(dir, path, &mut report).map_err(|error| error.to_string())?;
    Ok(Reply::done(ModelFile {
        path: path.display().to_string(),
        file: file_name(path)?,
        size_mb: size as f64 / 1e6,
        sha256,
    }))
}

fn file_name(path: &Path) -> Result<String, String> {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| name.ends_with(".gguf"))
        .map(str::to_owned)
        .ok_or_else(|| format!("{} is not a .gguf file", path.display()))
}

/// Adds the model at `path`: brought into the models folder under its own name and kept in
/// settings.toml, under an id made from that name.
pub fn add(app: &AppHandle, path: &str, form: Form) -> Result<Reply, String> {
    let state = app.state::<Arc<Models>>();
    let store = app.state::<Arc<SettingsStore>>();
    let settings = store.get();
    let catalog = cleanup_model::cached(&state.dir, &settings.cleanup_models);
    let path = Path::new(path);
    let (size, sha256) = cleanup_model::inspect(&state.dir, path, &mut |_, _| {})
        .map_err(|error| error.to_string())?;
    if let Some(listed) = catalog.models.iter().find(|entry| entry.sha256 == sha256) {
        return Err(format!("This file is already listed as {}.", listed.name));
    }
    let stem = file_name(path)?.trim_end_matches(".gguf").to_owned();
    let id = free_id(&stem, |id| catalog.find(id).is_some());
    let model = with_fields(
        AddedModel {
            id,
            name: String::new(),
            detail: String::new(),
            file: file_name(path)?,
            sha256,
            size_bytes: size,
            runtime: Runtime::Qwen,
            prompt: Prompt::Utter,
            drafter: None,
        },
        &form,
    )?;
    let _busy = Busy::take(&state)?;
    cleanup_model::bring_in_file(&state.dir, path, size, &model.sha256)
        .map_err(|error| error.to_string())?;
    let model = with_drafter(model, &form, &state.dir)?;
    let saved = update_settings(&store, |s| s.cleanup_models.push(model.clone()))
        .map_err(|error| error.to_string())?;
    let catalog = cleanup_model::cached(&state.dir, &saved.cleanup_models);
    name_cleanup_models(&catalog);
    tracing::info!(model = %model.id, "cleanup model added");
    Ok(Reply::done(shown(&model, &catalog)))
}

/// Changes an added model's name, line, runtime, prompt and drafter; its file stays. With
/// `delete_old_drafter`, a drafter taken off or swapped has its file deleted once the change is
/// saved, unless another model uses it.
pub fn edit(
    app: &AppHandle,
    id: &str,
    form: Form,
    delete_old_drafter: bool,
) -> Result<Reply, String> {
    let state = app.state::<Arc<Models>>();
    let store = app.state::<Arc<SettingsStore>>();
    let Some(current) = store
        .get()
        .cleanup_models
        .into_iter()
        .find(|model| model.id == id)
    else {
        return Err(format!("no added cleanup model \"{id}\""));
    };
    let old_drafter = current.drafter.as_ref().map(|d| d.file.clone());
    let model = with_fields(current, &form)?;
    let _busy = Busy::take(&state)?;
    let model = with_drafter(model, &form, &state.dir)?;
    let saved = update_settings(&store, |s| {
        if let Some(slot) = s.cleanup_models.iter_mut().find(|m| m.id == model.id) {
            *slot = model.clone();
        }
    })
    .map_err(|error| error.to_string())?;
    let catalog = cleanup_model::cached(&state.dir, &saved.cleanup_models);
    name_cleanup_models(&catalog);
    if delete_old_drafter && let Some(old) = left_behind(old_drafter, &model) {
        let deleted = cleanup_model::remove_unused(&state.dir, &catalog, &old)
            .map_err(|error| format!("Saved, but {old} was not deleted: {error}"))?;
        tracing::info!(model = %model.id, file = %old, deleted, "old drafter let go");
    }
    Ok(Reply::done(shown(&model, &catalog)))
}

/// The drafter file `model` had before an edit, `old`, when the edit took it off or swapped it.
fn left_behind(old: Option<String>, model: &AddedModel) -> Option<String> {
    old.filter(|old| model.drafter.as_ref().is_none_or(|d| d.file != *old))
}

/// Takes an added model out of Utter, deleting its files first with `delete_files`. Refused
/// while cleanup uses it.
pub fn forget(app: &AppHandle, id: &str, delete_files: bool) -> Result<Reply, String> {
    let state = app.state::<Arc<Models>>();
    let store = app.state::<Arc<SettingsStore>>();
    let settings = store.get();
    let catalog = cleanup_model::cached(&state.dir, &settings.cleanup_models);
    let Some(entry) = catalog.models.iter().find(|e| e.id == id && e.local) else {
        return Err(format!("no added cleanup model \"{id}\""));
    };
    let chosen = settings
        .cleanup_model
        .as_deref()
        .and_then(|chosen| catalog.find(chosen));
    if chosen.is_some_and(|c| c.id == id) {
        return Err("In use for cleanup. Pick another cleanup model in AI & Models first.".into());
    }
    let _busy = Busy::take(&state)?;
    if delete_files {
        cleanup_model::remove(&state.dir, &catalog, entry).map_err(|error| error.to_string())?;
    }
    update_settings(&store, |s| s.cleanup_models.retain(|m| m.id != id))
        .map_err(|error| error.to_string())?;
    tracing::info!(model = %id, delete_files, "added cleanup model taken out");
    Ok(Reply::done(()))
}

/// `model` with the sheet's name, line, runtime and prompt, checked before any file is copied.
fn with_fields(mut model: AddedModel, form: &Form) -> Result<AddedModel, String> {
    let name = form.name.trim();
    if name.is_empty() {
        return Err("Give the model a name.".into());
    }
    model.name = name.to_owned();
    model.detail = form.detail.trim().to_owned();
    model.runtime =
        Runtime::named(&form.runtime).ok_or_else(|| format!("no runtime \"{}\"", form.runtime))?;
    model.prompt =
        Prompt::named(&form.prompt).ok_or_else(|| format!("no prompt \"{}\"", form.prompt))?;
    if model.runtime == Runtime::Gemma && form.drafter.is_none() {
        return Err("A Gemma model needs its drafter.".into());
    }
    Ok(model)
}

/// `model` with the sheet's drafter brought in, once the whole model checks out.
fn with_drafter(mut model: AddedModel, form: &Form, dir: &Path) -> Result<AddedModel, String> {
    model.drafter = drafter(dir, form.drafter.as_deref(), model.drafter.take())?;
    match model.problem() {
        Some(problem) => Err(format!("{}.", capital(&problem))),
        None => Ok(model),
    }
}

/// The drafter `given` names: none, the one `current` already has (by its file name), or the
/// file at a path, brought into the models folder.
fn drafter(
    dir: &Path,
    given: Option<&str>,
    current: Option<Drafter>,
) -> Result<Option<Drafter>, String> {
    let Some(given) = given else {
        return Ok(None);
    };
    if let Some(current) = current.filter(|d| d.file == given) {
        return Ok(Some(current));
    }
    let path = Path::new(given);
    if !path.is_absolute() {
        return Err(format!("no drafter file \"{given}\""));
    }
    let (size, sha256) =
        cleanup_model::inspect(dir, path, &mut |_, _| {}).map_err(|error| error.to_string())?;
    let file = cleanup_model::bring_in_file(dir, path, size, &sha256)
        .map_err(|error| error.to_string())?;
    Ok(Some(Drafter {
        url: String::new(),
        file,
        sha256,
        size_bytes: size,
    }))
}

/// `stem` as an id (lowercase letters, digits, `.`, `-` and `_`), with `-2`, `-3`… added while
/// `taken` says it is.
fn free_id(stem: &str, taken: impl Fn(&str) -> bool) -> String {
    let base: String = stem
        .chars()
        .map(|c| match c.to_ascii_lowercase() {
            c @ ('a'..='z' | '0'..='9' | '.' | '-' | '_') => c,
            _ => '-',
        })
        .collect();
    let base = if base.is_empty() {
        "model".to_owned()
    } else {
        base
    };
    let mut id = base.clone();
    let mut n = 2;
    while taken(&id) || id == utter_core::models::cleanup_catalog::RECOMMENDED {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The models folder held for one change: no download runs meanwhile.
struct Busy<'a>(&'a Models);

impl<'a> Busy<'a> {
    fn take(models: &'a Models) -> Result<Self, String> {
        if models.busy.swap(true, Ordering::SeqCst) {
            return Err("A download is running; try again when it is done.".into());
        }
        Ok(Self(models))
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_drafter_file(file: Option<&str>) -> AddedModel {
        AddedModel {
            id: "m".into(),
            name: "M".into(),
            detail: String::new(),
            file: "m.gguf".into(),
            sha256: String::new(),
            size_bytes: 0,
            runtime: Runtime::Gemma,
            prompt: Prompt::Utter,
            drafter: file.map(|file| Drafter {
                url: String::new(),
                file: file.into(),
                sha256: String::new(),
                size_bytes: 0,
            }),
        }
    }

    #[test]
    fn a_drafter_taken_off_or_swapped_is_left_behind_and_a_kept_one_is_not() {
        let old = || Some("old-d.gguf".to_owned());
        assert_eq!(
            left_behind(old(), &with_drafter_file(None)).as_deref(),
            Some("old-d.gguf")
        );
        assert_eq!(
            left_behind(old(), &with_drafter_file(Some("new-d.gguf"))).as_deref(),
            Some("old-d.gguf")
        );
        assert_eq!(
            left_behind(old(), &with_drafter_file(Some("old-d.gguf"))),
            None
        );
        assert_eq!(
            left_behind(None, &with_drafter_file(Some("new-d.gguf"))),
            None
        );
    }

    #[test]
    fn an_id_is_made_from_the_file_name_and_never_taken() {
        assert_eq!(free_id("My Model_v5.Q4", |_| false), "my-model_v5.q4");
        assert_eq!(free_id("m", |id| id == "m" || id == "m-2"), "m-3");
        assert_eq!(
            free_id("utter-dictation-cleanup", |_| false),
            "utter-dictation-cleanup-2"
        );
    }
}
