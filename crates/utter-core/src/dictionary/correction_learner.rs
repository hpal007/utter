//! Correction learning's text side: aligns a delivered dictation with the field's later text, word
//! by word, into an edit vector and the corrections worth learning.

use super::word_correction::levenshtein;
use crate::context::proper_noun_filter;
use crate::diff::token_alignment::{self, AlignmentStep};
use crate::history::edit_vector::EditVector;
use crate::unicode_text::{
    canonical_key, canonically_equal, character_count, has_prefix, is_letter,
    is_punctuation_or_symbol, lowercased, split_on_whitespace,
};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// A phrase the person wrote in place of what was delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// What they wrote.
    pub phrase: String,
    /// What was delivered there.
    pub observed_source: String,
}

/// One read of the field: how much changed, and what is worth learning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extraction {
    pub vector: EditVector,
    pub candidates: Vec<Candidate>,
}

/// Longest replaced run (in tokens, per side) still treated as a phrase.
pub const MAX_CHANGED_TOKENS: usize = 4;
/// Tokens needed to anchor the delivered text inside a longer field.
pub const ANCHOR_TOKENS: usize = 2;
/// Most tokens per side the diff is run on.
pub const DIFF_TOKEN_LIMIT: usize = 2000;
/// The share of the longer spelling that may differ and still be the same word said differently.
pub const MAX_SPELLING_DISTANCE: f64 = 0.6;

/// A word of the field or the dictation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// Punctuation and symbols trimmed from the ends, case kept.
    pub text: String,
    /// Lowercased, for matching; canonically composed, so canonically equal spellings match.
    pub key: String,
}

/// Whitespace-separated words, punctuation and symbols stripped from the ends only.
pub fn tokens(text: &str) -> Vec<Token> {
    split_on_whitespace(text)
        .into_iter()
        .filter_map(|(_, raw)| {
            let trimmed = raw.trim_matches(is_punctuation_or_symbol);
            (!trimmed.is_empty()).then(|| Token {
                text: trimmed.to_owned(),
                key: canonical_key(&lowercased(trimmed)),
            })
        })
        .collect()
}

/// How `current` (the field's text) differs from `delivered`, and the corrections worth learning
/// from it. `None` when the dictation cannot be found in the field at all.
pub fn extract(delivered: &str, current: &str) -> Option<Extraction> {
    let delivered_tokens = tokens(delivered);
    let current_tokens = tokens(current);
    if delivered_tokens.is_empty() || current_tokens.is_empty() {
        return None;
    }
    let same_keys = delivered_tokens.len() == current_tokens.len()
        && delivered_tokens
            .iter()
            .zip(&current_tokens)
            .all(|(a, b)| a.key == b.key);
    if same_keys {
        return Some(Extraction {
            vector: EditVector {
                matched: delivered_tokens.len() as i64,
                ..EditVector::default()
            },
            candidates: Vec::new(),
        });
    }

    let region = locate(&delivered_tokens, &current_tokens)?;
    // Too long to compare ([`changes`] gives nothing): unknown, not "untouched".
    if delivered_tokens.len() > DIFF_TOKEN_LIMIT || region.len() > DIFF_TOKEN_LIMIT {
        return None;
    }
    let runs = trim_surrounding_insertions(changes(&delivered_tokens, &current_tokens[region]));

    let mut vector = EditVector::default();
    for run in &runs {
        let paired = run.heard.len().min(run.write.len());
        vector.substituted += paired as i64;
        vector.deleted += (run.heard.len() - paired) as i64;
        vector.inserted += (run.write.len() - paired) as i64;
    }
    vector.matched = delivered_tokens.len() as i64 - vector.substituted - vector.deleted;

    let replacements: Vec<&Change> = runs
        .iter()
        .filter(|run| {
            !run.heard.is_empty()
                && !run.write.is_empty()
                && run.heard.len() <= MAX_CHANGED_TOKENS
                && run.write.len() <= MAX_CHANGED_TOKENS
        })
        .collect();
    let plausible: Vec<Candidate> = replacements.iter().filter_map(|r| candidate(r)).collect();
    // One edit is kept as is; of several, only names are kept.
    let candidates = if replacements.len() == 1 {
        plausible
    } else {
        plausible
            .into_iter()
            .filter(|c| {
                c.phrase
                    .split(' ')
                    .filter(|w| !w.is_empty())
                    .all(proper_noun_filter::is_name_like)
            })
            .collect()
    };
    Some(Extraction { vector, candidates })
}

/// Text before and after the dictation is the field's, not an edit of it.
fn trim_surrounding_insertions(mut runs: Vec<Change>) -> Vec<Change> {
    if runs.last().is_some_and(|r| r.heard.is_empty()) {
        runs.pop();
    }
    if runs.first().is_some_and(|r| r.heard.is_empty()) {
        runs.remove(0);
    }
    runs
}

/// The run as a correction worth learning: a plausible respelling of a content word, not an
/// inflection of the same word.
fn candidate(run: &Change) -> Option<Candidate> {
    let heard = join(&run.heard);
    let write = join(&run.write);
    if canonically_equal(&heard, &write)
        || !run.write.iter().all(|t| is_plausible_token(&t.text))
        || run.write.iter().all(|t| is_function_word(&t.key))
        || !is_plausible_respelling(&heard, &write)
        || is_inflection(&heard, &write)
    {
        return None;
    }
    Some(Candidate {
        phrase: write,
        observed_source: heard,
    })
}

/// The tokens' text joined by single spaces.
fn join(tokens: &[Token]) -> String {
    tokens
        .iter()
        .map(|t| t.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Letters somewhere, no longer than a word can reasonably be; punctuation is allowed.
pub fn is_plausible_token(token: &str) -> bool {
    character_count(token) <= 30 && token.graphemes(true).any(is_letter)
}

const FUNCTION_WORDS: &[&str] = &[
    "a", "an", "of", "in", "on", "to", "it", "its", "is", "be", "been", "being", "i", "me", "my",
    "we", "us", "they", "them", "their", "he", "him", "his", "she", "her", "at", "by", "or", "as",
    "if", "so", "do", "did", "does", "than", "then", "there", "these", "those", "am", "up", "out",
    "into", "about", "just", "also", "very", "too", "now", "here",
];

/// Words that carry grammar rather than vocabulary. A run made only of these is a rephrasing.
pub fn is_function_word(key: &str) -> bool {
    FUNCTION_WORDS.contains(&key) || proper_noun_filter::is_ordinary(key)
}

const INFLECTION_SUFFIXES: &[&str] = &["s", "es", "d", "ed", "ing", "ly", "er", "est"];

/// The same lowercase word with a grammatical ending added or removed: `solve` to `solved`.
pub fn is_inflection(heard: &str, write: &str) -> bool {
    if !canonically_equal(heard, &lowercased(heard))
        || !canonically_equal(write, &lowercased(write))
    {
        return false;
    }
    let (short, long) = if character_count(heard) <= character_count(write) {
        (heard, write)
    } else {
        (write, heard)
    };
    let short_count = character_count(short);
    if short_count < 3 || !has_prefix(long, short) {
        return false;
    }
    let suffix: String = long.graphemes(true).skip(short_count).collect();
    INFLECTION_SUFFIXES.contains(&suffix.as_str())
}

/// Whether these two are plausibly the same word, respelled.
pub fn is_plausible_respelling(heard: &str, write: &str) -> bool {
    let a = characters(&lowercased(heard));
    let b = characters(&lowercased(write));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    (levenshtein(&a, &b) as f64) / (a.len().max(b.len()) as f64) < MAX_SPELLING_DISTANCE
}

/// The grapheme clusters of `text`, each keyed so canonically equal clusters compare equal.
fn characters(text: &str) -> Vec<String> {
    text.graphemes(true).map(canonical_key).collect()
}

/// One contiguous stretch where the delivered text and the field disagree. Either side may be
/// empty: an insertion or a deletion, neither of which is a correction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub heard: Vec<Token>,
    pub write: Vec<Token>,
}

/// Every changed run between `a` and `b`, aligned by token key.
pub fn changes(a: &[Token], b: &[Token]) -> Vec<Change> {
    if a.len() > DIFF_TOKEN_LIMIT || b.len() > DIFF_TOKEN_LIMIT {
        return Vec::new();
    }
    let mut result = Vec::new();
    let (mut heard, mut write) = (Vec::new(), Vec::new());
    let close = |heard: &mut Vec<Token>, write: &mut Vec<Token>, result: &mut Vec<Change>| {
        if !heard.is_empty() || !write.is_empty() {
            result.push(Change {
                heard: std::mem::take(heard),
                write: std::mem::take(write),
            });
        }
    };
    for step in token_alignment::steps(a, b, |x, y| x.key == y.key) {
        match step {
            AlignmentStep::Same(..) => close(&mut heard, &mut write, &mut result),
            AlignmentStep::OnlyInFirst(i) => heard.push(a[i].clone()),
            AlignmentStep::OnlyInSecond(j) => write.push(b[j].clone()),
        }
    }
    close(&mut heard, &mut write, &mut result);
    result
}

/// The stretch of a longer field that holds the dictation.
pub fn locate(delivered: &[Token], current: &[Token]) -> Option<Range<usize>> {
    // Equal length still needs a shared anchor, shorter for one- and two-token dictations.
    if current.len() == delivered.len() {
        let needed = ANCHOR_TOKENS.min(delivered.len().saturating_sub(1));
        let run = longest_run(delivered, current).map_or(0, |r| r.length);
        return (needed == 0 || run >= needed).then_some(0..current.len());
    }
    if delivered.len() > DIFF_TOKEN_LIMIT || current.len() > DIFF_TOKEN_LIMIT {
        return None;
    }
    let run = longest_run(delivered, current).filter(|r| r.length >= ANCHOR_TOKENS)?;
    // Where the dictation would start in the field if nothing but this run held its position,
    // widened either side by the most an edit may change.
    let origin = run.current_start as isize - run.delivered_start as isize;
    let lower = (origin - MAX_CHANGED_TOKENS as isize).max(0) as usize;
    let upper = ((origin + (delivered.len() + MAX_CHANGED_TOKENS) as isize).max(0) as usize)
        .min(current.len());
    (upper > lower).then_some(lower..upper)
}

/// The longest run of tokens common to the dictation and the field: where it starts in each, and
/// its length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommonRun {
    pub delivered_start: usize,
    pub current_start: usize,
    pub length: usize,
}

/// Longest contiguous run of tokens common to both, by key.
pub fn longest_run(a: &[Token], b: &[Token]) -> Option<CommonRun> {
    if a.is_empty() || b.is_empty() {
        return None;
    }
    let mut previous = vec![0_usize; b.len() + 1];
    let mut best = CommonRun {
        delivered_start: 0,
        current_start: 0,
        length: 0,
    };
    for i in 1..=a.len() {
        let mut row = vec![0_usize; b.len() + 1];
        for j in 1..=b.len() {
            if a[i - 1].key != b[j - 1].key {
                continue;
            }
            let length = previous[j - 1] + 1;
            row[j] = length;
            if length > best.length {
                best = CommonRun {
                    delivered_start: i - length,
                    current_start: j - length,
                    length,
                };
            }
        }
        previous = row;
    }
    (best.length > 0).then_some(best)
}
