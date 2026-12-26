//! Joins a dictation into the text already around the cursor.

use crate::dictation::dictation_pieces;
use crate::unicode_text::{
    canonically_equal, has_prefix, is_cased, is_newline_character, is_punctuation_character,
    is_whitespace_character, lowercased, split_on_whitespace, trim_punctuation, trim_whitespaces,
};
use unicode_segmentation::UnicodeSegmentation;

/// The text to insert for `dictated`, given what surrounds the insertion point. A first word
/// among `proper_nouns`, the names read around the cursor, keeps its capital.
pub fn join(
    dictated: &str,
    text_before: &str,
    text_after: &str,
    proper_nouns: &[String],
) -> String {
    if dictated.is_empty() {
        return String::new();
    }
    let mut result = dictated.to_owned();
    if continues_a_sentence(text_before) {
        result = lowercasing_first_character(&result, proper_nouns);
    }
    if needs_leading_space(text_before, &result) {
        result.insert(0, ' ');
    }
    if needs_trailing_space(text_after, &result) {
        result.push(' ');
    }
    result
}

/// Whether the text before the cursor is mid-sentence, so the dictation continues it.
pub fn continues_a_sentence(text_before: &str) -> bool {
    let Some(last) = trim_whitespaces(text_before).graphemes(true).next_back() else {
        return false;
    };
    if is_newline_character(last) {
        return false;
    }
    // Compared canonically, so U+037E GREEK QUESTION MARK is a ";".
    ![".", "!", "?", ":", ";"]
        .iter()
        .any(|end| canonically_equal(last, end))
}

/// Whether a space goes before `insertion`: the text before ends on a non-space and the
/// insertion starts with neither a space nor punctuation.
pub fn needs_leading_space(text_before: &str, insertion: &str) -> bool {
    let Some(last) = text_before.graphemes(true).next_back() else {
        return false;
    };
    if is_whitespace_character(last) {
        return false;
    }
    if let Some(first) = insertion.graphemes(true).next()
        && (is_whitespace_character(first) || is_punctuation_character(first))
    {
        return false;
    }
    true
}

/// Whether a space goes after `insertion`: the text after starts with neither a space nor
/// punctuation and the insertion does not end on a space.
pub fn needs_trailing_space(text_after: &str, insertion: &str) -> bool {
    let Some(next) = text_after.graphemes(true).next() else {
        return false;
    };
    if is_whitespace_character(next) || is_punctuation_character(next) {
        return false;
    }
    if let Some(last) = insertion.graphemes(true).next_back()
        && is_whitespace_character(last)
    {
        return false;
    }
    true
}

/// Lowercases the first character, unless the first word keeps its capital mid-sentence or is
/// one of `proper_nouns`. Scripts without case are left untouched.
pub fn lowercasing_first_character(text: &str, proper_nouns: &[String]) -> String {
    let Some(first) = text.graphemes(true).next() else {
        return text.to_owned();
    };
    let Some(&(_, word)) = split_on_whitespace(text).first() else {
        return text.to_owned();
    };
    if !is_cased(first) || !dictation_pieces::runs_on(word) || is_proper_noun(word, proper_nouns) {
        return text.to_owned();
    }
    format!("{}{}", lowercased(first), &text[first.len()..])
}

/// Whether `word`, without its punctuation or a possessive "'s", is one of `proper_nouns`.
fn is_proper_noun(word: &str, proper_nouns: &[String]) -> bool {
    if proper_nouns.is_empty() {
        return false;
    }
    let key = name_key(word);
    proper_nouns
        .iter()
        .any(|noun| canonically_equal(&name_key(noun), &key))
}

/// `token` without surrounding punctuation or a possessive "'s", for comparing names.
fn name_key(token: &str) -> String {
    let mut name = trim_punctuation(token).to_owned();
    for possessive in ["'s", "\u{2019}s"] {
        if has_suffix(&name, possessive) {
            let clusters: Vec<&str> = name.graphemes(true).collect();
            name = clusters[..clusters.len() - 2].concat();
        }
    }
    name
}

/// Whether `text` ends with `suffix`, comparing whole grapheme clusters by canonical equivalence.
fn has_suffix(text: &str, suffix: &str) -> bool {
    let reversed: String = text.graphemes(true).rev().collect();
    let wanted: String = suffix.graphemes(true).rev().collect();
    has_prefix(&reversed, &wanted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_greek_question_mark_ends_a_sentence() {
        assert!(!continues_a_sentence("Τι κάνεις\u{37E} "));
        assert!(continues_a_sentence("and then"));
    }
}
