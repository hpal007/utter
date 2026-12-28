//! The person's settings: the fields and their defaults. Reading and writing `settings.toml`
//! is in [`file`].

pub mod allowed;
pub mod file;

use serde::{Deserialize, Serialize};
use utter_core::history::retention::Retention;
use utter_core::models::cleanup_catalog::AddedModel;
use utter_core::providers::{self, CLOUD, ProviderPreset};
use utter_core::shortcuts::Role;
use utter_core::shortcuts::binding::{Binding, Kind, Modifiers};
use utter_core::shortcuts::session;

/// The cloud provider a new settings file names.
const GROQ: ProviderPreset = CLOUD[0];

/// `microphone` value meaning the OS's default input, whichever it is when a dictation
/// starts; a meeting follows the default as it changes.
pub const SYSTEM_MICROPHONE: &str = "system";

/// Every setting. A missing field reads as its default, so older files still load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(default)]
pub struct Settings {
    /// Hold to Talk; `None` is this OS's default.
    pub hold_shortcut: Option<Shortcut>,
    /// Tap to Toggle; `None` is this OS's default.
    pub toggle_shortcut: Option<Shortcut>,
    /// The note pop-up's key; `None` is this OS's default (⌥S on a Mac).
    pub note_shortcut: Option<Shortcut>,
    /// How long a shortcut waits before recording starts, 0 to 500 ms.
    pub start_delay_ms: u32,
    /// Whether a dictation plays a short sound as it starts listening and as it stops (on by
    /// default).
    pub dictation_sounds: bool,
    /// Every recording stops after this many minutes and is delivered.
    pub recording_limit_minutes: u32,
    /// The microphone's id, or [`SYSTEM_MICROPHONE`]. `None` is the built-in microphone, so a
    /// Bluetooth headset that becomes the default input is not switched to its low-quality
    /// hands-free profile.
    pub microphone: Option<String>,
    /// The speech model's id; `None` until the person picks one (only chosen models run).
    pub model: Option<String>,
    /// A model language code, or `auto`.
    pub language: String,
    /// Whether "press enter" at the end of a dictation presses Return after the paste.
    pub press_enter_command: bool,
    /// Whether dictations are cleaned up by the chosen cleanup model.
    pub cleanup: bool,
    /// Where cleanup runs: a local model or a cloud provider.
    pub cleanup_engine: CleanupEngine,
    /// The local cleanup model: a downloaded model's id (`utter models list`) or a GGUF file
    /// path. `None` until one is picked. Older files stored this as `cleanup_model_file`.
    pub cleanup_model: Option<String>,
    /// The cloud provider's preset id (`groq`, `openai`, `anthropic`, `openrouter`, `custom`).
    pub cloud_provider: String,
    /// `custom`'s base URL (OpenAI-compatible, or Anthropic's Messages API); empty for a named
    /// provider, which has its own. Read it through [`Settings::cloud_address`].
    pub cloud_base_url: String,
    /// The model the provider is asked for.
    pub cloud_model: String,
    /// Where cleanup goes when the first choice fails; `None` leaves the words as spoken.
    /// Never chosen automatically: only models the person picks run.
    pub cleanup_fallback: Option<CleanupEngine>,
    /// Whether to discard a cloud model's answer that carried out the dictation as an
    /// instruction instead of cleaning it, keeping the raw transcript (on by default).
    pub instruction_guard: bool,
    /// The script a cloud model writes Hindi words in.
    pub hindi_script: HindiScript,
    /// The cloud model that answers Cursor Context.
    pub context_model: String,
    /// How long History keeps each dictation and its recording.
    pub history_retention: HistoryRetention,
    /// How long a meeting's audio is kept; its transcript, summary, tasks and notes stay.
    pub delete_meeting_audio_after: AudioRetention,
    /// How long a dictation's audio is kept in History; its text stays.
    pub delete_dictation_audio_after: AudioRetention,
    /// Whether the text around the cursor is read so a dictation joins it smoothly.
    pub context_awareness: bool,
    /// Light or dark appearance of the overlay and windows.
    pub appearance: Appearance,
    /// Where the overlay floats on its screen, where it was last dropped; `None` for the bottom
    /// middle.
    pub overlay_place: Option<OverlayPlace>,
    /// Whether the overlay rests as a small pill of tiny U's while nothing goes on (on by default),
    /// or hides.
    pub resting_pill: bool,
    /// Whether a detected call is offered for recording on the overlay (on by default).
    pub ask_to_record_calls: bool,
    /// Whether GitHub is asked once a day if a new version is out (on by default).
    pub check_for_updates: bool,
    /// The speech model that transcribes a meeting after the call, a catalog id
    /// (`utter models list`). `None` until chosen, as only chosen models run.
    pub meeting_model: Option<String>,
    /// The model that writes a meeting's words after the call (the Words stage): the meeting
    /// model, or Qwen3-ASR 1.7B in the `utter-asr-helper` (macOS).
    pub meeting_words_model: MeetingWordsModel,
    /// Who writes a meeting's title, summary and action items: nobody, the cleanup cloud
    /// provider (with its model and stored key), Gemma 4 E4B on this computer, or Claude Code
    /// on the person's own Claude plan.
    pub meeting_summary: MeetingSummarySource,
    /// The model Claude Code is asked for when `meeting_summary` is `claude-plan`.
    pub claude_plan_model: String,
    /// The cleanup models the person added in Settings → AI & Models, written as
    /// `[[cleanup_models]]`. Managed there only: not a key `utter config` takes.
    #[cfg_attr(feature = "specta", specta(skip))]
    pub cleanup_models: Vec<AddedModel>,
}

/// The model a `claude-plan` summary asks Claude Code for, unless `claude_plan_model` names
/// another.
pub const CLAUDE_PLAN_MODEL: &str = "claude-sonnet-5-5";

/// The model that writes a meeting's words after the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub enum MeetingWordsModel {
    /// `meeting_model`, the model that also writes the live lines.
    #[default]
    #[serde(rename = "nemotron")]
    Nemotron,
    /// Qwen3-ASR 1.7B, 8-bit, on MLX in the `utter-asr-helper` (macOS only), once
    /// `utter models pull qwen3-asr-1.7b-8bit` has downloaded it.
    #[serde(rename = "qwen3-asr-1.7b-8bit")]
    Qwen,
}

/// Who writes a meeting's title, summary and action items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum MeetingSummarySource {
    /// No write-up: the transcript only.
    #[default]
    Off,
    /// `cloud_provider`, with `cloud_model` and its stored key.
    Cloud,
    /// Gemma 4 E4B on this computer, run by the `llama-server` helper, once
    /// `utter models pull gemma-4-e4b` has downloaded it.
    #[serde(rename = "gemma-4-e4b")]
    Gemma,
    /// The `claude` program installed on this Mac (Claude Code), signed in with the person's
    /// Claude plan, with `claude_plan_model`; Gemma 4 E4B writes it when Claude cannot be
    /// reached.
    #[serde(rename = "claude-plan")]
    ClaudePlan,
}

/// Where the overlay floats on its screen, in thousandths of the screen's usable area: `x` the
/// overlay's middle across, `y` down to its edge nearest the screen's edge (its bottom edge in the
/// lower half, its top edge in the upper half), so it grows away from that edge. Kept as a share
/// of the screen, so it lands in the same place on a screen of another size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct OverlayPlace {
    pub x: u16,
    pub y: u16,
}

impl OverlayPlace {
    /// The most either takes: the whole width or height.
    pub const WHOLE: u16 = 1000;

    /// The top and bottom fifth of the screen, where the overlay lies flat.
    pub const FLAT_BAND: u16 = Self::WHOLE / 5;

    /// Whether the overlay sits in the upper half and so grows down from its top edge.
    pub fn in_upper_half(self) -> bool {
        self.y < Self::WHOLE / 2
    }

    /// Whether the overlay sits away from the top and bottom fifth of the screen (on a side, or
    /// in the middle), where a dictation's or a meeting's pill stands up.
    pub fn stands(self) -> bool {
        self.y > Self::FLAT_BAND && self.y < Self::WHOLE - Self::FLAT_BAND
    }
}

/// The script Hindi words are written in after cleanup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum HindiScript {
    /// Roman letters, the way Hinglish is typed.
    #[default]
    Roman,
    /// The script they were heard in.
    Original,
}

impl From<HindiScript> for utter_core::style::script_policy::ScriptPolicy {
    fn from(value: HindiScript) -> Self {
        match value {
            HindiScript::Roman => Self::Roman,
            HindiScript::Original => Self::Original,
        }
    }
}

/// A shortcut as stored: a key code (the macOS virtual key code, on every OS), the modifier
/// families, the kind, and the specific left/right modifier keys required, if any.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Shortcut {
    pub key_code: u16,
    pub modifiers: u8,
    pub kind: ShortcutKind,
    pub exact_modifier_key_codes: Option<Vec<u16>>,
}

/// What a shortcut is bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum ShortcutKind {
    Disabled,
    Key,
    ModifierKey,
}

impl From<&Shortcut> for Binding {
    fn from(value: &Shortcut) -> Self {
        Binding {
            key_code: value.key_code,
            modifiers: Modifiers(value.modifiers),
            kind: match value.kind {
                ShortcutKind::Disabled => Kind::Disabled,
                ShortcutKind::Key => Kind::Key,
                ShortcutKind::ModifierKey => Kind::ModifierKey,
            },
            exact_modifier_key_codes: value
                .exact_modifier_key_codes
                .as_ref()
                .map(|codes| codes.iter().copied().collect()),
        }
        .normalized()
    }
}

impl From<&Binding> for Shortcut {
    fn from(value: &Binding) -> Self {
        Self {
            key_code: value.key_code,
            modifiers: value.modifiers.0,
            kind: match value.kind {
                Kind::Disabled => ShortcutKind::Disabled,
                Kind::Key => ShortcutKind::Key,
                Kind::ModifierKey => ShortcutKind::ModifierKey,
            },
            exact_modifier_key_codes: value
                .exact_modifier_key_codes
                .as_ref()
                .map(|codes| codes.iter().copied().collect()),
        }
    }
}

impl Settings {
    /// The binding stored for `role`; `None` for this OS's default, which utter-platform knows.
    pub fn stored_binding(&self, role: Role) -> Option<Binding> {
        let stored = match role {
            Role::Hold => &self.hold_shortcut,
            Role::Toggle => &self.toggle_shortcut,
            Role::Note => &self.note_shortcut,
        };
        stored.as_ref().map(Binding::from)
    }
}

/// Light or dark: follow the system, or force one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

/// How long History keeps a dictation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum HistoryRetention {
    SevenDays,
    #[default]
    ThirtyDays,
    NinetyDays,
    Forever,
}

impl From<HistoryRetention> for Retention {
    fn from(value: HistoryRetention) -> Self {
        match value {
            HistoryRetention::SevenDays => Self::SevenDays,
            HistoryRetention::ThirtyDays => Self::ThirtyDays,
            HistoryRetention::NinetyDays => Self::NinetyDays,
            HistoryRetention::Forever => Self::Forever,
        }
    }
}

/// How long saved audio is kept before it is deleted for good, its text kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum AudioRetention {
    #[default]
    Never,
    ThirtyDays,
}

impl AudioRetention {
    /// Audio recorded before this (Unix milliseconds) is deleted; `None` keeps it all. A day is
    /// 24 hours.
    pub fn cutoff_ms(self, now_ms: i64) -> Option<i64> {
        match self {
            Self::Never => None,
            Self::ThirtyDays => Some(now_ms - 30 * 86_400_000),
        }
    }
}

/// Where cleanup runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum CleanupEngine {
    /// A local model, run by the app's helper process.
    #[default]
    Local,
    /// An OpenAI-compatible provider, with the person's key.
    Cloud,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hold_shortcut: None,
            toggle_shortcut: None,
            note_shortcut: None,
            start_delay_ms: 0,
            dictation_sounds: true,
            recording_limit_minutes: session::RECORDING_LIMIT_DEFAULT,
            microphone: None,
            model: None,
            language: "auto".into(),
            press_enter_command: true,
            cleanup: false,
            cleanup_engine: CleanupEngine::Local,
            cleanup_model: None,
            cloud_provider: GROQ.id.into(),
            cloud_base_url: String::new(),
            cloud_model: GROQ.default_model.unwrap_or_default().into(),
            cleanup_fallback: None,
            instruction_guard: true,
            hindi_script: HindiScript::default(),
            context_model: GROQ.default_model.unwrap_or_default().into(),
            history_retention: HistoryRetention::default(),
            delete_meeting_audio_after: AudioRetention::Never,
            delete_dictation_audio_after: AudioRetention::Never,
            context_awareness: true,
            appearance: Appearance::default(),
            overlay_place: None,
            resting_pill: true,
            ask_to_record_calls: true,
            check_for_updates: true,
            meeting_model: None,
            meeting_words_model: MeetingWordsModel::Nemotron,
            meeting_summary: MeetingSummarySource::Off,
            claude_plan_model: CLAUDE_PLAN_MODEL.into(),
            cleanup_models: Vec::new(),
        }
    }
}

impl Settings {
    /// The address the chosen provider is asked at, and its key is stored under: a named
    /// provider's own, or `cloud_base_url` for `custom`. The error says why there is none.
    pub fn cloud_address(&self) -> Result<String, String> {
        let id = &self.cloud_provider;
        let preset = providers::preset(id).ok_or_else(|| format!("no provider \"{id}\""))?;
        match preset.base_url {
            Some(url) => Ok(url.to_owned()),
            None => providers::normalized(&self.cloud_base_url)
                .ok_or_else(|| format!("{id}: no address set (`cloud_base_url`)")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::file::read_toml;

    fn address(text: &str) -> Result<String, String> {
        read_toml(text).settings.cloud_address()
    }

    /// The provider is asked at its own address, whatever address the file has or lacks: text
    /// and key never go to a provider that was not chosen.
    #[test]
    fn a_named_provider_is_asked_at_its_own_address() {
        let openai = Ok("https://api.openai.com/v1".to_owned());
        assert_eq!(address("cloud_provider = \"openai\""), openai);
        let stale =
            "cloud_provider = \"openai\"\ncloud_base_url = \"https://api.groq.com/openai/v1\"";
        assert_eq!(address(stale), openai);
        assert_eq!(address("").as_deref(), Ok("https://api.groq.com/openai/v1"));
    }

    /// `custom` with no address, or a provider that does not exist, is asked nowhere.
    #[test]
    fn no_address_is_not_another_providers() {
        assert!(address("cloud_provider = \"custom\"").is_err());
        assert!(address("cloud_provider = \"opnai\"").is_err());
        let own = "cloud_provider = \"custom\"\ncloud_base_url = \"https://llm.example.com/v1/\"";
        assert_eq!(address(own).as_deref(), Ok("https://llm.example.com/v1"));
    }

    #[test]
    fn the_overlay_stands_up_away_from_the_top_and_bottom_fifth() {
        let at = |y| super::OverlayPlace { x: 500, y };
        assert!(!at(150).stands());
        assert!(!at(200).stands());
        assert!(at(201).stands());
        assert!(at(500).stands());
        assert!(!at(800).stands());
        assert!(!at(960).stands());
    }

    use super::*;

    /// Nothing is deleted until 30 days is chosen, and then what is older than 30 days.
    #[test]
    fn audio_is_kept_until_thirty_days_is_chosen() {
        let now = 100 * 86_400_000;
        let settings = Settings::default();
        assert_eq!(settings.delete_meeting_audio_after.cutoff_ms(now), None);
        assert_eq!(settings.delete_dictation_audio_after.cutoff_ms(now), None);
        assert_eq!(
            AudioRetention::ThirtyDays.cutoff_ms(now),
            Some(70 * 86_400_000)
        );
    }
}
