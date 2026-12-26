//! History rows as `utter history` shows them, the word diff of what cleanup changed, and Copy.

use crate::commands::{HistoryState, Models};
use crate::dictation::Dictation;
use crate::history::History;
use crate::settings::SettingsStore;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tauri::{AppHandle, Manager};
use utter_core::audio_retention::AUDIO_DELETED;
use utter_core::dictation::delivery_target::DeliveryOutcome;
use utter_core::diff::word_diff;
use utter_core::history::edit_vector::EditVector;
use utter_core::history::item::{Intent, Item};
use utter_core::models::engine_label;
use utter_engines::models;

/// One stage of a dictation's time.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct StageTime {
    /// `context`, `transcribed`, `cleaned`, `delivered`.
    pub label: String,
    pub ms: u32,
}

/// The words quoted under a row's text, with what they are.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct Quote {
    /// "As heard", "As selected", "Cleanup suggested, not used", "Corrected by you".
    pub label: String,
    pub text: String,
}

/// A model that worked on a dictation, and the computer it ran on when it ran here.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsed {
    /// As the catalog names it: `Nemotron`, `Utter dictation cleanup Gemma v4-rules (local)`.
    pub name: String,
    /// "this Mac" or "this PC" when it ran on this computer.
    pub device: Option<String>,
}

impl ModelUsed {
    /// The model behind an engine label, `None` for no engine.
    fn from_label(label: Option<&str>) -> Option<Self> {
        let label = label?;
        Some(Self {
            name: engine_label::display(label)?,
            device: engine_label::is_on_device(engine_label::producer(label))
                .then(|| this_computer().to_owned()),
        })
    }
}

/// One dictation as the Dictation page shows it.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: String,
    /// When it was recorded, in Unix milliseconds.
    #[specta(type = specta_typescript::Number)]
    pub recorded_ms: f64,
    /// The same on this computer's clock, `2026-10-14 09:30`.
    pub recorded: String,
    /// The words History shows: as cleaned, or as heard after Undo AI Edit.
    pub text: String,
    /// What is quoted under the text, in order.
    pub quotes: Vec<Quote>,
    /// Why it did not complete.
    pub failure: Option<String>,
    pub app: Option<String>,
    /// The app's identifier, for its icon.
    pub bundle_id: Option<String>,
    /// What marks the row out: a language other than English, `rewrite`, the transform, `raw`,
    /// `corrected`, how delivery ended.
    pub marks: Vec<String>,
    /// How long the speech lasted.
    pub duration_ms: Option<u32>,
    pub stages: Vec<StageTime>,
    pub total_ms: Option<u32>,
    /// The engines, where they ran, and the edit after paste.
    pub provenance: Vec<String>,
    /// The speech model that heard it, and the cleanup model that cleaned it.
    pub speech_model: Option<ModelUsed>,
    pub cleanup_model: Option<ModelUsed>,
    pub has_audio: bool,
    /// Why its audio is gone, when it was deleted for its age; its text stays.
    pub no_audio: Option<String>,
    /// Cleanup changed the words, so the diff and Undo AI Edit apply.
    pub cleanup_changed: bool,
    pub final_text_is_raw: bool,
    pub corrected: bool,
    /// The text a Rewrite or a transform was given.
    pub selected: Option<String>,
    /// Being cleaned again or retried now.
    pub cleaning: bool,
    /// Retry applies: a dictation that did not finish, with its recording, and a speech model
    /// ready to transcribe it.
    pub can_retry: bool,
    /// Clean Again applies: a dictation with a transcript.
    pub can_clean_again: bool,
}

/// What decides whether a row offers Retry and Clean Again.
struct RedoInputs<'a> {
    dictation: &'a Dictation,
    /// A speech model is chosen and downloaded.
    model_ready: bool,
}

/// Builds the Dictation page's view of one stored dictation.
fn entry(item: Item, history: &History, redoable: &RedoInputs<'_>) -> HistoryEntry {
    let mut quotes = Vec::new();
    if item.cleanup_changed_text() {
        let (label, text) = if item.final_text_is_raw {
            ("Cleanup suggested, not used", &item.cleaned_text)
        } else if item.intent == Intent::Transform {
            ("As selected", &item.raw_transcript)
        } else {
            ("As heard", &item.raw_transcript)
        };
        quotes.push(Quote {
            label: label.into(),
            text: text.clone(),
        });
    }
    if let Some(corrected) = &item.corrected_text {
        quotes.push(Quote {
            label: "Corrected by you".into(),
            text: corrected.clone(),
        });
    }
    let mut marks = Vec::new();
    if let Some(language) = item.language.as_deref().filter(|l| !l.is_empty())
        && language.to_lowercase() != "en"
    {
        marks.push(language.to_lowercase());
    }
    if item.intent.is_rewrite() {
        marks.push("rewrite".into());
    }
    if let Some(name) = &item.transform_name {
        marks.push(name.to_lowercase());
    }
    if item.final_text_is_raw {
        marks.push("raw".into());
    }
    if item.corrected_text.is_some() {
        marks.push("corrected".into());
    }
    if let Some(mark) = item
        .delivery_outcome
        .as_deref()
        .and_then(DeliveryOutcome::from_serialized)
        .and_then(|outcome| outcome.row_mark())
    {
        marks.push(mark.into());
    }
    let cleaning = redoable.dictation.is_busy(&item.id);
    if cleaning {
        marks.push("cleaning\u{2026}".into());
    }
    let stages = [
        ("context", item.context_ms),
        ("transcribed", item.transcription_ms),
        ("cleaned", item.cleanup_ms),
        ("delivered", item.delivery_ms),
    ]
    .into_iter()
    .filter_map(|(label, ms)| {
        ms.filter(|ms| *ms > 0).map(|ms| StageTime {
            label: label.into(),
            ms: ms as u32,
        })
    })
    .collect();
    let mut provenance = Vec::new();
    let transcription = item.transcription_engine.as_deref().unwrap_or_default();
    if let Some(heard) = engine_label::display(transcription) {
        provenance.push(heard);
    }
    if let Some(cleaned) = item
        .cleanup_engine
        .as_deref()
        .and_then(engine_label::display)
    {
        provenance.push(cleaned);
    }
    if engine_label::is_on_device(transcription) {
        provenance.push(format!("on {}", this_computer()));
    }
    if let Some(vector) = item.edit_vector.as_deref().and_then(EditVector::parse) {
        provenance.push(if vector.is_untouched() {
            "untouched after paste".into()
        } else {
            format!(
                "edited {}% after paste",
                (vector.edited_fraction() * 100.0).round() as u32
            )
        });
    }
    let has_audio = item
        .audio_file
        .as_deref()
        .is_some_and(|name| history.audio_dir().join(name).is_file());
    // A row names its recording only once it is written, and only the setting deleting old
    // dictation audio removes one a row still names.
    let no_audio = (item.audio_file.is_some() && !has_audio).then(|| AUDIO_DELETED.to_owned());
    // Rows from the removed Rewrite and transform features are not run again.
    let dictated = item.intent == Intent::Dictation;
    HistoryEntry {
        can_retry: dictated && item.failed() && has_audio && redoable.model_ready,
        can_clean_again: dictated && !cleaning && !item.raw_transcript.trim().is_empty(),
        cleaning,
        recorded_ms: item.recorded_ms as f64,
        recorded: crate::answers::local_time(item.recorded_ms),
        text: item.final_text().to_owned(),
        failure: item.failure_reason.clone(),
        duration_ms: item.duration_ms.filter(|ms| *ms > 0).map(|ms| ms as u32),
        total_ms: item.total_ms().map(|ms| ms as u32),
        cleanup_changed: item.cleanup_changed_text(),
        final_text_is_raw: item.final_text_is_raw,
        corrected: item.corrected_text.is_some(),
        quotes,
        marks,
        stages,
        provenance,
        has_audio,
        no_audio,
        speech_model: ModelUsed::from_label(item.transcription_engine.as_deref()),
        cleanup_model: ModelUsed::from_label(item.cleanup_engine.as_deref()),
        id: item.id,
        app: item.app,
        bundle_id: item.bundle_id,
        selected: item.selected_text,
    }
}

/// "this Mac" or "this PC", as the pages say it.
pub(crate) fn this_computer() -> &'static str {
    if cfg!(target_os = "macos") {
        "this Mac"
    } else {
        "this PC"
    }
}

/// The dictations `query` finds, newest first and at most `limit` of them; every one for an empty
/// query. Blocking.
pub fn list(
    app: &AppHandle,
    query: &str,
    limit: Option<usize>,
) -> Result<Vec<HistoryEntry>, String> {
    let history = app.state::<HistoryState>().get()?;
    let found = history.search(query)?;
    Ok(entries(
        app,
        &history,
        found.into_iter().take(limit.unwrap_or(usize::MAX)),
    ))
}

/// `items` as the Dictation page shows them. Blocking: it looks for each one's recording.
pub fn entries(
    app: &AppHandle,
    history: &History,
    items: impl IntoIterator<Item = Item>,
) -> Vec<HistoryEntry> {
    let settings = app.state::<Arc<SettingsStore>>().get();
    let models_dir = &app.state::<Arc<Models>>().dir;
    // Retry uses the dictation model for the chosen language.
    let model_ready = settings
        .model
        .as_deref()
        .and_then(models::spec)
        .map(|chosen| models::for_dictation(models_dir, chosen, &settings.language))
        .is_some_and(|spec| models::is_installed(models_dir, spec));
    let redoable = RedoInputs {
        dictation: &app.state::<Dictation>(),
        model_ready,
    };
    items
        .into_iter()
        .map(|item| entry(item, history, &redoable))
        .collect()
}

/// Puts the text History shows for dictation `id` on the clipboard and returns it. Blocking.
pub fn copy_dictation(history: &History, id: &str) -> Result<String, String> {
    let item = history.get(id)?.ok_or(GONE)?;
    let text = item.final_text().to_owned();
    if text.trim().is_empty() {
        return Err("This dictation has no words to copy.".into());
    }
    utter_platform::delivery::copy(&text).map_err(|e| e.to_string())?;
    Ok(text)
}

/// Puts the last dictation's words on the clipboard, as History shows them. Blocking.
pub fn copy_last_dictation(history: &History) -> Result<String, String> {
    let item = history
        .newest_with_words()?
        .ok_or("There is no dictation to copy.")?;
    copy_dictation(history, &item.id)
}

/// The error when a row was deleted before its action ran.
pub const GONE: &str = "That dictation is no longer kept.";

/// One run of a word diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DiffSegment {
    /// `equal`, `deleted` or `inserted`.
    pub kind: String,
    pub text: String,
}

/// The word diff from the transcript to the cleaned text.
pub fn diff(heard: &str, cleaned: &str) -> Vec<DiffSegment> {
    word_diff::segments(heard, cleaned)
        .into_iter()
        .map(|s| DiffSegment {
            kind: s.kind.as_str().into(),
            text: s.text,
        })
        .collect()
}
