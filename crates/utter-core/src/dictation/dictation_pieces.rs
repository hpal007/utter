//! Where a live partial may be cut into pieces that cleanup runs on while the person is still
//! speaking, and how the cleaned pieces are joined. A piece ends only where the words end a
//! sentence.

use crate::unicode_text::{
    canonically_equal, has_prefix, is_letter, is_lowercase, is_number, is_uppercase, lowercased,
    split_on_whitespace, trim_whitespaces_and_newlines,
};
use unicode_segmentation::UnicodeSegmentation;

/// Words in a piece before it may close.
pub const MINIMUM_WORDS: usize = 12;

/// Marks that end a sentence; the last is the Devanagari danda.
const SENTENCE_ENDS: [&str; 4] = [".", "?", "!", "\u{0964}"];
/// Closing quotes and brackets skipped when looking for a word's sentence mark.
const CLOSING_QUOTES: [&str; 5] = ["\"", "'", "\u{201D}", "\u{2019}", ")"];

/// The pieces `words` closes, in order, from its start. A piece ends at a sentence mark once it
/// holds [`MINIMUM_WORDS`], and only when the next word has been decoded. A pause does not end
/// one: each half of a sentence cut mid-way would be cleaned without the other, and the join
/// would come out broken.
pub fn closed_pieces<S: AsRef<str>>(words: &[S]) -> Vec<Vec<String>> {
    let mut pieces = Vec::new();
    let mut start = 0;
    for index in 0..words.len().saturating_sub(1) {
        if index + 1 - start < MINIMUM_WORDS || !ends_sentence(words[index].as_ref()) {
            continue;
        }
        pieces.push(
            words[start..=index]
                .iter()
                .map(|w| w.as_ref().to_owned())
                .collect(),
        );
        start = index + 1;
    }
    pieces
}

/// The words of a transcript as they are compared and joined.
pub fn words(text: &str) -> Vec<String> {
    split_on_whitespace(text)
        .into_iter()
        .map(|(_, word)| word.to_owned())
        .collect()
}

/// One cleaned piece, with its first and last word as the model wrote them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub cleaned: String,
    pub first_spoken: Option<String>,
    pub last_spoken: Option<String>,
}

/// Cleaned pieces joined with a space. After a part whose last spoken word ends no sentence (a
/// stretch cleaned at key up before a piece found further on), where the next spoken word is
/// lowercase, the full stop is dropped and the next capital lowered;
/// "?" and "!" stay, and "I", its contractions and inner-capital words keep their capitals.
pub fn join(parts: &[Part]) -> String {
    let mut joined = String::new();
    let mut last_spoken: Option<&str> = None;
    for part in parts {
        let mut text = trim_whitespaces_and_newlines(&part.cleaned).to_owned();
        if text.is_empty() {
            continue;
        }
        let mid_sentence = last_spoken.is_some_and(|w| !ends_sentence(w));
        let spoken_lower = part
            .first_spoken
            .as_deref()
            .and_then(|w| w.graphemes(true).next())
            .is_some_and(is_lowercase);
        if !joined.is_empty() && mid_sentence && spoken_lower {
            if joined.ends_with('.') && !joined.ends_with("..") {
                joined.pop();
            }
            let last = joined
                .graphemes(true)
                .rev()
                .find(|c| !CLOSING_QUOTES.contains(c));
            let runs = last.is_some_and(|c| is_letter(c) || is_number(c))
                && text.split(' ').find(|w| !w.is_empty()).is_some_and(runs_on);
            if runs && let Some(first) = text.graphemes(true).next() {
                let rest = text[first.len()..].to_owned();
                text = lowercased(first) + &rest;
            }
        }
        if !joined.is_empty() {
            joined.push(' ');
        }
        joined.push_str(&text);
        last_spoken = part.last_spoken.as_deref();
    }
    joined
}

/// Whether `word` may lose its capital mid-sentence: not "I" or its contractions, and no
/// capital after its first letter.
pub fn runs_on(word: &str) -> bool {
    let Some(head) = word.graphemes(true).next() else {
        return false;
    };
    if !is_uppercase(head) {
        return false;
    }
    let letters: Vec<&str> = word.graphemes(true).filter(|c| is_letter(c)).collect();
    if letters == ["I"] || has_prefix(word, "I'") || has_prefix(word, "I\u{2019}") {
        return false;
    }
    letters.iter().skip(1).all(|c| !is_uppercase(c))
}

/// Whether `word` ends a sentence: its last character other than a closing quote is ".", "?",
/// "!" or the danda.
pub fn ends_sentence(word: &str) -> bool {
    word.graphemes(true)
        .rev()
        .find(|c| !CLOSING_QUOTES.contains(c))
        .is_some_and(|c| SENTENCE_ENDS.iter().any(|end| canonically_equal(c, end)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words_of(count: usize, last: &str) -> Vec<String> {
        let mut words = vec!["word".to_owned(); count - 1];
        words.push(last.to_owned());
        words
    }

    fn plain(count: usize) -> Vec<String> {
        words_of(count, "word")
    }

    #[test]
    fn capitals_that_stay() {
        assert!(runs_on("Hello"));
        assert!(!runs_on("I"));
        assert!(!runs_on("I'll"));
        assert!(!runs_on("I\u{2019}m"));
        assert!(!runs_on("HDFC"));
        assert!(!runs_on("McKinsey"));
        assert!(!runs_on("hello"));
        assert!(!runs_on(""));
    }

    #[test]
    fn sentence_marks_end_a_word() {
        assert!(ends_sentence("done?"), "a question mark ends a sentence");
        assert!(
            ends_sentence("it.\u{201D}"),
            "a mark inside closing quotes ends a sentence"
        );
        assert!(ends_sentence("हैं।"), "a danda ends a sentence");
        assert!(!ends_sentence("job,"), "a comma does not");
    }

    #[test]
    fn a_short_run_stays_open() {
        let spoken = [words_of(10, "done."), plain(5)].concat();
        assert!(closed_pieces(&spoken).is_empty());
    }

    #[test]
    fn a_sentence_end_closes_once_the_next_word_is_in() {
        let first = words_of(22, "done.");
        assert!(closed_pieces(&first).is_empty());
        let more = [first.clone(), vec!["And".to_owned()]].concat();
        assert_eq!(closed_pieces(&more), vec![first]);
    }

    /// Speech with no sentence mark stays one piece however long it runs, so no sentence is
    /// cleaned in two halves.
    #[test]
    fn unpunctuated_speech_never_closes() {
        assert!(closed_pieces(&plain(80)).is_empty());
    }

    /// A pause after "water in it" does not close a piece there; it closes at the sentence
    /// before.
    #[test]
    fn a_piece_closes_at_the_last_sentence_mark_not_mid_sentence() {
        let spoken = words(
            "The kettle is cold again today.  Somebody must have left it off, it seems.  So now \
             we all can boil the water in it if it",
        );
        let pieces = closed_pieces(&spoken);
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].last().map(String::as_str), Some("seems."));
    }

    #[test]
    fn pieces_follow_one_another() {
        let spoken = [words_of(21, "one."), words_of(21, "two."), plain(3)].concat();
        assert_eq!(
            closed_pieces(&spoken),
            vec![words_of(21, "one."), words_of(21, "two.")]
        );
    }

    fn part(cleaned: &str, first: &str, last: &str) -> Part {
        Part {
            cleaned: cleaned.to_owned(),
            first_spoken: Some(first.to_owned()),
            last_spoken: Some(last.to_owned()),
        }
    }

    #[test]
    fn joining_runs_on_where_a_pause_cut_a_sentence() {
        assert_eq!(
            join(&[
                part("It can start washing them all before I", "it", "I"),
                part("Turn off the tap.", "turn", "tap"),
            ]),
            "It can start washing them all before I turn off the tap."
        );
        assert_eq!(
            join(&[
                part("I have been reading on gardening.", "i", "gardening"),
                part("Deep gardening is good.", "deep", "good"),
            ]),
            "I have been reading on gardening deep gardening is good."
        );
        // Cut where Nemotron wrote a mark: cleanup's sentence stands.
        assert_eq!(
            join(&[
                part("Along the way.", "along", "way."),
                part("And that is all.", "and", "all"),
            ]),
            "Along the way. And that is all."
        );
        // A question stays a question; a capital Nemotron wrote stays.
        assert_eq!(
            join(&[
                part("Is it done?", "is", "done"),
                part("Yes it is.", "yes", "is")
            ]),
            "Is it done? Yes it is."
        );
        assert_eq!(
            join(&[
                part("I asked", "i", "asked"),
                part("Nemotron about it.", "Nemotron", "it")
            ]),
            "I asked Nemotron about it."
        );
        // "I", and words capitalised inside, keep their capitals.
        assert_eq!(
            join(&[
                part("Then.", "then", "then"),
                part("I went home.", "i", "home")
            ]),
            "Then I went home."
        );
        assert_eq!(
            join(&[
                part("Open the", "open", "the"),
                part("iPhone settings.", "iphone", "settings"),
            ]),
            "Open the iPhone settings."
        );
        assert_eq!(
            join(&[part("Ask", "ask", "ask"), part("NASA.", "nasa", "nasa")]),
            "Ask NASA."
        );
    }

    #[test]
    fn an_empty_cleaned_part_is_skipped() {
        assert_eq!(
            join(&[part("  ", "a", "b"), part("Hello.", "hello", "hello")]),
            "Hello."
        );
    }

    #[test]
    fn words_split_on_whitespace() {
        assert_eq!(words("  one two\nthree  "), ["one", "two", "three"]);
        assert!(words(" ").is_empty());
    }
}
