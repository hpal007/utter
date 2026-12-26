//! Spoken lists: where an enumeration starts in a transcript, and rendering the HTML list
//! markup cleanup writes as plain `1. ` and `- ` lines.

use crate::unicode_text::{
    is_letter, is_number, is_whitespace_character, lowercased, trim_whitespaces_and_newlines,
};
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;
use unicode_segmentation::UnicodeSegmentation;

/// Ordinal markers that open an item when the speaker enumerates.
const ORDINALS: &[&str] = &[
    "first", "firstly", "second", "secondly", "third", "thirdly", "fourth", "fourthly", "fifth",
    "lastly",
];

/// Counts that can precede a list of things, spoken or written.
const COUNTS: &[&str] = &[
    "two",
    "three",
    "four",
    "five",
    "six",
    "2",
    "3",
    "4",
    "5",
    "6",
    "a few",
    "several",
    "a couple of",
    "multiple",
];

/// Nouns a speaker counts before listing them.
const COUNTABLES: &[&str] = &[
    "rules",
    "things",
    "options",
    "reasons",
    "steps",
    "points",
    "items",
    "ways",
    "parts",
    "questions",
    "changes",
    "ideas",
    "tasks",
    "problems",
    "issues",
    "requirements",
    "features",
    "checks",
    "cases",
    "notes",
];

/// Where a spoken enumeration starts, as an index into `words` (split at whitespace): a count
/// phrase ("three things"), or the first ordinal once two different ones are heard.
pub fn enumeration_start<S: AsRef<str>>(words: &[S]) -> Option<usize> {
    let plain: Vec<String> = words
        .iter()
        .map(|w| {
            lowercased(w.as_ref())
                .graphemes(true)
                .filter(|c| is_letter(c) || is_number(c))
                .collect()
        })
        .collect();
    let mut starts = Vec::new();
    for index in 0..plain.len() {
        for phrase in COUNTS {
            let phrase: Vec<&str> = phrase.split(' ').collect();
            let end = index + phrase.len();
            if end < plain.len()
                && plain[index..end].iter().zip(&phrase).all(|(w, p)| w == p)
                && COUNTABLES.contains(&plain[end].as_str())
            {
                starts.push(index);
            }
        }
    }
    let mut heard = HashSet::new();
    let mut first_ordinal = None;
    for (index, word) in plain.iter().enumerate() {
        if !ORDINALS.contains(&word.as_str()) {
            continue;
        }
        let first = *first_ordinal.get_or_insert(index);
        heard.insert(word.as_str());
        if heard.len() >= 2 {
            starts.push(first);
            break;
        }
    }
    starts.into_iter().min()
}

/// The number of words in a transcript, split at whitespace characters.
pub fn word_count(transcript: &str) -> usize {
    let mut count = 0;
    let mut in_word = false;
    for character in transcript.graphemes(true) {
        let space = is_whitespace_character(character);
        if !space && !in_word {
            count += 1;
        }
        in_word = !space;
    }
    count
}

/// Compiles a constant pattern.
fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a valid constant pattern")
}

static ANY_LIST_TAG: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)<(ol|ul|li)\b|</(ol|ul|li)>"));
static LIST_OPEN: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)<(ol|ul)\b[^>]*>"));
static OL_CLOSE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)</ol>"));
static UL_CLOSE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)</ul>"));
static LI_OPEN: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)<li\b[^>]*>"));
static LI_CLOSE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)</li>"));
static LIST_CLOSE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)</(ol|ul)>"));
static STRAY_TAG: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)</?(ol|ul|li)\b[^>]*>"));
/// A run of whitespace as ICU's `\s` defines it: `[\t\n\f\r\p{Z}]`.
static SPACE_RUN: LazyLock<Regex> = LazyLock::new(|| re(r"[\t\n\x0C\r\p{Z}]+"));
static BLANK_RUN: LazyLock<Regex> = LazyLock::new(|| re(r"\n{3,}"));

/// Renders cleanup's reply into the text to deliver: `<ol>`, `<ul>` and `<li>` markup become
/// `1. ` and `- ` lines.
pub fn render(text: &str) -> String {
    if !ANY_LIST_TAG.is_match(text) {
        return collapse_blank_runs(text);
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some(block) = next_list_block(rest) {
        out.push_str(&rest[..block.start]);
        out.truncate(trimmed_trailing_blank_line(&out).len());
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&block.rendered);
        rest = dropping_leading_blank_line(&rest[block.end..]);
        if !rest.is_empty() && !rest.starts_with('\n') {
            out.push('\n');
        }
    }
    out.push_str(rest);
    collapse_blank_runs(&STRAY_TAG.replace_all(&out, ""))
}

/// A list block's byte range in the text searched and its plain lines.
struct ListBlock {
    start: usize,
    end: usize,
    rendered: String,
}

/// The next `<ol>…</ol>` or `<ul>…</ul>`, rendered to plain lines; `None` when there is none or
/// the first has no items.
fn next_list_block(text: &str) -> Option<ListBlock> {
    let open = LIST_OPEN.find(text)?;
    let ordered = lowercased(open.as_str()).contains("<ol");
    let close_tag: &Regex = if ordered { &OL_CLOSE } else { &UL_CLOSE };
    let tail = &text[open.end()..];
    // An unclosed block still renders: dropping its items would lose text.
    let close = close_tag.find(tail);
    let body = &tail[..close.map_or(tail.len(), |c| c.start())];
    let items = list_items(body);
    if items.is_empty() {
        return None;
    }
    let lines: Vec<String> = items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            if ordered {
                format!("{}. {item}", i + 1)
            } else {
                format!("- {item}")
            }
        })
        .collect();
    Some(ListBlock {
        start: open.start(),
        end: close.map_or(text.len(), |c| open.end() + c.end()),
        rendered: lines.join("\n"),
    })
}

/// The text of each `<li>` in `body`, whitespace collapsed; empty items are skipped.
fn list_items(body: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut rest = body;
    while let Some(open) = LI_OPEN.find(rest) {
        let tail = &rest[open.end()..];
        // An unclosed item ends where the next one starts.
        let close = LI_CLOSE
            .find(tail)
            .or_else(|| LI_OPEN.find(tail))
            .or_else(|| LIST_CLOSE.find(tail));
        let item = &tail[..close.map_or(tail.len(), |c| c.start())];
        let cleaned = SPACE_RUN.replace_all(item, " ");
        let cleaned = trim_whitespaces_and_newlines(&cleaned);
        if !cleaned.is_empty() {
            items.push(cleaned.to_owned());
        }
        // Resume at an unclosed item's opening tag, not past it.
        let resume = close.map_or(tail.len(), |c| {
            if lowercased(c.as_str()).starts_with("</li") {
                c.end()
            } else {
                c.start()
            }
        });
        rest = &tail[resume..];
    }
    items
}

/// `text` without its trailing newline and space characters.
fn trimmed_trailing_blank_line(text: &str) -> &str {
    let mut out = text;
    while let Some(last) = out.graphemes(true).next_back()
        && (last == "\n" || last == " ")
    {
        out = &out[..out.len() - last.len()];
    }
    out
}

/// `text` without its leading newline and space characters.
fn dropping_leading_blank_line(text: &str) -> &str {
    let mut out = text;
    while let Some(first) = out.graphemes(true).next()
        && (first == "\n" || first == " ")
    {
        out = &out[first.len()..];
    }
    out
}

/// Collapses runs of three or more newlines to a paragraph break, and trims.
fn collapse_blank_runs(text: &str) -> String {
    trim_whitespaces_and_newlines(&BLANK_RUN.replace_all(text, "\n\n")).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_need_a_countable_after_them() {
        assert_eq!(enumeration_start(&["three", "misses"]), None);
        assert_eq!(enumeration_start(&["three"]), None);
        assert_eq!(enumeration_start(&["Three", "STEPS:"]), Some(0));
        assert_eq!(enumeration_start(&["first", "first", "thirdly"]), Some(0));
        assert_eq!(enumeration_start::<&str>(&[]), None);
    }

    #[test]
    fn whitespace_characters_split_words() {
        assert_eq!(word_count(""), 0);
        assert_eq!(word_count("a\r\nb\tc\u{2028}d"), 4);
        assert_eq!(word_count(" a "), 1);
    }

    #[test]
    fn an_unclosed_block_still_renders() {
        assert_eq!(render("Intro <ul><li>A</li><li>B"), "Intro\n- A\n- B");
        assert_eq!(render("<UL><LI>A</LI></UL>"), "- A");
    }

    #[test]
    fn a_crlf_ending_is_one_character() {
        assert_eq!(trimmed_trailing_blank_line("a\r\n"), "a\r\n");
        assert_eq!(trimmed_trailing_blank_line("a \n "), "a");
        assert_eq!(dropping_leading_blank_line("\r\na"), "\r\na");
    }
}
