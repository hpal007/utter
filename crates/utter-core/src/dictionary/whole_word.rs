//! Whole-word, case-insensitive phrase matching, used by replacements, snippets and word
//! correction.

use crate::unicode_text::{canonical_key, full_case_folded, full_case_match};
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

/// One word character, as Unicode `\w` defines it.
static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A\w\z").expect("valid pattern"));

/// The key a found phrase is looked up by: its full case folding, canonically decomposed. It
/// folds as the matcher does, so every match finds its phrase ("STRASSE" finds "Straße", a final
/// "ς" finds "σ"), which a lowercase key would miss.
pub fn match_key(text: &str) -> String {
    canonical_key(&full_case_folded(text).into_iter().collect::<String>())
}

/// Finds any of a list of phrases, whole-word and in any case, never inside a `[[S1]]` snippet
/// marker (whose inner `S1` the brackets would otherwise bound as a word).
///
/// It matches as the regex `(?<!\w)(?<!\[\[)(?:a|b)(?!\w)(?!\]\])` would; Rust's `regex` has no
/// look-around, so the boundaries are checked here around each phrase, tried in order at each
/// position as a backtracking engine tries them. Each phrase is a literal, matched with full case
/// folding ("strasse" finds "Straße").
#[derive(Debug)]
pub struct WholeWord {
    /// Each phrase's full case folding.
    alternatives: Vec<Vec<char>>,
}

impl WholeWord {
    /// A matcher for any of `phrases`; list longer ones first so they win. Always `Some`.
    pub fn new<S: AsRef<str>>(phrases: &[S]) -> Option<Self> {
        let alternatives = phrases
            .iter()
            .map(|phrase| full_case_folded(phrase.as_ref()))
            .collect();
        Some(Self { alternatives })
    }

    /// Whether any phrase appears in `text`.
    pub fn is_match(&self, text: &str) -> bool {
        self.first_match(text, 0).is_some()
    }

    /// Every match, left to right and not overlapping, as byte ranges of `text`.
    pub fn find_all(&self, text: &str) -> Vec<Range<usize>> {
        let mut found = Vec::new();
        let mut from = 0;
        while let Some(range) = self.first_match(text, from) {
            from = if range.is_empty() {
                // After an empty match the search moves on one character.
                match text[range.end..].chars().next() {
                    Some(next) => range.end + next.len_utf8(),
                    None => text.len() + 1,
                }
            } else {
                range.end
            };
            found.push(range);
        }
        found
    }

    /// The first match starting at or after byte `from`.
    fn first_match(&self, text: &str, from: usize) -> Option<Range<usize>> {
        let mut at = from;
        while at <= text.len() {
            if let Some(end) = self.match_at(text, at) {
                return Some(at..end);
            }
            at += text[at..].chars().next()?.len_utf8();
        }
        None
    }

    /// Where a phrase starting exactly at byte `at` ends, its boundaries holding.
    fn match_at(&self, text: &str, at: usize) -> Option<usize> {
        let before = &text[..at];
        if before.chars().next_back().is_some_and(is_word) || before.ends_with("[[") {
            return None;
        }
        self.alternatives.iter().find_map(|phrase| {
            let end = full_case_match(text, at, phrase)?;
            let after = &text[end..];
            let bounded = !after.chars().next().is_some_and(is_word) && !after.starts_with("]]");
            bounded.then_some(end)
        })
    }
}

/// Every place `phrase` stands whole in `text`, left to right and not overlapping: no word
/// character either side, as `(?<!\w)phrase(?!\w)` matches. Case-insensitive matching uses full
/// case folding, as [`WholeWord`] does.
pub(crate) fn bounded(text: &str, phrase: &str, case_insensitive: bool) -> Vec<Range<usize>> {
    let folded = full_case_folded(phrase);
    let phrase_end = |at: usize| {
        if case_insensitive {
            full_case_match(text, at, &folded)
        } else {
            text[at..].starts_with(phrase).then_some(at + phrase.len())
        }
    };
    let mut found = Vec::new();
    let mut at = 0;
    while at <= text.len() {
        let before_ok = !text[..at].chars().next_back().is_some_and(is_word);
        let end = before_ok
            .then(|| phrase_end(at))
            .flatten()
            .filter(|&end| !text[end..].chars().next().is_some_and(is_word));
        match end {
            Some(end) if end > at => {
                found.push(at..end);
                at = end;
            }
            _ => match text[at..].chars().next() {
                Some(c) => at += c.len_utf8(),
                None => break,
            },
        }
    }
    found
}

/// Whether `c` is a word character (`\w`).
fn is_word(c: char) -> bool {
    let mut buffer = [0; 4];
    WORD.is_match(c.encode_utf8(&mut buffer))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matched<'a>(phrases: &[&str], text: &'a str) -> Vec<&'a str> {
        WholeWord::new(phrases)
            .map(|w| w.find_all(text).into_iter().map(|r| &text[r]).collect())
            .unwrap_or_default()
    }

    #[test]
    fn any_case_including_accented_letters() {
        assert_eq!(matched(&["café"], "CAFÉ and Café"), ["CAFÉ", "Café"]);
    }

    /// Full case folding: "ss" and "ß" match each other, "s" alone never matches half of "ß".
    #[test]
    fn any_case_with_full_case_folding() {
        assert_eq!(
            matched(&["strasse"], "Straße STRASSE STRAẞE"),
            ["Straße", "STRASSE", "STRAẞE"]
        );
        assert_eq!(
            matched(&["straße"], "STRASSE strasse"),
            ["STRASSE", "strasse"]
        );
        assert_eq!(matched(&["office"], "the oﬃce"), ["oﬃce"]);
        assert_eq!(matched(&["s"], "ß ẞ ſ S"), ["ſ", "S"]);
        assert_eq!(matched(&["stras"], "straße"), Vec::<&str>::new());
        assert_eq!(bounded("Straße", "STRASSE", true), vec![0..7]);
        assert!(bounded("Straße", "STRASSE", false).is_empty());
    }

    #[test]
    fn devanagari_vowel_signs_are_part_of_the_word() {
        // `\w` includes marks, so `नम` does not match inside `नमस्ते`.
        assert_eq!(matched(&["नम"], "नमस्ते दोस्त"), Vec::<&str>::new());
        assert_eq!(matched(&["दोस्त"], "नमस्ते दोस्त।"), ["दोस्त"]);
    }

    #[test]
    fn a_later_phrase_is_tried_when_an_earlier_one_is_not_bounded() {
        assert_eq!(matched(&["ab", "a"], "a b ab abc"), ["a", "ab"]);
        assert_eq!(matched(&["sig", "sig x"], "sigx sig x"), ["sig"]);
    }

    #[test]
    fn markers_are_never_entered() {
        assert_eq!(matched(&["s1"], "[[S1]] [S1]] [[S1] s1"), ["s1"]);
        assert_eq!(matched(&["s1"], "[[[S1]]"), Vec::<&str>::new());
    }

    #[test]
    fn an_empty_phrase_matches_between_words_and_moves_on() {
        let text = "a - b";
        let ranges = WholeWord::new(&[""])
            .map(|w| w.find_all(text))
            .unwrap_or_default();
        assert_eq!(ranges, [2..2, 3..3]);
    }

    #[test]
    fn emoji_and_punctuation_bound_a_word() {
        assert_eq!(matched(&["ok"], "👍ok, (OK)"), ["ok", "OK"]);
    }
}
