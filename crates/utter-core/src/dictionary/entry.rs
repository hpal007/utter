//! The dictionary's data types: entries (boost words and replacements), heard forms and snippets.

use crate::unicode_text::{canonical_key, canonically_equal, lowercased, split_on_whitespace};
use serde::{Deserialize, Serialize};

/// An entry's or a snippet's id: a UUID in its upper-case text form, as the export writes it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Id(pub String);

impl Id {
    /// `text` as an upper-case UUID id, or `None` when it is not a hyphenated UUID.
    pub fn parse_uuid(text: &str) -> Option<Self> {
        let groups: Vec<&str> = text.split('-').collect();
        let lengths = [8, 4, 4, 4, 12];
        let valid = groups.len() == 5
            && groups.iter().zip(lengths).all(|(group, length)| {
                group.len() == length && group.bytes().all(|b| b.is_ascii_hexdigit())
            });
        valid.then(|| Self(text.to_ascii_uppercase()))
    }
}

/// What an entry does: spell a word this way, or rewrite it after transcription.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Boost,
    Replacement,
}

impl Kind {
    /// The word the Words list shows for it, which its search also matches.
    pub fn title(self) -> &'static str {
        match self {
            Self::Boost => "Boost",
            Self::Replacement => "Replacement",
        }
    }
}

/// Who made an entry: added by hand, or learned by the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    Manual,
    Learned,
}

/// One way the speech model wrote a word that was then corrected to it, and how often. Never
/// sent to a model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeardForm {
    pub form: String,
    pub count: i64,
    /// Unix seconds.
    pub last_heard: Option<i64>,
}

impl HeardForm {
    /// Heard once, at an unknown time.
    pub fn once(form: &str) -> Self {
        Self {
            form: form.to_owned(),
            count: 1,
            last_heard: None,
        }
    }
}

/// One dictionary entry; written to the dictionary export by `export`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictionaryEntry {
    /// Empty when a file left it out; a merge gives it one.
    pub id: Id,
    /// What is heard: the word to boost, or the phrase to replace.
    pub word: String,
    pub kind: Kind,
    /// What a replacement writes; `None` for a boost.
    pub write: Option<String>,
    pub source: Source,
    /// When it was last edited, Unix seconds.
    pub updated_at: i64,
    /// How many dictations this entry changed or biased.
    pub use_count: i64,
    /// When it last did, Unix seconds.
    pub last_used: Option<i64>,
    /// Every way the speech model wrote this word before it was corrected to it, first learned
    /// first; empty for entries added by hand or seen on screen.
    pub heard_forms: Vec<HeardForm>,
}

impl DictionaryEntry {
    /// An entry never used, edited at the epoch until `updated_at` is set.
    pub fn new(id: Id, word: String, kind: Kind, write: Option<String>, source: Source) -> Self {
        Self {
            id,
            word,
            kind,
            write,
            source,
            updated_at: 0,
            use_count: 0,
            last_used: None,
            heard_forms: Vec::new(),
        }
    }

    /// The word as [`DictionaryEntry::normalize`] gives it.
    pub fn normalized_word(&self) -> String {
        Self::normalize(&self.word)
    }

    /// The first form the entry was learned from; `None` when it was not learned from a
    /// correction.
    pub fn observed_source(&self) -> Option<&str> {
        self.heard_forms.first().map(|f| f.form.as_str())
    }

    /// Whether `form` is one of the ways this word was heard, compared as the dictionary compares
    /// words.
    pub fn was_heard(&self, form: &str) -> bool {
        let key = Self::normalize(form);
        self.heard_forms
            .iter()
            .any(|heard| canonically_equal(&Self::normalize(&heard.form), &key))
    }

    /// Counts one more hearing of `form` at `at` (Unix seconds), adding it when it is new; the
    /// word itself is never one of its forms.
    pub fn add_heard_form(&mut self, form: &str, at: i64) {
        let clean = Self::clean(form);
        let key = Self::normalize(&clean);
        if key.is_empty() || canonically_equal(&key, &self.normalized_word()) {
            return;
        }
        match self
            .heard_forms
            .iter_mut()
            .find(|heard| canonically_equal(&Self::normalize(&heard.form), &key))
        {
            Some(heard) => {
                heard.count = heard.count.saturating_add(1);
                heard.last_heard = Some(at);
            }
            None => self.heard_forms.push(HeardForm {
                form: clean,
                count: 1,
                last_heard: Some(at),
            }),
        }
    }

    /// Trimmed, single-spaced, lowercased: the identity used for uniqueness.
    pub fn normalize(text: &str) -> String {
        lowercased(&Self::clean(text))
    }

    /// Whether `a` and `b` are the same dictionary word: equal once normalized, by canonical
    /// equivalence ("café" precomposed or with a combining accent).
    pub fn same_word(a: &str, b: &str) -> bool {
        canonically_equal(&Self::normalize(a), &Self::normalize(b))
    }

    /// The words in a comma-, semicolon- or line-separated list, cleaned, each once, ignoring
    /// case.
    pub fn words_from_list(text: &str) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        text.split([',', ';', '\n'])
            .map(Self::clean)
            .filter(|word| !word.is_empty() && seen.insert(canonical_key(&lowercased(word))))
            .collect()
    }

    /// Trimmed, single-spaced, case kept: what is stored and shown.
    pub fn clean(text: &str) -> String {
        let words: Vec<&str> = split_on_whitespace(text)
            .into_iter()
            .map(|(_, w)| w)
            .collect();
        words.join(" ")
    }
}

/// A snippet: a spoken trigger and the text it expands to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub id: Id,
    /// The trigger, as spoken.
    pub command: String,
    /// The text delivered in its place, verbatim.
    pub payload: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_trims_and_single_spaces() {
        assert_eq!(DictionaryEntry::clean("  VS   Code \n"), "VS Code");
        assert_eq!(DictionaryEntry::clean(" \t "), "");
        assert_eq!(
            DictionaryEntry::normalize("  Vee\u{3000}ESS  code"),
            "vee ess code"
        );
    }

    #[test]
    fn a_space_carrying_a_mark_is_a_space() {
        // A cluster is whitespace when its first scalar is.
        assert_eq!(DictionaryEntry::clean("a \u{301}b"), "a b");
    }

    #[test]
    fn lowercasing_has_no_final_sigma() {
        assert_eq!(lowercased("ΟΔΟΣ"), "οδοσ");
        assert_eq!(DictionaryEntry::normalize("Velmora"), "velmora");
        assert_eq!(DictionaryEntry::normalize("नमस्ते"), "नमस्ते");
    }

    #[test]
    fn uuids_read_in_hyphenated_form_only() {
        assert_eq!(
            Id::parse_uuid("3f2504e0-4f89-11d3-9a0c-0305e82c3301"),
            Some(Id("3F2504E0-4F89-11D3-9A0C-0305E82C3301".into()))
        );
        assert_eq!(Id::parse_uuid("3F2504E04F8911D39A0C0305E82C3301"), None);
        assert_eq!(Id::parse_uuid("x"), None);
    }

    /// Heard forms are counted by form, the word is never its own form, and one can be dropped.
    #[test]
    fn heard_forms_count_and_drop() {
        let mut entry = DictionaryEntry::new(
            Id("a".into()),
            "Velmora".into(),
            Kind::Boost,
            None,
            Source::Learned,
        );
        entry.add_heard_form("Velmara", 1);
        entry.add_heard_form("velmara ", 2);
        entry.add_heard_form("Vilmora", 3);
        let forms: Vec<(&str, i64)> = entry
            .heard_forms
            .iter()
            .map(|f| (f.form.as_str(), f.count))
            .collect();
        assert_eq!(forms, [("Velmara", 2), ("Vilmora", 1)]);
        assert_eq!(entry.observed_source(), Some("Velmara"));
        entry.add_heard_form("Velmora", 4);
        assert_eq!(entry.heard_forms.len(), 2);
    }

    #[test]
    fn a_copied_list_gives_each_word_once() {
        assert_eq!(
            DictionaryEntry::words_from_list("  Tauri , tauri;WebRTC\n\n  llama   cpp ,"),
            ["Tauri", "WebRTC", "llama cpp"]
        );
        assert!(DictionaryEntry::words_from_list(" , ;\n").is_empty());
    }

    /// By canonical equivalence, "é" and "e" + U+0301 are one form.
    #[test]
    fn forms_compare_canonically() {
        let mut entry = DictionaryEntry::new(
            Id("a".into()),
            "Café".into(),
            Kind::Boost,
            None,
            Source::Learned,
        );
        entry.add_heard_form("cafe\u{301}", 1);
        assert!(
            entry.heard_forms.is_empty(),
            "the word is never its own form"
        );
        entry.add_heard_form("kafé", 1);
        entry.add_heard_form("kafe\u{301}", 2);
        assert_eq!(entry.heard_forms.len(), 1);
        assert_eq!(entry.heard_forms[0].count, 2);
        assert!(entry.was_heard("KAFE\u{301}"));
        assert!(DictionaryEntry::same_word(" CAFÉ ", "cafe\u{301}"));
        assert!(!DictionaryEntry::same_word("cafe", "café"));
        assert_eq!(
            DictionaryEntry::words_from_list("café, cafe\u{301}"),
            ["café"]
        );
    }
}
