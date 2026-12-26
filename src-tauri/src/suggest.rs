//! The models suggested before any is chosen: the speech model, which `utter doctor` and
//! dictation's "Choose a speech model" also name, and the cleanup model. `models.suggest`
//! answers both.

use crate::commands::Models;
use crate::settings::SettingsStore;
use std::sync::Arc;
use tauri::{AppHandle, Manager};
use utter_common::protocol::ModelSuggestion;
use utter_common::suggest;
use utter_core::models::cleanup_catalog;
use utter_engines::{cleanup_model, models};

/// The speech model to suggest, with its name and why, and the cleanup list's recommended one.
pub(crate) fn suggestion(app: &AppHandle) -> ModelSuggestion {
    let added = app.state::<Arc<SettingsStore>>().get().cleanup_models;
    let catalog = cleanup_model::cached(&app.state::<Arc<Models>>().dir, &added);
    ModelSuggestion {
        id: suggest::MODEL.to_owned(),
        label: models::spec(suggest::MODEL)
            .map_or(suggest::MODEL, |spec| spec.label)
            .to_owned(),
        why: suggest::WHY.to_owned(),
        cleanup: catalog
            .find(cleanup_catalog::RECOMMENDED)
            .map(|entry| entry.id.clone()),
    }
}

/// What to say when no speech model is chosen: the suggested one, and why.
pub(crate) fn choose_text(suggested: &ModelSuggestion) -> String {
    format!(
        "{} suits this computer ({}).",
        suggested.label, suggested.why,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_suggested_is_a_speech_model_utter_downloads() {
        let spec = models::spec(suggest::MODEL).expect("in the catalog");
        assert!(spec.is_tiny() && !spec.is_english_only());
    }

    #[test]
    fn choosing_names_the_model_and_why() {
        let suggested = ModelSuggestion {
            id: suggest::MODEL.to_owned(),
            label: "TinyASR-Utter".to_owned(),
            why: suggest::WHY.to_owned(),
            cleanup: None,
        };
        assert_eq!(
            choose_text(&suggested),
            "TinyASR-Utter suits this computer (Utter's own, for Hindi and English together)."
        );
    }
}
