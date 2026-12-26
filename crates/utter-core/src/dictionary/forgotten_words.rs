//! Words deleted from the dictionary, with the misheard forms that pointed at them, so neither is
//! learned again.

use super::entry::DictionaryEntry;
use crate::unicode_text::canonically_equal;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

/// One deleted word.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgottenWord {
    /// The word, normalized as the dictionary normalizes it.
    pub key: String,
    /// Its heard forms, normalized and sorted.
    pub forms: Vec<String>,
    /// Unix seconds.
    pub forgotten_at: i64,
}

/// Every deleted word.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgottenWords {
    pub words: Vec<ForgottenWord>,
}

impl ForgottenWords {
    /// Remembers `word` and the forms it was heard as, deleted at `at` (Unix seconds).
    pub fn forget<S: AsRef<str>>(&mut self, word: &str, heard_forms: &[S], at: i64) {
        let key = DictionaryEntry::normalize(word);
        if key.is_empty() {
            return;
        }
        let forms = heard_forms
            .iter()
            .map(|f| DictionaryEntry::normalize(f.as_ref()))
            .filter(|f| !f.is_empty() && !canonically_equal(f, &key));
        match self
            .words
            .iter_mut()
            .find(|w| canonically_equal(&w.key, &key))
        {
            Some(existing) => {
                existing.forms.extend(forms);
                sort_unique(&mut existing.forms);
            }
            None => {
                let mut forms: Vec<String> = forms.collect();
                sort_unique(&mut forms);
                self.words.push(ForgottenWord {
                    key,
                    forms,
                    forgotten_at: at,
                });
            }
        }
    }

    /// Adding the word back by hand means it is wanted again.
    pub fn unforget(&mut self, word: &str) {
        let key = DictionaryEntry::normalize(word);
        self.words.retain(|w| !canonically_equal(&w.key, &key));
    }

    /// Whether `word` is a forgotten word or one of its misheard forms.
    pub fn blocks_word(&self, word: &str) -> bool {
        let key = DictionaryEntry::normalize(word);
        !key.is_empty()
            && self.words.iter().any(|w| {
                canonically_equal(&w.key, &key)
                    || w.forms.iter().any(|f| canonically_equal(f, &key))
            })
    }

    /// Whether a correction's phrase, or what was heard in its place, is forgotten.
    pub fn blocks(&self, phrase: &str, heard: Option<&str>) -> bool {
        self.blocks_word(phrase) || heard.is_some_and(|h| self.blocks_word(h))
    }
}

/// Sorts `forms` by their NFC form and keeps one of each canonically equal group.
fn sort_unique(forms: &mut Vec<String>) {
    let key = |form: &str| form.nfc().collect::<String>();
    forms.sort_by_cached_key(|form| key(form));
    forms.dedup_by(|later, earlier| key(later) == key(earlier));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The list survives being written and read.
    #[test]
    fn the_list_round_trips() {
        let mut words = ForgottenWords::default();
        words.forget("Velmora", &["Velmara", "Vilmora"], 1_000);
        let text = serde_json::to_string(&words).unwrap_or_default();
        let read: Option<ForgottenWords> = serde_json::from_str(&text).ok();
        assert_eq!(read.as_ref(), Some(&words));
        assert_eq!(words.words[0].forms, ["velmara", "vilmora"]);
    }

    /// "é" and "e" + U+0301 are one string.
    #[test]
    fn words_and_forms_compare_canonically() {
        let mut words = ForgottenWords::default();
        words.forget(
            "Café",
            &["cafe\u{301}", "kafé", "kafe\u{301}", "kaff"],
            1_000,
        );
        assert_eq!(words.words[0].forms, ["kaff", "kafé"]);
        words.forget("cafe\u{301}", &["zed"], 2_000);
        assert_eq!(words.words.len(), 1);
        assert!(words.blocks_word("KAFE\u{301}"));
        assert!(words.blocks_word("CAFE\u{301}"));
        words.unforget("cafe\u{301}");
        assert!(words.words.is_empty());
    }
}
