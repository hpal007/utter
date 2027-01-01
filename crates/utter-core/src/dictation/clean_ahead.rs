//! Bookkeeping for cleaning ahead: which pieces of a dictation are cleaned while it is still
//! spoken, and at key up which of them the final transcript still holds, so cleanup at key up
//! does not grow with the dictation's length. The caller does the cleaning; each piece carries
//! the caller's handle on its job.

use crate::dictation::dictation_pieces;
use crate::style::structured_output;
use crate::unicode_text::{canonically_equal, is_punctuation_character, lowercased};
use unicode_segmentation::UnicodeSegmentation;

/// Most pieces cleaned ahead in one dictation.
pub const MAX_PIECES: usize = 40;

/// A piece started, in the order spoken.
#[derive(Debug)]
pub struct Piece<J> {
    pub words: Vec<String>,
    pub job: J,
}

/// The pieces started so far in one dictation.
#[derive(Debug)]
pub struct Ledger<J> {
    pieces: Vec<Piece<J>>,
}

impl<J> Default for Ledger<J> {
    fn default() -> Self {
        Self { pieces: Vec::new() }
    }
}

/// What one offer changed.
#[derive(Debug)]
pub struct Offered<J> {
    /// Pieces the partial no longer begins with, or that ran into a list, to be cancelled.
    pub dropped: Vec<J>,
    /// Where the kept pieces end, in words.
    pub kept_words: usize,
    /// Pieces started by this offer.
    pub started: usize,
}

/// Part of the finished transcript: a piece cleaned while it was spoken, or words to clean now.
#[derive(Debug)]
pub enum Segment<J> {
    /// A piece cleaned ahead, found word for word in the transcript.
    Cleaned(Piece<J>),
    /// Words not covered by a piece, still to be cleaned.
    Words(Vec<String>),
}

/// The finished transcript as segments, and what was not used.
#[derive(Debug)]
pub struct Taken<J> {
    pub segments: Vec<Segment<J>>,
    /// Pieces not found in the transcript, to be cancelled, each with how many of its words
    /// differ where it was expected.
    pub missed: Vec<(J, usize)>,
    /// Pieces started in the dictation.
    pub started: usize,
    /// Pieces found in the transcript.
    pub found: usize,
    /// Where a spoken list starts, in words.
    pub list_from: Option<usize>,
}

impl<J> Ledger<J> {
    pub fn len(&self) -> usize {
        self.pieces.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pieces.is_empty()
    }

    /// Starts every piece the partial's `words` close beyond those already started, by calling
    /// `start` with each piece's words. A started piece the partial no longer begins with is
    /// dropped, with every piece after it; nothing from the start of a spoken list is cleaned
    /// ahead.
    pub fn offer(&mut self, words: &[String], mut start: impl FnMut(&[String]) -> J) -> Offered<J> {
        let limit = structured_output::enumeration_start(words).unwrap_or(words.len());
        let mut position = 0;
        let mut kept = 0;
        for piece in &self.pieces {
            let end = position + piece.words.len();
            if end > limit || !same_words(&words[position..end], &piece.words) {
                break;
            }
            position = end;
            kept += 1;
        }
        let dropped: Vec<J> = self.pieces.drain(kept..).map(|p| p.job).collect();
        // One word past the limit, so a piece may still close just before it.
        let upto = words.len().min(limit + 1);
        let mut started = 0;
        if position < upto {
            for closed in dictation_pieces::closed_pieces(&words[position..upto]) {
                if self.pieces.len() >= MAX_PIECES {
                    break;
                }
                let job = start(&closed);
                self.pieces.push(Piece { words: closed, job });
                started += 1;
            }
        }
        Offered {
            dropped,
            kept_words: position,
            started,
        }
    }

    /// The finished transcript's `words` as segments: each started piece found in it, in order,
    /// word for word, and the words around them. Words are compared without case or
    /// punctuation.
    pub fn take(self, words: &[String]) -> Taken<J> {
        let started = self.pieces.len();
        let limit = structured_output::enumeration_start(words).unwrap_or(words.len());
        let mut segments = Vec::new();
        let mut missed = Vec::new();
        let mut position = 0;
        let mut found = 0;
        for piece in self.pieces {
            let at =
                find(&piece.words, words, position).filter(|at| at + piece.words.len() <= limit);
            let Some(at) = at else {
                let end = words.len().min(position + piece.words.len());
                let differing = piece
                    .words
                    .iter()
                    .zip(&words[position..end])
                    .filter(|(a, b)| !same(a, b))
                    .count()
                    + piece.words.len()
                    - (end - position);
                missed.push((piece.job, differing));
                continue;
            };
            if at > position {
                segments.push(Segment::Words(words[position..at].to_vec()));
            }
            position = at + piece.words.len();
            segments.push(Segment::Cleaned(piece));
            found += 1;
        }
        if position < words.len() {
            segments.push(Segment::Words(words[position..].to_vec()));
        }
        Taken {
            segments,
            missed,
            started,
            found,
            list_from: (limit < words.len()).then_some(limit),
        }
    }

    /// Every started piece's job, for cancelling.
    pub fn cancel(self) -> Vec<J> {
        self.pieces.into_iter().map(|p| p.job).collect()
    }
}

/// Whether two runs of words are equal word for word, by canonical equivalence.
fn same_words(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| canonically_equal(x, y))
}

/// Where `needle` occurs in `words` from `start`, compared without case or punctuation.
fn find(needle: &[String], words: &[String], start: usize) -> Option<usize> {
    if needle.is_empty() || words.len() < start + needle.len() {
        return None;
    }
    (start..=words.len() - needle.len()).find(|&at| {
        words[at..at + needle.len()]
            .iter()
            .zip(needle)
            .all(|(a, b)| same(a, b))
    })
}

/// Whether two words are the same, ignoring case and punctuation.
fn same(a: &str, b: &str) -> bool {
    canonically_equal(a, b) || canonically_equal(&plain(a), &plain(b))
}

/// A word lowercased, without its punctuation.
pub(super) fn plain(word: &str) -> String {
    lowercased(word)
        .graphemes(true)
        .filter(|c| !is_punctuation_character(c))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        dictation_pieces::words(text)
    }

    /// `count` words numbered from `from`, the last ending a sentence.
    fn sentence(from: usize, count: usize) -> String {
        let mut text: Vec<String> = (from..from + count).map(|n| format!("w{n}")).collect();
        if let Some(last) = text.last_mut() {
            last.push('.');
        }
        text.join(" ")
    }

    fn offer(ledger: &mut Ledger<String>, text: &str) -> Offered<String> {
        ledger.offer(&words(text), |piece| piece.join(" "))
    }

    #[test]
    fn closed_pieces_start_once_and_in_order() {
        let mut ledger = Ledger::default();
        let one = sentence(0, 21);
        let two = sentence(21, 21);
        let offered = offer(&mut ledger, &format!("{one} {two}"));
        assert_eq!(offered.started, 1, "the second piece waits for a next word");
        let offered = offer(&mut ledger, &format!("{one} {two} and"));
        assert_eq!(offered.started, 1);
        assert!(offered.dropped.is_empty());
        assert_eq!(ledger.len(), 2);
        let again = offer(&mut ledger, &format!("{one} {two} and more"));
        assert_eq!(again.started, 0);
    }

    #[test]
    fn a_piece_the_partial_no_longer_begins_with_is_dropped_with_those_after_it() {
        let mut ledger = Ledger::default();
        let one = sentence(0, 21);
        let two = sentence(21, 21);
        offer(&mut ledger, &format!("{one} {two} next"));
        assert_eq!(ledger.len(), 2);
        let changed = one.replacen("w3", "changed", 1);
        let offered = offer(&mut ledger, &format!("{changed} {two} next"));
        assert_eq!(offered.dropped.len(), 2);
        assert_eq!(offered.kept_words, 0);
        // The changed partial's own pieces start again.
        assert_eq!(offered.started, 2);
    }

    #[test]
    fn nothing_from_the_start_of_a_list_is_cleaned_ahead() {
        let mut ledger = Ledger::default();
        let prose = sentence(0, 21);
        let list = "three things first one second two third three and more words follow";
        let offered = offer(
            &mut ledger,
            &format!("{prose} {list} {}", sentence(100, 25)),
        );
        assert_eq!(offered.started, 1, "only the prose before the list");
        assert_eq!(ledger.len(), 1);
    }

    #[test]
    fn pieces_are_found_without_case_or_punctuation_at_key_up() {
        let mut ledger = Ledger::default();
        let one = sentence(0, 21);
        offer(&mut ledger, &format!("{one} tail"));
        let final_text = format!("{} tail words", one.to_uppercase().replace('.', ","));
        let taken = ledger.take(&words(&final_text));
        assert_eq!((taken.started, taken.found), (1, 1));
        assert!(taken.missed.is_empty());
        assert!(matches!(&taken.segments[0], Segment::Cleaned(piece) if piece.words.len() == 21));
        assert!(matches!(&taken.segments[1], Segment::Words(w) if w == &["tail", "words"]));
    }

    #[test]
    fn a_piece_found_later_leaves_the_words_before_it_to_clean() {
        let mut ledger = Ledger::default();
        let one = sentence(0, 21);
        offer(&mut ledger, &format!("{one} tail"));
        let taken = ledger.take(&words(&format!("so {one} tail")));
        assert!(matches!(&taken.segments[0], Segment::Words(w) if w == &["so"]));
        assert!(matches!(&taken.segments[1], Segment::Cleaned(_)));
    }

    #[test]
    fn a_piece_missing_from_the_transcript_is_returned_to_cancel() {
        let mut ledger = Ledger::default();
        let one = sentence(0, 21);
        offer(&mut ledger, &format!("{one} tail"));
        let other = one.replacen("w2", "x", 1).replacen("w5", "y", 1);
        let taken = ledger.take(&words(&format!("{other} tail")));
        assert_eq!(taken.found, 0);
        assert_eq!(taken.missed.len(), 1);
        assert_eq!(taken.missed[0].1, 2, "two of its words differ");
        assert!(matches!(&taken.segments[..], [Segment::Words(w)] if w.len() == 22));
    }

    #[test]
    fn a_piece_running_into_a_list_at_key_up_is_not_used() {
        let mut ledger = Ledger::default();
        let one = sentence(0, 21).replacen("w10", "first", 1);
        offer(&mut ledger, &format!("{one} tail"));
        let taken = ledger.take(&words(&format!("{one} second item")));
        assert_eq!(taken.list_from, Some(10));
        assert_eq!(taken.found, 0);
        assert_eq!(taken.missed.len(), 1);
    }
}
