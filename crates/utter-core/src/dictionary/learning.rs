//! Whether to learn a word the person corrected to, or a name seen on screen and then dictated.

use super::entry::{DictionaryEntry, Id};
use super::forgotten_words::ForgottenWords;
use super::whole_word;
use crate::context::proper_noun_filter;
use crate::unicode_text::{
    canonically_equal, is_letter, is_number, is_punctuation_or_symbol, is_uppercase,
    is_whitespace_character, lowercased, split_on_whitespace,
};
use std::collections::HashSet;
use unicode_segmentation::UnicodeSegmentation;

/// What to do with one learned word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Already in the dictionary, or heard as a form of a word that is.
    SkipKnown,
    /// The phrase is a dictionary word; what was heard joins its heard forms.
    AddHeardForm { entry: Id, form: String },
    /// Deleted by hand earlier; stays out.
    SkipForgotten,
    /// Only punctuation or spacing changed: an edit, not a word misheard.
    SkipPunctuation,
    /// Everyday lowercase words, which the speech model already knows.
    SkipEveryday,
    /// New: learn it.
    Learn,
}

/// What to do with a correction: `phrase` is what the person wrote, `heard` what the speech model
/// wrote there. `is_everyday` says whether a lowercase word is in the language's own dictionary.
pub fn decision(
    phrase: &str,
    heard: &str,
    entries: &[DictionaryEntry],
    forgotten: &ForgottenWords,
    is_everyday: &dyn Fn(&str) -> bool,
) -> Decision {
    let phrase_key = DictionaryEntry::normalize(phrase);
    let heard_key = DictionaryEntry::normalize(heard);
    if let Some(entry) = entries
        .iter()
        .find(|e| canonically_equal(&e.normalized_word(), &phrase_key))
    {
        return if heard_key.is_empty() || canonically_equal(&heard_key, &phrase_key) {
            Decision::SkipKnown
        } else {
            Decision::AddHeardForm {
                entry: entry.id.clone(),
                form: heard.to_owned(),
            }
        };
    }
    if entries
        .iter()
        .any(|e| canonically_equal(&e.normalized_word(), &heard_key) || e.was_heard(&heard_key))
    {
        return Decision::SkipKnown;
    }
    if canonically_equal(&letters_and_digits(phrase), &letters_and_digits(heard)) {
        return Decision::SkipPunctuation;
    }
    let words: Vec<&str> = split_on_whitespace(phrase)
        .into_iter()
        .map(|(_, w)| w.trim_matches(is_punctuation_or_symbol))
        .collect();
    if !words.is_empty()
        && words
            .iter()
            .all(|w| canonically_equal(w, &lowercased(w)) && is_everyday(w))
    {
        return Decision::SkipEveryday;
    }
    if forgotten.blocks(phrase, Some(heard)) {
        return Decision::SkipForgotten;
    }
    Decision::Learn
}

/// The letters and digits alone, case kept.
fn letters_and_digits(text: &str) -> String {
    text.graphemes(true)
        .filter(|c| is_letter(c) || is_number(c))
        .collect()
}

/// What to do with a name seen on screen: known or forgotten words are never learned again.
pub fn decision_for_name(
    word: &str,
    entries: &[DictionaryEntry],
    forgotten: &ForgottenWords,
) -> Decision {
    let key = DictionaryEntry::normalize(word);
    if entries
        .iter()
        .any(|e| canonically_equal(&e.normalized_word(), &key))
    {
        return Decision::SkipKnown;
    }
    if forgotten.blocks_word(word) {
        return Decision::SkipForgotten;
    }
    Decision::Learn
}

/// The names offered from the screen that appear whole-word in the delivered text, are
/// word-shaped and name-like, and are not blocked (known or forgotten). A name that is an
/// everyday word with a capital first letter counts only where it is written so mid-sentence.
/// Order of offering kept, duplicates dropped.
pub fn context_candidates<S: AsRef<str>>(
    offered: &[S],
    delivered: &str,
    is_everyday: &dyn Fn(&str) -> bool,
    is_blocked: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    if offered.is_empty() || delivered.is_empty() {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for raw in offered {
        let word = DictionaryEntry::clean(raw.as_ref());
        let key = DictionaryEntry::normalize(&word);
        if key.is_empty() || !seen.insert(crate::unicode_text::canonical_key(&key)) {
            continue;
        }
        if !is_word_shaped(&word)
            || proper_noun_filter::is_ordinary(&key)
            || !proper_noun_filter::is_name_like(&word)
        {
            continue;
        }
        if whole_word::bounded(delivered, &word, true).is_empty() || is_blocked(&word) {
            continue;
        }
        if is_capitalised_only_first(&word)
            && is_everyday(&key)
            && !appears_mid_sentence(&word, delivered)
        {
            continue;
        }
        result.push(word);
    }
    result
}

/// One token, letters with at most inner apostrophes, hyphens or digits.
pub fn is_word_shaped(word: &str) -> bool {
    let characters: Vec<&str> = word.graphemes(true).collect();
    !characters.iter().any(|c| is_whitespace_character(c))
        && characters.iter().any(|c| is_letter(c))
        && characters
            .iter()
            .all(|c| is_letter(c) || is_number(c) || ["'", "\u{2019}", "-"].contains(c))
}

/// Whether only the first letter is a capital ("Right", not "GGUF" or "macOS"), as at a sentence
/// start or in a label.
pub fn is_capitalised_only_first(word: &str) -> bool {
    let mut characters = word.graphemes(true);
    characters.next().is_some_and(is_uppercase) && !characters.any(is_uppercase)
}

/// Whether `word`, case as given, stands whole somewhere in `text` that is not a sentence's or a
/// list item's start.
pub fn appears_mid_sentence(word: &str, text: &str) -> bool {
    whole_word::bounded(text, word, false)
        .into_iter()
        .any(|range| {
            // Back past spaces and opening quotes to what the word follows; a line's start is a
            // sentence's.
            for character in text[..range.start].graphemes(true).rev() {
                if crate::unicode_text::is_newline_character(character) {
                    return false;
                }
                if is_whitespace_character(character)
                    || ["\"", "'", "\u{201C}", "\u{2018}", "(", "["].contains(&character)
                {
                    continue;
                }
                return ![".", "!", "?", ":", ";", "-", "•", "*"].contains(&character);
            }
            false
        })
}
