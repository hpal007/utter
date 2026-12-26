//! Two lossy folds that let History search find a word spelt another way: `collapse` squashes
//! the spellings Hinglish typists swap freely, `phonetic` keeps only the consonant skeleton.
//! Devanagari is read as Roman first. Used for search only, never on delivered text.

use super::devanagari_roman;
use crate::unicode_text;
use unicode_segmentation::UnicodeSegmentation;

const VOWELS: [&str; 6] = ["a", "e", "i", "o", "u", "y"];

/// Case and diacritics folded, Devanagari in Roman letters, then: `ph` to `f`, `w` to `v`, `ee`
/// to `i`, `oo` to `u`, `aa` to `a`, doubled letters (not digits) squashed, a word's final `h`
/// after a vowel dropped.
pub fn collapse(text: &str) -> String {
    let folded = devanagari_roman::roman(&unicode_text::fold(text));
    unicode_text::split_on_whitespace(&folded)
        .into_iter()
        .map(|(_, word)| collapse_word(word))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `collapse` for one already folded word.
fn collapse_word(word: &str) -> String {
    let mut w = word.to_owned();
    for (from, to) in [
        ("ph", "f"),
        ("w", "v"),
        ("ee", "i"),
        ("oo", "u"),
        ("aa", "a"),
    ] {
        w = w.replace(from, to);
    }
    let mut w = squash_doubles(&w);
    let characters: Vec<&str> = w.graphemes(true).collect();
    if characters.last() == Some(&"h")
        && characters.len() >= 2
        && VOWELS.contains(&characters[characters.len() - 2])
    {
        w.pop();
    }
    w
}

/// The collapsed form with aspirates folded (`kh` to `k`), `c` and `q` as `k`, `sh` as `s`, `z`
/// as `s`, `x` as `ks`, and every vowel but a leading one dropped: the key two spellings of one
/// name share. A word of punctuation alone leaves nothing.
pub fn phonetic(text: &str) -> String {
    phonetic_of_collapsed(&collapse(text))
}

/// `phonetic` of text `collapse` has already folded.
pub fn phonetic_of_collapsed(collapsed: &str) -> String {
    collapsed
        .split(' ')
        .filter(|w| !w.is_empty())
        .map(phonetic_word)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `phonetic` for one collapsed word.
fn phonetic_word(word: &str) -> String {
    let mut w = word.to_owned();
    for (from, to) in [
        ("chh", "c"),
        ("ch", "c"),
        ("sh", "s"),
        ("kh", "k"),
        ("gh", "g"),
        ("jh", "j"),
        ("th", "t"),
        ("dh", "d"),
        ("bh", "b"),
        ("c", "k"),
        ("q", "k"),
        ("x", "ks"),
        ("z", "s"),
    ] {
        w = w.replace(from, to);
    }
    // Letters and digits only, so a word keeps its key with punctuation attached.
    let mut out = String::new();
    for character in w.graphemes(true) {
        if !(unicode_text::is_letter(character) || unicode_text::is_number(character)) {
            continue;
        }
        if !out.is_empty() && VOWELS.contains(&character) {
            continue;
        }
        out.push_str(character);
    }
    squash_doubles(&out)
}

/// A run of one letter becomes one letter; digits are left alone, so `2000` stays `2000`.
fn squash_doubles(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    let mut last: Option<&str> = None;
    for character in word.graphemes(true) {
        let repeat = last.is_some_and(|l| unicode_text::canonically_equal(l, character));
        if !(unicode_text::is_letter(character) && repeat) {
            out.push_str(character);
            last = Some(character);
        }
    }
    out
}
