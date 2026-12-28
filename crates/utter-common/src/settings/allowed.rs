//! The values each setting accepts: a switch, named choices, a number in a range, or text.
//! `utter config get` shows this beside each setting, an invalid value's error quotes it, and
//! the Setup page offers the choices as a list.

use std::fmt;
use utter_core::shortcuts::session;

/// The kind of value a setting takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `on` or `off`.
    Switch,
    /// One of these names.
    Choices(&'static [&'static str]),
    /// A whole number from `min` to `max`, in `unit`.
    Number {
        min: u32,
        max: u32,
        unit: &'static str,
    },
    /// Free text, described by the note.
    Text,
}

/// The languages Settings offers: auto-detection, or English only (which keeps Indian English
/// in Latin script but cannot write Hindi).
pub const LANGUAGES: &[&str] = &["auto", "en"];

/// What a setting accepts, with a note: what text is meant, or what an empty value means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allowed {
    pub kind: Kind,
    pub note: &'static str,
}

impl Allowed {
    const fn switch() -> Self {
        Self::with(Kind::Switch, "")
    }

    const fn choices(names: &'static [&'static str]) -> Self {
        Self::with(Kind::Choices(names), "")
    }

    const fn text(note: &'static str) -> Self {
        Self::with(Kind::Text, note)
    }

    const fn with(kind: Kind, note: &'static str) -> Self {
        Self { kind, note }
    }

    /// The named choices, for a setting that has them.
    pub fn choices_of(&self) -> Option<&'static [&'static str]> {
        match self.kind {
            Kind::Choices(names) => Some(names),
            _ => None,
        }
    }
}

impl fmt::Display for Allowed {
    /// `on | off`, `off | island | dimmed`, `16 to 72 points`, or the note alone for text. A
    /// note after the values follows a dash.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            Kind::Switch => f.write_str("on | off")?,
            Kind::Choices(names) => f.write_str(&names.join(" | "))?,
            Kind::Number { min, max, unit } => write!(f, "{min} to {max} {unit}")?,
            Kind::Text => return f.write_str(self.note),
        }
        if !self.note.is_empty() {
            write!(f, " — {}", self.note)?;
        }
        Ok(())
    }
}

/// A key name, or `off`.
const SHORTCUT: Allowed = Allowed::text(
    "a key name, like \"Right Option\" or \"Ctrl + Right Alt\" (`utter keys` lists them), or off",
);
const MODEL: Allowed = Allowed::text("a speech model's id (`utter models list`)");
const PROVIDER_MODEL: Allowed = Allowed::text("a model the provider has (`utter models cloud`)");

/// Every setting's key, as `utter config` takes it, and what it accepts, in file order.
const ALLOWED: &[(&str, Allowed)] = &[
    ("shortcuts.hold", SHORTCUT),
    ("shortcuts.toggle", SHORTCUT),
    ("shortcuts.note", SHORTCUT),
    (
        "start_delay_ms",
        Allowed::with(
            Kind::Number {
                min: 0,
                max: session::START_DELAY_MAX_MS,
                unit: "ms",
            },
            "in steps of 25",
        ),
    ),
    ("dictation_sounds", Allowed::switch()),
    (
        "recording_limit_minutes",
        Allowed::choices(&["1", "2", "5", "10"]),
    ),
    (
        "microphone",
        Allowed::text(
            "a microphone's id (`utter mics`), or system for the system default; empty for the built-in one",
        ),
    ),
    ("model", MODEL),
    ("language", Allowed::choices(LANGUAGES)),
    ("press_enter_command", Allowed::switch()),
    ("cleanup", Allowed::switch()),
    ("cleanup_engine", Allowed::choices(&["local", "cloud"])),
    (
        "cleanup_model",
        Allowed::text(
            "a downloaded cleanup model's id (`utter models list`), or the path of a .gguf file",
        ),
    ),
    (
        "cloud_provider",
        Allowed::text("groq, openai, anthropic, openrouter or custom"),
    ),
    (
        "cloud_base_url",
        Allowed::text("the provider's address (OpenAI-compatible, or Anthropic's)"),
    ),
    ("cloud_model", PROVIDER_MODEL),
    (
        "cleanup_fallback",
        Allowed::with(Kind::Choices(&["local", "cloud"]), "empty for none"),
    ),
    ("instruction_guard", Allowed::switch()),
    ("hindi_script", Allowed::choices(&["roman", "original"])),
    ("context_model", PROVIDER_MODEL),
    (
        "history_retention",
        Allowed::choices(&["seven_days", "thirty_days", "ninety_days", "forever"]),
    ),
    (
        "delete_meeting_audio_after",
        Allowed::choices(&["never", "thirty_days"]),
    ),
    (
        "delete_dictation_audio_after",
        Allowed::choices(&["never", "thirty_days"]),
    ),
    ("context_awareness", Allowed::switch()),
    ("appearance", Allowed::choices(&["system", "light", "dark"])),
    (
        "overlay_place",
        Allowed::text(
            "{ x = 500, y = 960 }: where the overlay floats, in thousandths of the screen across and down; set by dragging it; empty for the bottom middle",
        ),
    ),
    ("resting_pill", Allowed::switch()),
    ("ask_to_record_calls", Allowed::switch()),
    ("check_for_updates", Allowed::switch()),
    ("meeting_model", MODEL),
    (
        "meeting_words_model",
        Allowed::choices(if cfg!(windows) {
            &["nemotron"]
        } else {
            &["nemotron", "qwen3-asr-1.7b-8bit"]
        }),
    ),
    (
        "meeting_summary",
        Allowed::choices(&["off", "cloud", "gemma-4-e4b", "claude-plan"]),
    ),
    (
        "claude_plan_model",
        Allowed::text("a model id `claude -p --model` takes, like claude-sonnet-5-5"),
    ),
];

/// The speech models the Setup pages offer for `model` and `meeting_model`: Utter's own, the
/// catalog's two 1,120 ms models, multilingual and English only, and Cohere Transcribe Nano,
/// English only and read whole. The app adds any other speech model on this computer.
pub const OFFERED_MODELS: [&str; 4] = [
    crate::suggest::MODEL,
    "nemotron-3.5-1120ms",
    "nemotron-en-1120ms",
    "cohere-nano",
];

/// The choices that run on macOS only: Qwen3-ASR's helper. Windows neither lists nor takes
/// them.
const MAC_ONLY: [(&str, &str); 1] = [("meeting_words_model", "qwen3-asr-1.7b-8bit")];

/// Whether `value` of the setting `key` runs on macOS only.
pub(crate) fn needs_a_mac(key: &str, value: &str) -> bool {
    MAC_ONLY.contains(&(key, value))
}

/// What the setting `key` accepts, by its key as `utter config` takes it (`shortcuts.hold`).
pub fn allowed(key: &str) -> Option<Allowed> {
    ALLOWED
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, allowed)| *allowed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use crate::settings::file::{config_keys, with_value};

    #[test]
    fn every_setting_says_what_it_takes_and_nothing_else_does() {
        let keys: Vec<String> = config_keys().collect();
        for key in &keys {
            assert!(
                allowed(key).is_some(),
                "{key} says nothing of what it takes"
            );
        }
        for (key, _) in ALLOWED {
            assert!(keys.iter().any(|k| k == key), "{key} is not a setting");
        }
    }

    #[test]
    fn every_value_named_is_taken_as_it_is() {
        let defaults = Settings::default();
        for (key, allowed) in ALLOWED {
            let values: Vec<String> = match allowed.kind {
                Kind::Switch => vec!["on".into(), "off".into()],
                Kind::Choices(names) => names.iter().map(|n| (*n).to_owned()).collect(),
                Kind::Number { min, max, .. } => vec![min.to_string(), max.to_string()],
                Kind::Text => continue,
            };
            for value in values {
                let set = with_value(&defaults, key, &value)
                    .unwrap_or_else(|why| panic!("{key} = {value}: {why}"));
                let form = crate::settings::file::to_file_form(&set);
                let stored = crate::settings::file::form_get(&form, key)
                    .map(crate::settings::file::value_text)
                    .unwrap_or_default();
                let expected = match value.as_str() {
                    "on" => "true",
                    "off" if allowed.kind == Kind::Switch => "false",
                    other => other,
                };
                assert_eq!(stored, expected, "{key} = {value}");
            }
        }
    }

    #[test]
    fn windows_lists_no_choice_that_needs_a_mac() {
        for (key, value) in MAC_ONLY {
            let names = allowed(key).and_then(|a| a.choices_of()).expect("choices");
            assert_eq!(names.contains(&value), !cfg!(windows), "{key} = {value}");
        }
    }

    #[test]
    fn it_reads_as_its_values_or_its_note() {
        assert_eq!(
            allowed("cleanup_fallback").expect("known").to_string(),
            "local | cloud — empty for none"
        );
        assert_eq!(
            allowed("start_delay_ms").expect("known").to_string(),
            "0 to 500 ms — in steps of 25"
        );
        assert_eq!(allowed("cleanup").expect("known").to_string(), "on | off");
        assert_eq!(allowed("language").expect("known").to_string(), "auto | en");
        assert!(
            allowed("cleanup_model")
                .expect("known")
                .to_string()
                .starts_with("a downloaded cleanup model's id")
        );
        assert_eq!(allowed("nope"), None);
    }
}
