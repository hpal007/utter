//! Checks whether pasted text landed, by reading the field back after the paste.

use super::delivery_target::DeliveryOutcome;
use crate::unicode_text::{canonically_equal, contains, fold, trim_whitespaces_and_newlines};
use unicode_normalization::UnicodeNormalization;

/// Whether `written` landed in the field: the same text, or the same words in the same order. A
/// rich text field keeps pasted words in its own shape: a blank line between paragraphs read
/// back as one line break, a list's "1." or "-" held as list formatting, a straight apostrophe
/// made curly. Those are the words landing, not the paste missing. `at_range` is the field's text where the paste should be, when the field could be read by
/// range; `whole_value` its whole value, when only that could be read. Neither readable is
/// `Unverified`, and so is a field that answers with no text, which shows nothing about where
/// the paste went.
pub fn judge(written: &str, at_range: Option<&str>, whole_value: Option<&str>) -> DeliveryOutcome {
    let expected = trim_whitespaces_and_newlines(written);
    if let Some(at_range) = at_range.filter(|read| has_text(read)) {
        let same = canonically_equal(at_range, written)
            || canonically_equal(trim_whitespaces_and_newlines(at_range), expected)
            || same_words(at_range, expected);
        return if same {
            DeliveryOutcome::Landed
        } else {
            DeliveryOutcome::Mismatched
        };
    }
    if let Some(whole_value) = whole_value.filter(|read| has_text(read)) {
        return if contains(whole_value, expected) || holds_words(whole_value, expected) {
            DeliveryOutcome::Landed
        } else {
            DeliveryOutcome::Mismatched
        };
    }
    DeliveryOutcome::Unverified
}

/// The words of `text` as compared after a paste: runs of letters and figures, folded, keeping
/// only those with a letter, so list numbers, bullets, spacing and punctuation drop out.
fn words(text: &str) -> Vec<String> {
    let folded: String = fold(text).nfc().collect();
    folded
        .split(|c: char| !c.is_alphanumeric() && !is_mark(c))
        .filter(|word| word.chars().any(char::is_alphabetic))
        .map(str::to_owned)
        .collect()
}

/// A combining mark, kept inside its word: a Devanagari virama is neither letter nor figure.
fn is_mark(c: char) -> bool {
    matches!(c, '\u{0900}'..='\u{0903}' | '\u{093A}'..='\u{094F}' | '\u{0951}'..='\u{0957}'
        | '\u{0962}'..='\u{0963}' | '\u{0300}'..='\u{036F}' | '\u{200C}'..='\u{200D}')
}

/// Whether `read` is `written`'s words and nothing more.
fn same_words(read: &str, written: &str) -> bool {
    let want = words(written);
    !want.is_empty() && words(read) == want
}

/// Whether `read` holds `written`'s words together, in order.
fn holds_words(read: &str, written: &str) -> bool {
    let want = words(written);
    let have = words(read);
    !want.is_empty() && have.windows(want.len()).any(|run| run == want.as_slice())
}

/// Whether a read holds anything but whitespace.
pub fn has_text(read: &str) -> bool {
    !trim_whitespaces_and_newlines(read).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "Jobs for the weekend:\n\n1. Mend the garden gate.\n2. Post the letter.";

    /// A rich text field reads a pasted list back as its items, one line apart.
    #[test]
    fn a_list_read_back_as_list_items_landed() {
        let read = "Jobs for the weekend:\nMend the garden gate.\nPost the letter.";
        assert_eq!(judge(LIST, Some(read), None), DeliveryOutcome::Landed);
        let around = format!("Earlier words.\n{read}\n");
        assert_eq!(judge(LIST, None, Some(&around)), DeliveryOutcome::Landed);
    }

    /// Paragraphs read back one line apart, and a straight apostrophe made curly, landed.
    #[test]
    fn paragraphs_and_curly_apostrophes_landed() {
        let written = "Let's start.\n\n- Update the handoff.\n- Push it.";
        let read = "Let\u{2019}s start.\nUpdate the handoff.\nPush it.";
        assert_eq!(judge(written, None, Some(read)), DeliveryOutcome::Landed);
        assert_eq!(judge(written, Some(read), None), DeliveryOutcome::Landed);
    }

    /// Hindi words keep their vowel signs and viramas when compared.
    #[test]
    fn hindi_read_back_is_compared_by_whole_words() {
        let written = "माया,\n\nद सूप इज रेडी फॉर टेस्टिंग।";
        assert_eq!(
            judge(written, None, Some("माया,\nद सूप इज रेडी फॉर टेस्टिंग।")),
            DeliveryOutcome::Landed
        );
        assert_eq!(
            judge(written, None, Some("माया, द सूप इज रेड फॉर टेस्टिंग।")),
            DeliveryOutcome::Mismatched
        );
    }

    /// A field holding other words, or only some of them, did not take the paste.
    #[test]
    fn other_or_missing_words_are_a_mismatch() {
        let read = "Jobs for the weekend:\nMend the garden gate.";
        assert_eq!(judge(LIST, Some(read), None), DeliveryOutcome::Mismatched);
        assert_eq!(judge(LIST, None, Some(read)), DeliveryOutcome::Mismatched);
        assert_eq!(
            judge("Send it now.", None, Some("Something else entirely")),
            DeliveryOutcome::Mismatched
        );
    }

    /// Nothing contains the empty string, so blank text is never found.
    #[test]
    fn blank_text_is_not_found_in_the_whole_value() {
        assert_eq!(
            judge(" \n", None, Some("some text")),
            DeliveryOutcome::Mismatched
        );
    }
}
