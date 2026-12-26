//! Detects and removes prompt scaffolding a model copied into its answer,
//! matched by shape, not by name.

use crate::unicode_text::{
    canonically_equal, contains, has_prefix, is_newline, is_number, is_uppercase, trim_whitespaces,
    trim_whitespaces_and_newlines,
};
use unicode_segmentation::UnicodeSegmentation;

/// Markers this app writes into a prompt.
pub const KNOWN_MARKERS: [&str; 4] = [
    "RAW_TRANSCRIPTION",
    "SELECTED_TEXT",
    "VOICE_COMMAND",
    "TRANSCRIPT",
];

/// The name in a fence-opening line: `<<<` then a SHOUTING_NAME, alone on its line.
pub fn fence_name(line: &str) -> Option<String> {
    let trimmed = trim_whitespaces(line);
    if !has_prefix(trimmed, "<<<") {
        return None;
    }
    let name = trimmed.get(3..)?;
    is_marker_shaped(name).then(|| name.to_owned())
}

/// Whether `text` is SHOUTING_SNAKE_CASE of 4 to 40 characters, the shape of every prompt
/// marker. A dictated word never looks like this on a line of its own.
pub fn is_marker_shaped(text: &str) -> bool {
    let characters: Vec<&str> = text.graphemes(true).collect();
    if !(4..=40).contains(&characters.len()) || !is_uppercase(characters[0]) {
        return false;
    }
    characters
        .iter()
        .all(|c| is_uppercase(c) || is_number(c) || *c == "_")
}

/// Removes a fence the model wrapped around its own answer: an opening
/// `<<<NAME` line, and the matching bare `NAME` line that closes it.
pub fn strip_fences(text: &str) -> String {
    let lines: Vec<&str> = text.split(is_newline).collect();
    let (mut start, mut end) = (0, lines.len());

    let mut opened_with: Option<String> = None;
    while start < end {
        let first = lines[start];
        let trimmed = trim_whitespaces(first);
        if let Some(name) = fence_name(first) {
            opened_with = Some(name);
        } else if is_known_marker(trimmed) {
            opened_with = Some(trimmed.to_owned());
        } else {
            break;
        }
        start += 1;
    }

    while start < end {
        let last = lines[end - 1];
        let trimmed = trim_whitespaces(last);
        let closes = trimmed.is_empty()
            || opened_with
                .as_deref()
                .is_some_and(|name| canonically_equal(trimmed, name))
            || is_known_marker(trimmed)
            || fence_name(last).is_some();
        if !closes {
            break;
        }
        end -= 1;
    }

    trim_whitespaces_and_newlines(&lines[start..end].join("\n")).to_owned()
}

/// Whether prompt scaffolding remains in `text` after stripping.
pub fn survives(text: &str) -> bool {
    if contains(text, "<<<") {
        return true;
    }
    if text
        .split(is_newline)
        .any(|line| is_known_marker(trim_whitespaces(line)))
    {
        return true;
    }
    KNOWN_MARKERS
        .iter()
        .filter(|m| **m != "TRANSCRIPT")
        .any(|m| contains(text, m))
}

fn is_known_marker(text: &str) -> bool {
    KNOWN_MARKERS.iter().any(|m| canonically_equal(m, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_shape() {
        assert!(is_marker_shaped("ABCD"));
        assert!(is_marker_shaped("A1_B"));
        assert!(!is_marker_shaped("ABC"));
        assert!(!is_marker_shaped(&"A".repeat(41)));
        assert!(!is_marker_shaped("_ABC"));
        assert!(!is_marker_shaped("1ABC"));
        assert!(!is_marker_shaped("ABCd"));
        assert!(!is_marker_shaped(""));
    }

    #[test]
    fn fences_and_blank_lines() {
        assert_eq!(strip_fences("  <<<OUTPUT  \nwords\n\n  \n"), "words");
        assert_eq!(strip_fences("<<<OUTPUT\r\nwords\r\nOUTPUT"), "words");
        assert_eq!(strip_fences("TRANSCRIPT"), "");
        assert_eq!(strip_fences(""), "");
        assert_eq!(strip_fences("words\n<<<OTHER_NAME"), "words");
    }

    #[test]
    fn a_marker_alone_on_a_line_survives() {
        assert!(survives("words\n  TRANSCRIPT \nmore"));
        assert!(!survives("the TRANSCRIPT said so"));
    }
}
