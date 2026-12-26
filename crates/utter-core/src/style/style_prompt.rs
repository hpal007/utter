//! The cleanup on/off level, the kinds of app, and the base cleanup system prompt.

use super::{prompts, script_policy::ScriptPolicy};

/// Whether cleanup runs: `Off` delivers the words verbatim, `On` cleans them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CleanupLevel {
    Off,
    On,
}

impl CleanupLevel {
    pub const ALL: [CleanupLevel; 2] = [CleanupLevel::Off, CleanupLevel::On];

    /// The stored name: `off` or `on`.
    pub fn as_str(self) -> &'static str {
        match self {
            CleanupLevel::Off => "off",
            CleanupLevel::On => "on",
        }
    }

    /// Reads a stored level; the retired Light, Medium and High read as On.
    pub fn stored(raw: &str) -> Option<CleanupLevel> {
        match raw {
            "off" => Some(CleanupLevel::Off),
            "on" | "light" | "medium" | "high" => Some(CleanupLevel::On),
            _ => None,
        }
    }

    /// The setting's label.
    pub fn title(self) -> &'static str {
        match self {
            CleanupLevel::Off => "Off",
            CleanupLevel::On => "On",
        }
    }

    /// The setting's caption.
    pub fn caption(self) -> &'static str {
        match self {
            CleanupLevel::Off => "Your words, verbatim. No cleanup at all.",
            CleanupLevel::On => "Fillers, restarts and punctuation cleaned. Your wording kept.",
        }
    }
}

/// The kind of app a dictation lands in, from a list of well-known apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AppCategory {
    Personal,
    Work,
    Email,
    Coding,
    #[default]
    Other,
}

impl AppCategory {
    pub const ALL: [AppCategory; 5] = [
        AppCategory::Personal,
        AppCategory::Work,
        AppCategory::Email,
        AppCategory::Coding,
        AppCategory::Other,
    ];

    /// The stored name: `personal`, `work`, `email`, `coding` or `other`.
    pub fn as_str(self) -> &'static str {
        match self {
            AppCategory::Personal => "personal",
            AppCategory::Work => "work",
            AppCategory::Email => "email",
            AppCategory::Coding => "coding",
            AppCategory::Other => "other",
        }
    }

    /// The kind stored as `raw`, if it names one.
    pub fn from_raw(raw: &str) -> Option<AppCategory> {
        AppCategory::ALL.into_iter().find(|c| c.as_str() == raw)
    }
}

/// The cleanup rules, plus the coding addendum for a coding app and the script rule when the
/// transcript has Devanagari. The punctuation rule, which the coding addendum says its own way,
/// is left out of a coding app's rules rather than contradicted.
pub fn base_system_prompt(script: ScriptPolicy, transcript: &str, category: AppCategory) -> String {
    let mut prompt = if category == AppCategory::Coding {
        let mut rules =
            prompts::cleanup::medium_leaving_out(&[prompts::cleanup::PUNCTUATION_LINE_START]);
        rules.push_str("\n\n");
        rules.push_str(prompts::cleanup::CODING);
        rules
    } else {
        prompts::cleanup::MEDIUM.to_owned()
    };
    if ScriptPolicy::applies(transcript) {
        prompt.push_str("\n\n");
        prompt.push_str(script.prompt_rule());
    }
    prompt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_names_round_trip() {
        for level in CleanupLevel::ALL {
            assert_eq!(CleanupLevel::stored(level.as_str()), Some(level));
        }
        for category in AppCategory::ALL {
            assert_eq!(AppCategory::from_raw(category.as_str()), Some(category));
        }
        assert_eq!(AppCategory::from_raw("Coding"), None);
    }
}
