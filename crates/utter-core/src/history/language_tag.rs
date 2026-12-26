//! The language a dictation was spoken in, and where that fact came from. BCP-47: `en`, `hi`,
//! `hi-Latn`.

use crate::unicode_text;

/// Where a dictation's language came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The transcription provider reported it.
    Provider,
    /// The Language setting was pinned, so the model was told.
    Setting,
    /// A script test over the transcript; `en` here means Latin script, which romanized Hindi
    /// also is.
    Detected,
}

impl Source {
    /// The stored and exported value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Setting => "setting",
            Self::Detected => "detected",
        }
    }
}

/// A language and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub code: String,
    pub source: Source,
}

/// Share of letters that must be Devanagari for the transcript to count as Hindi by script.
pub const DEVANAGARI_SHARE_FOR_HINDI: f64 = 0.3;

/// The language from the provider, else the setting, else the transcript's script.
pub fn resolve(
    provider: Option<&str>,
    setting: Option<&str>,
    transcript: &str,
) -> Option<Resolved> {
    if let Some(code) = provider.and_then(normalize) {
        return Some(Resolved {
            code: with_script(&code, transcript),
            source: Source::Provider,
        });
    }
    if let Some(code) = setting.and_then(normalize) {
        return Some(Resolved {
            code: with_script(&code, transcript),
            source: Source::Setting,
        });
    }
    detect(transcript).map(|code| Resolved {
        code: code.to_owned(),
        source: Source::Detected,
    })
}

/// A provider's or setting's value, code or English name, as a lowercase language code; `None`
/// for auto-detect and anything unrecognisable.
pub fn normalize(raw: &str) -> Option<String> {
    let trimmed = unicode_text::lowercased(unicode_text::trim_whitespaces_and_newlines(raw));
    if trimmed.is_empty() || trimmed == "auto" {
        return None;
    }
    if let Some((_, code)) = LANGUAGE_NAMES.iter().find(|(name, _)| *name == trimmed) {
        return Some((*code).to_owned());
    }
    let head = trimmed
        .split(['-', '_'])
        .find(|part| !part.is_empty())
        .unwrap_or(&trimmed);
    let count = unicode_text::character_count(head);
    if !(count == 2 || count == 3) || !head.chars().all(char::is_alphabetic) {
        return None;
    }
    Some(head.to_owned())
}

/// `hi` spoken but written in Latin letters is `hi-Latn`.
pub fn with_script(code: &str, transcript: &str) -> String {
    if code != "hi" {
        return code.to_owned();
    }
    let counts = letter_counts(transcript);
    if counts.letters > 0 && counts.devanagari == 0 {
        return "hi-Latn".into();
    }
    code.to_owned()
}

/// `hi` when enough of the letters are Devanagari, `en` for Latin script, `None` when the
/// transcript has no letters to judge.
pub fn detect(transcript: &str) -> Option<&'static str> {
    let counts = letter_counts(transcript);
    if counts.letters == 0 {
        return None;
    }
    if counts.devanagari as f64 / counts.letters as f64 >= DEVANAGARI_SHARE_FOR_HINDI {
        return Some("hi");
    }
    (counts.latin > 0).then_some("en")
}

/// Letters in a text by script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LetterCounts {
    pub letters: usize,
    pub devanagari: usize,
    pub latin: usize,
}

/// Alphabetic scalars, vowel signs included, by script; the script policy reads it too.
pub fn letter_counts(text: &str) -> LetterCounts {
    let mut counts = LetterCounts::default();
    for c in text.chars().filter(|c| c.is_alphabetic()) {
        counts.letters += 1;
        if crate::models::token_estimate::is_devanagari(c) {
            counts.devanagari += 1;
        } else if (c as u32) < 0x0250 {
            counts.latin += 1;
        }
    }
    counts
}

/// English language names mapped to codes.
const LANGUAGE_NAMES: &[(&str, &str)] = &[
    ("english", "en"),
    ("spanish", "es"),
    ("french", "fr"),
    ("german", "de"),
    ("italian", "it"),
    ("portuguese", "pt"),
    ("dutch", "nl"),
    ("russian", "ru"),
    ("japanese", "ja"),
    ("korean", "ko"),
    ("chinese", "zh"),
    ("arabic", "ar"),
    ("hindi", "hi"),
    ("turkish", "tr"),
    ("polish", "pl"),
    ("ukrainian", "uk"),
    ("swedish", "sv"),
    ("norwegian", "no"),
    ("danish", "da"),
    ("finnish", "fi"),
    ("czech", "cs"),
    ("greek", "el"),
    ("hebrew", "he"),
    ("indonesian", "id"),
    ("vietnamese", "vi"),
    ("thai", "th"),
    ("urdu", "ur"),
    ("bengali", "bn"),
    ("tamil", "ta"),
    ("telugu", "te"),
    ("marathi", "mr"),
    ("gujarati", "gu"),
    ("punjabi", "pa"),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn resolved(code: &str, source: Source) -> Option<Resolved> {
        Some(Resolved {
            code: code.into(),
            source,
        })
    }

    #[test]
    fn the_cheapest_source_that_knows_wins() {
        assert_eq!(
            resolve(Some("english"), Some("hi"), "मुझे"),
            resolved("en", Source::Provider)
        );
        assert_eq!(
            resolve(None, Some("hi"), "मुझे बताओ"),
            resolved("hi", Source::Setting)
        );
        assert_eq!(
            resolve(Some(""), Some(""), "hello there"),
            resolved("en", Source::Detected)
        );
        assert_eq!(
            resolve(None, Some("auto"), "मुझे बताओ"),
            resolved("hi", Source::Detected)
        );
        assert_eq!(resolve(None, None, ""), None);
    }

    #[test]
    fn script_decides_when_nothing_else_does() {
        assert_eq!(detect("मुझे कल office जाना है"), Some("hi"));
        assert_eq!(detect("मुझे"), Some("hi"));
        assert_eq!(detect("Send the report by Friday."), Some("en"));
        assert_eq!(
            detect("Send the report to राम by Friday please"),
            Some("en")
        );
        assert_eq!(detect("12345 ..."), None);
    }

    #[test]
    fn names_and_codes() {
        assert_eq!(normalize("Hindi").as_deref(), Some("hi"));
        assert_eq!(normalize("en-US").as_deref(), Some("en"));
        assert_eq!(normalize("auto"), None);
        assert_eq!(normalize("klingon"), None);
        assert_eq!(normalize("  "), None);
    }

    #[test]
    fn romanized_hindi_when_the_language_is_known() {
        assert_eq!(
            resolve(Some("hindi"), None, "mujhe kal office jaana hai"),
            resolved("hi-Latn", Source::Provider)
        );
        assert_eq!(
            resolve(None, Some("en"), "hello"),
            resolved("en", Source::Setting)
        );
    }

    #[test]
    fn letters_by_script() {
        assert_eq!(
            letter_counts("ok हो १२ é"),
            LetterCounts {
                letters: 5,
                devanagari: 2,
                latin: 3
            }
        );
    }
}
