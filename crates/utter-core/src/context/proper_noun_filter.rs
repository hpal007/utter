//! Picks name-like tokens out of the text read from the interface around the cursor.

use super::cursor_context::PROPER_NOUN_LIMIT;
use crate::unicode_text::{
    canonical_key, character_count, is_letter, is_newline_character, is_uppercase,
    is_whitespace_character, lowercased, trim_punctuation,
};
use std::collections::HashSet;
use unicode_segmentation::UnicodeSegmentation;

/// Words capitalised for grammar rather than because they are names.
const ORDINARY: &[&str] = &[
    "the",
    "and",
    "for",
    "with",
    "from",
    "this",
    "that",
    "you",
    "your",
    "our",
    "new",
    "all",
    "any",
    "not",
    "but",
    "are",
    "was",
    "were",
    "has",
    "have",
    "can",
    "will",
    "would",
    "should",
    "could",
    "when",
    "what",
    "where",
    "who",
    "how",
    "why",
    "yes",
    "no",
    "ok",
    "okay",
    "add",
    "edit",
    "delete",
    "close",
    "open",
    "save",
    "cancel",
    "done",
    "next",
    "back",
    "search",
    "settings",
    "file",
    "view",
    "help",
    "window",
    "menu",
    "show",
    "hide",
    "more",
    "less",
    "hi",
    "hello",
    "hey",
    "dear",
    "thanks",
    "thank",
    "please",
    "sorry",
    "sure",
    "great",
    "good",
    "nice",
    "cool",
    "fine",
    "morning",
    "evening",
    "night",
    "regards",
    "best",
    "cheers",
    "welcome",
    "bye",
    "i'm",
    "i'll",
    "i've",
    "i'd",
    "it's",
    "let's",
    "that's",
    "there's",
    "here",
    "there",
    "just",
    "also",
    "today",
    "tomorrow",
    "yesterday",
    "now",
    "then",
    "well",
    "maybe",
];

/// Whether a lowercased token is a word capitalised for grammar; a typographic apostrophe
/// reads as a plain one.
pub fn is_ordinary(key: &str) -> bool {
    let plain = key.replace('\u{2019}', "'");
    ORDINARY.contains(&plain.as_str())
}

/// Filters and caps harvested strings into name candidates, deduplicated case-insensitively.
pub fn candidates(harvested: &[String], limit: Option<usize>) -> Vec<String> {
    let limit = limit.unwrap_or(PROPER_NOUN_LIMIT);
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for text in harvested {
        for token in tokenize(text) {
            if result.len() >= limit {
                return result;
            }
            if seen.insert(canonical_key(&lowercased(&token))) {
                result.push(token);
            }
        }
    }
    result
}

/// Splits a harvested string and keeps only the parts that look like names.
fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for cluster in text.graphemes(true) {
        if is_whitespace_character(cluster) || is_newline_character(cluster) {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        } else {
            current.push_str(cluster);
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
        .iter()
        .map(|token| trim_punctuation(token).to_owned())
        .filter(|token| is_name_like(token))
        .collect()
}

/// A name candidate: 2–30 characters, a letter, and capitalised or mixed-case in a way prose is
/// not, which catches `Priyanka`, `HDFC`, `SwiftUI` and `macOS` but not `the` or `about`.
pub fn is_name_like(token: &str) -> bool {
    let count = character_count(token);
    if !(2..=30).contains(&count) {
        return false;
    }
    if !token.graphemes(true).any(is_letter) {
        return false;
    }
    if is_ordinary(&lowercased(token)) {
        return false;
    }
    let mut clusters = token.graphemes(true);
    if clusters.next().is_some_and(is_uppercase) {
        return true;
    }
    clusters.any(is_uppercase)
}
