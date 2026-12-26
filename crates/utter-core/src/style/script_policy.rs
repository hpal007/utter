//! The Hindi script setting: whether cleanup writes Hindi words in Roman letters or as spoken.

use crate::history::language_tag::letter_counts;
use crate::prompts;

/// Which script Hindi words are written in after cleanup: Roman letters, as Hinglish is typed in
/// chat, or the script they were spoken in. Sent as a rule in the cleanup prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ScriptPolicy {
    #[default]
    Roman,
    Original,
}

impl ScriptPolicy {
    pub const ALL: [ScriptPolicy; 2] = [ScriptPolicy::Roman, ScriptPolicy::Original];

    /// The stored name: `roman` or `original`.
    pub fn as_str(self) -> &'static str {
        match self {
            ScriptPolicy::Roman => "roman",
            ScriptPolicy::Original => "original",
        }
    }

    /// The policy stored as `raw`, if it names one.
    pub fn from_raw(raw: &str) -> Option<ScriptPolicy> {
        ScriptPolicy::ALL.into_iter().find(|p| p.as_str() == raw)
    }

    /// The setting's label.
    pub fn title(self) -> &'static str {
        match self {
            ScriptPolicy::Roman => "Roman letters",
            ScriptPolicy::Original => "As spoken",
        }
    }

    /// The setting's caption.
    pub fn caption(self) -> &'static str {
        match self {
            ScriptPolicy::Roman => {
                "Hindi words in Roman letters, the way Hinglish is typed: ho gaya"
            }
            ScriptPolicy::Original => "Hindi words in the script they were heard in: हो गया",
        }
    }

    /// The rule appended to a cloud model's cleanup prompt.
    pub fn prompt_rule(self) -> &'static str {
        match self {
            ScriptPolicy::Roman => prompts::CLEANUP_SCRIPT_ROMAN,
            ScriptPolicy::Original => prompts::CLEANUP_SCRIPT_ORIGINAL,
        }
    }

    /// Whether the rule has anything to act on: Devanagari letters in `transcript`.
    pub fn applies(transcript: &str) -> bool {
        letter_counts(transcript).devanagari > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roman_is_the_default() {
        assert_eq!(ScriptPolicy::default(), ScriptPolicy::Roman);
        assert_eq!(
            ScriptPolicy::from_raw("original"),
            Some(ScriptPolicy::Original)
        );
        assert_eq!(ScriptPolicy::from_raw("Roman"), None);
    }

    /// The rule files cover the script, and English written in Devanagari.
    #[test]
    fn the_rules_are_the_script_block() {
        for policy in ScriptPolicy::ALL {
            let rule = policy.prompt_rule();
            assert!(rule.starts_with("Script:"), "{policy:?}");
            assert!(rule.contains("one thousand"), "{policy:?}");
        }
        assert!(ScriptPolicy::Roman.prompt_rule().contains("Roman letters"));
        assert!(ScriptPolicy::Original.prompt_rule().contains("Devanagari"));
    }
}
