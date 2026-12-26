//! The spoken end-phrase that finishes a dictation hands-free: said last, it stops the recording,
//! is stripped from the words, and Return is pressed after the paste.

use crate::unicode_text::{
    canonically_equal, is_punctuation_or_symbol, is_whitespace_or_newline, lowercased,
    split_on_whitespace,
};

/// An end-phrase found at the tail of a transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    /// The transcript without the phrase.
    pub stripped: String,
}

/// Whether `phrase` is the last thing said in `transcript`: case-insensitive, edge punctuation
/// ignored, and its words may be joined ("sendit").
pub fn match_phrase(transcript: &str, phrase: &str) -> Option<Match> {
    let wanted = keys(phrase);
    if wanted.is_empty() {
        return None;
    }
    let spoken = tokens(transcript);
    if spoken.is_empty() {
        return None;
    }

    let joined = wanted.concat();
    // The phrase as spoken word by word, then as one run of letters, then as its words joined
    // into fewer tokens than the phrase has.
    for tail_count in (1..=wanted.len().min(spoken.len())).rev() {
        let tail = &spoken[spoken.len() - tail_count..];
        let word_by_word = tail.len() == wanted.len()
            && tail
                .iter()
                .zip(&wanted)
                .all(|(token, word)| canonically_equal(&token.key, word));
        let tail_joined: String = tail.iter().map(|token| token.key.as_str()).collect();
        if word_by_word || canonically_equal(&tail_joined, &joined) {
            return Some(Match {
                stripped: strip(transcript, tail[0].start),
            });
        }
    }
    None
}

/// The phrase's normalised words.
pub fn keys(phrase: &str) -> Vec<String> {
    tokens(phrase).into_iter().map(|token| token.key).collect()
}

/// One word of a transcript or phrase, normalised for comparing.
struct Token {
    key: String,
    /// Byte offset where the word starts in the source, before any edge punctuation.
    start: usize,
}

/// Words split at whitespace, each keyed by its text with edge punctuation and symbols trimmed,
/// lowercased; a word that trims to nothing is dropped.
fn tokens(text: &str) -> Vec<Token> {
    split_on_whitespace(text)
        .into_iter()
        .filter_map(|(start, word)| {
            let key = lowercased(word.trim_matches(is_punctuation_or_symbol));
            (!key.is_empty()).then_some(Token { key, start })
        })
        .collect()
}

/// The transcript cut at `cut`, trailing separators and whitespace dropped, so
/// "hello, send it." becomes "hello".
fn strip(text: &str, cut: usize) -> String {
    text[..cut]
        .trim_end_matches(|c| is_whitespace_or_newline(c) || matches!(c, ',' | ';' | ':' | '-'))
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stripped(transcript: &str) -> Option<String> {
        stripped_with(transcript, "send it")
    }

    fn stripped_with(transcript: &str, phrase: &str) -> Option<String> {
        match_phrase(transcript, phrase).map(|found| found.stripped)
    }

    fn some(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    #[test]
    fn phrase_at_the_tail_matches_and_is_stripped() {
        assert_eq!(stripped("see you at five send it"), some("see you at five"));
        assert_eq!(
            stripped("See you at five, Send It."),
            some("See you at five")
        );
        assert_eq!(stripped("Thanks! send it"), some("Thanks!"));
    }

    #[test]
    fn phrase_mid_sentence_is_not_a_command() {
        assert_eq!(stripped("please send it to Bob by five"), None);
        assert_eq!(stripped("send it"), some(""));
        assert_eq!(stripped("just send"), None);
    }

    #[test]
    fn joined_form_still_matches() {
        assert_eq!(stripped("on my way sendit"), some("on my way"));
        assert_eq!(stripped("on my way, Sendit!"), some("on my way"));
    }

    #[test]
    fn partial_words_do_not_match() {
        assert_eq!(stripped("I will resend it"), None);
        assert_eq!(stripped("sending it"), None);
    }

    #[test]
    fn custom_phrase() {
        assert_eq!(
            stripped_with("done for today, ship it", "ship it"),
            some("done for today")
        );
        assert_eq!(
            stripped_with("done for today go", "  Go "),
            some("done for today")
        );
        assert_eq!(stripped_with("done for today go", ""), None);
        assert_eq!(stripped_with("done for today go", "!!"), None);
    }

    #[test]
    fn trailing_separators_go_with_the_phrase() {
        assert_eq!(stripped("first line - send it"), some("first line"));
        assert_eq!(stripped("first line; send it"), some("first line"));
        assert_eq!(stripped("first line.\nsend it"), some("first line."));
    }

    #[test]
    fn keys_normalise() {
        assert_eq!(keys(" Send   It! "), ["send", "it"]);
        assert!(keys("").is_empty());
    }

    #[test]
    fn keys_compare_by_canonical_equivalence() {
        assert_eq!(
            stripped_with("on y va, allé", "alle\u{301}"),
            some("on y va")
        );
    }
}
