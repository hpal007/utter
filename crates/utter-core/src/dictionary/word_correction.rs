//! Word correction, after cleanup: puts dictionary words back where the speech model misheard
//! them. First each boost word's heard forms seen at least twice, matched exactly, unless the form
//! is itself a dictionary word; then near misses, spelt within a small distance of a boost word
//! once both are folded as History's search folds them. A near miss never touches an everyday
//! word, and an everyday word is never a target.

use super::entry::{DictionaryEntry, Id, Kind};
use super::whole_word::{self, WholeWord};
use crate::history::spelling_fold;
use crate::unicode_text::{canonical_key, character_count, is_letter, is_uppercase, lowercased};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// How often a heard form must have been corrected before it is put back on its own.
pub const HEARD_FORM_MINIMUM_COUNT: i64 = 2;
/// A near miss's normalised distance must be below this.
pub const MAX_NEAR_MISS_DISTANCE: f64 = 0.18;
/// How much a shared sound-alike key shrinks the distance.
pub const PHONETIC_FACTOR: f64 = 0.3;
/// The fewest letters a target may have.
pub const MINIMUM_LETTERS: usize = 4;
/// The most words a near miss may span.
pub const MAXIMUM_SPAN: usize = 3;

/// The corrected text, the entries that changed it, and how many of each kind of change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub text: String,
    pub used_entry_ids: HashSet<Id>,
    pub heard_forms: usize,
    pub near_misses: usize,
}

/// `text` with misheard dictionary words put back. `is_everyday` says whether a lowercase word is
/// in the language's own dictionary.
pub fn apply(
    text: &str,
    entries: &[DictionaryEntry],
    is_everyday: &dyn Fn(&str) -> bool,
) -> Applied {
    let targets: Vec<&DictionaryEntry> = entries
        .iter()
        .filter(|entry| {
            entry.kind == Kind::Boost
                && entry.word.graphemes(true).filter(|c| is_letter(c)).count() >= MINIMUM_LETTERS
                && !entry.word.contains("[[")
                && !entry
                    .normalized_word()
                    .split(' ')
                    .filter(|w| !w.is_empty())
                    .all(is_everyday)
        })
        .collect();
    let mut used = HashSet::new();
    if targets.is_empty() || text.is_empty() {
        return Applied {
            text: text.to_owned(),
            used_entry_ids: used,
            heard_forms: 0,
            near_misses: 0,
        };
    }
    let (after_heard, heard_forms) = apply_heard_forms(text, &targets, entries, &mut used);
    let (after_near, near_misses) =
        apply_near_misses(&after_heard, &targets, is_everyday, &mut used);
    Applied {
        text: after_near,
        used_entry_ids: used,
        heard_forms,
        near_misses,
    }
}

/// Replaces each heard form seen often enough with its word; returns the text and how many.
fn apply_heard_forms(
    text: &str,
    targets: &[&DictionaryEntry],
    entries: &[DictionaryEntry],
    used: &mut HashSet<Id>,
) -> (String, usize) {
    // A form that is a word of the dictionary in its own right is that word, not a mishearing.
    let words: HashSet<String> = entries
        .iter()
        .map(|entry| whole_word::match_key(&entry.normalized_word()))
        .collect();
    let mut entry_by_form: HashMap<String, &DictionaryEntry> = HashMap::new();
    let mut forms: Vec<String> = Vec::new();
    for entry in targets {
        for heard in entry
            .heard_forms
            .iter()
            .filter(|h| h.count >= HEARD_FORM_MINIMUM_COUNT)
        {
            let key = DictionaryEntry::normalize(&heard.form);
            let identity = whole_word::match_key(&key);
            if key.is_empty() || words.contains(&identity) || entry_by_form.contains_key(&identity)
            {
                continue;
            }
            entry_by_form.insert(identity, entry);
            forms.push(key);
        }
    }
    // Longest first, so a longer form wins where two overlap.
    forms.sort_by_key(|f| std::cmp::Reverse(character_count(f)));
    let Some(matcher) = (!forms.is_empty())
        .then(|| WholeWord::new(&forms))
        .flatten()
    else {
        return (text.to_owned(), 0);
    };
    let mut output = text.to_owned();
    let mut count = 0;
    for range in matcher.find_all(text).into_iter().rev() {
        let found = &output[range.clone()];
        let Some(entry) =
            entry_by_form.get(&whole_word::match_key(&DictionaryEntry::normalize(found)))
        else {
            continue;
        };
        let replacement = cased(&entry.word, found);
        output.replace_range(range, &replacement);
        used.insert(entry.id.clone());
        count += 1;
    }
    (output, count)
}

/// A word of the text: letters and digits with inner apostrophes and hyphens.
struct Token {
    range: Range<usize>,
    word: String,
}

/// Replaces runs of up to [`MAXIMUM_SPAN`] words spelt close to a boost word; returns the text and
/// how many.
fn apply_near_misses(
    text: &str,
    targets: &[&DictionaryEntry],
    is_everyday: &dyn Fn(&str) -> bool,
    used: &mut HashSet<Id>,
) -> (String, usize) {
    let tokens = tokenize(text);
    if tokens.is_empty() {
        return (text.to_owned(), 0);
    }
    let keyed: Vec<(&DictionaryEntry, String, String)> = targets
        .iter()
        .map(|entry| {
            let joined = entry.word.replace(' ', "");
            (
                *entry,
                spelling_fold::collapse(&joined),
                spelling_fold::phonetic(&joined),
            )
        })
        .collect();
    let target_words: HashSet<String> = targets
        .iter()
        .flat_map(|e| {
            e.normalized_word()
                .split(' ')
                .filter(|w| !w.is_empty())
                .map(canonical_key)
                .collect::<Vec<_>>()
        })
        .collect();
    let mut replacements: Vec<(Range<usize>, &DictionaryEntry)> = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let mut best: Option<(usize, &DictionaryEntry, f64)> = None;
        for span in 1..=MAXIMUM_SPAN {
            if index + span > tokens.len() {
                break;
            }
            let window = &tokens[index..index + span];
            if !is_contiguous(window, text) {
                break;
            }
            // One everyday word, or a dictionary word as it is, ends the window: a near miss
            // never swallows the words around it.
            let last = &window[span - 1].word;
            if is_everyday(&lowercased(last))
                || target_words.contains(&canonical_key(&DictionaryEntry::normalize(last)))
            {
                break;
            }
            let words: Vec<&str> = window.iter().map(|t| t.word.as_str()).collect();
            let joined = words.concat();
            let folded = spelling_fold::collapse(&joined);
            let phonetic = spelling_fold::phonetic(&joined);
            let spoken = canonical_key(&DictionaryEntry::normalize(&words.join(" ")));
            for (entry, target_folded, target_phonetic) in &keyed {
                if spoken == canonical_key(&entry.normalized_word()) {
                    continue;
                }
                let Some(score) = score(&folded, &phonetic, target_folded, target_phonetic)
                    .filter(|s| *s < MAX_NEAR_MISS_DISTANCE)
                else {
                    continue;
                };
                if best.is_none_or(|(_, _, b)| score < b) {
                    best = Some((span, entry, score));
                }
            }
        }
        match best {
            Some((span, entry, _)) => {
                let range = tokens[index].range.start..tokens[index + span - 1].range.end;
                replacements.push((range, entry));
                index += span;
            }
            None => index += 1,
        }
    }
    let mut output = text.to_owned();
    for (range, entry) in replacements.iter().rev() {
        let replacement = cased(&entry.word, &text[range.clone()]);
        output.replace_range(range.clone(), &replacement);
        used.insert(entry.id.clone());
    }
    (output, replacements.len())
}

/// The normalised distance between two folded spellings, shrunk when their sound-alike keys
/// match; `None` when their lengths differ by more than a quarter.
pub fn score(folded: &str, phonetic: &str, target: &str, target_phonetic: &str) -> Option<f64> {
    let a: Vec<String> = folded.graphemes(true).map(canonical_key).collect();
    let b: Vec<String> = target.graphemes(true).map(canonical_key).collect();
    let longest = a.len().max(b.len());
    if longest == 0 || a.len().abs_diff(b.len()) * 4 > longest {
        return None;
    }
    let distance = levenshtein(&a, &b) as f64 / longest as f64;
    Some(if !phonetic.is_empty() && phonetic == target_phonetic {
        distance * PHONETIC_FACTOR
    } else {
        distance
    })
}

/// Edit distance between two lists of characters.
pub fn levenshtein<T: PartialEq>(a: &[T], b: &[T]) -> usize {
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        current[0] = i;
        for j in 1..=b.len() {
            let substitution = previous[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            current[j] = (previous[j] + 1).min(current[j - 1] + 1).min(substitution);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

/// The words of `text`, as the regex `(?<!\[\[)[\p{L}\p{N}]+(?:['’-][\p{L}\p{N}]+)*(?!\]\])`
/// finds them with backtracking: at each start not after `[[`, the longest match whose end is not
/// before `]]`, backing off one character at a time, so snippet markers are skipped.
fn tokenize(text: &str) -> Vec<Token> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let word = is_letter_or_number;
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let start = chars[i].0;
        let after_marker = text[..start].ends_with("[[");
        if after_marker || !word(chars[i].1) {
            i += 1;
            continue;
        }
        // Every place the pattern could end, in order: after each word character of the
        // longest run, where a separator is followed by a word character.
        let mut ends = Vec::new();
        let mut j = i;
        while j < chars.len() && word(chars[j].1) {
            j += 1;
            ends.push(j);
            let separator = j < chars.len() && matches!(chars[j].1, '\'' | '\u{2019}' | '-');
            if separator && chars.get(j + 1).is_some_and(|&(_, c)| word(c)) {
                j += 1;
            }
        }
        let byte = |k: usize| chars.get(k).map_or(text.len(), |&(b, _)| b);
        let chosen = ends
            .iter()
            .rev()
            .copied()
            .find(|&end| !text[byte(end)..].starts_with("]]"));
        match chosen {
            Some(end) => {
                tokens.push(Token {
                    range: start..byte(end),
                    word: text[start..byte(end)].to_owned(),
                });
                i = end;
            }
            None => i += 1,
        }
    }
    tokens
}

/// `\p{L}` or `\p{N}`.
fn is_letter_or_number(c: char) -> bool {
    use std::sync::LazyLock;
    static PATTERN: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\A[\p{L}\p{N}]\z").expect("a valid pattern"));
    let mut buffer = [0; 4];
    PATTERN.is_match(c.encode_utf8(&mut buffer))
}

/// Whether only spaces separate the window's words, so a near miss never crosses punctuation.
fn is_contiguous(window: &[Token], text: &str) -> bool {
    window.windows(2).all(|pair| {
        text[pair[0].range.end..pair[1].range.start]
            .chars()
            .all(|c| c == ' ')
    })
}

/// `word` as written in the dictionary, with a capital first letter where the misheard text had
/// one and the word is all lowercase.
fn cased(word: &str, heard: &str) -> String {
    let heard_starts_upper = heard.graphemes(true).next().is_some_and(is_uppercase);
    if !heard_starts_upper || word != lowercased(word) {
        return word.to_owned();
    }
    let mut characters = word.graphemes(true);
    let first = characters
        .next()
        .map(crate::unicode_text::uppercased)
        .unwrap_or_default();
    first + characters.as_str()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictionary::entry::{HeardForm, Source};

    const EVERYDAY: &[&str] = &[
        "the", "model", "walk", "tree", "cloud", "utter", "is", "run", "on", "this",
    ];

    fn is_everyday(word: &str) -> bool {
        EVERYDAY.contains(&word)
    }

    fn boost(word: &str, heard: &[(&str, i64)]) -> DictionaryEntry {
        let mut entry = DictionaryEntry::new(
            Id(word.into()),
            word.into(),
            Kind::Boost,
            None,
            Source::Learned,
        );
        entry.heard_forms = heard
            .iter()
            .map(|(form, count)| HeardForm {
                form: (*form).into(),
                count: *count,
                last_heard: None,
            })
            .collect();
        entry
    }

    fn corrected(text: &str, entries: &[DictionaryEntry]) -> Applied {
        apply(text, entries, &is_everyday)
    }

    #[test]
    fn heard_forms_seen_twice() {
        let result = corrected("the ParaQit model", &[boost("Parakeet", &[("ParaQit", 2)])]);
        assert_eq!(result.text, "the Parakeet model");
        assert_eq!(result.heard_forms, 1);
        assert_eq!(
            result.used_entry_ids,
            HashSet::from([Id("Parakeet".into())])
        );
    }

    #[test]
    fn a_heard_form_that_is_another_word_is_left() {
        let entries = [boost("Telaara", &[("Telara", 2)]), boost("Telara", &[])];
        let result = corrected("met Telara today", &entries);
        assert_eq!(result.text, "met Telara today");
        assert_eq!(result.heard_forms, 0);
    }

    #[test]
    fn a_heard_form_seen_once_is_left() {
        let result = corrected("walk tree is on", &[boost("ortree", &[("walk tree", 1)])]);
        assert_eq!(result.text, "walk tree is on");
    }

    #[test]
    fn a_near_miss() {
        let result = corrected("run Nemotrone on this", &[boost("Nemotron", &[])]);
        assert_eq!(result.text, "run Nemotron on this");
        assert_eq!(result.near_misses, 1);
    }

    #[test]
    fn a_near_miss_across_two_words() {
        let result = corrected("the para keet model", &[boost("Parakeet", &[])]);
        assert_eq!(result.text, "the Parakeet model");
    }

    #[test]
    fn everyday_words_are_never_touched() {
        let result = corrected("the cloud model", &[boost("Claude", &[])]);
        assert_eq!(result.text, "the cloud model");
    }

    #[test]
    fn an_everyday_target_is_skipped() {
        assert_eq!(
            corrected("Uter is on", &[boost("Utter", &[])]).text,
            "Uter is on"
        );
    }

    #[test]
    fn never_across_punctuation() {
        let result = corrected("the para, keet model", &[boost("Parakeet", &[])]);
        assert_eq!(result.text, "the para, keet model");
    }

    #[test]
    fn the_capital_is_kept_at_a_sentence_start() {
        let result = corrected("Nemotrone is on", &[boost("nemotron", &[])]);
        assert_eq!(result.text, "Nemotron is on");
    }

    #[test]
    fn the_exact_word_is_not_a_use() {
        let result = corrected("run Nemotron on this", &[boost("Nemotron", &[])]);
        assert_eq!(result.text, "run Nemotron on this");
        assert!(result.used_entry_ids.is_empty());
    }

    #[test]
    fn a_far_spelling_is_left() {
        let result = corrected("run pneumotron on this", &[boost("nemotron", &[])]);
        assert_eq!(result.text, "run pneumotron on this");
    }

    #[test]
    fn snippet_markers_are_skipped() {
        let result = corrected("the [[S1]] model", &[boost("Sone", &[])]);
        assert_eq!(result.text, "the [[S1]] model");
    }

    #[test]
    fn edit_distance() {
        let chars = |s: &str| s.chars().collect::<Vec<_>>();
        assert_eq!(levenshtein(&chars("kitten"), &chars("sitting")), 3);
        assert_eq!(levenshtein(&chars(""), &chars("abc")), 3);
    }

    #[test]
    fn tokens_skip_snippet_markers() {
        let words =
            |text: &str| -> Vec<String> { tokenize(text).into_iter().map(|t| t.word).collect() };
        assert_eq!(
            words("the [[S1]] model's re-do"),
            ["the", "model's", "re-do"]
        );
        assert_eq!(words("[[S12]] x"), ["1", "x"]);
        assert_eq!(words("a-"), ["a"]);
    }
}
