//! The live partial transcript while the person speaks, kept from shrinking so the preview does
//! not flicker back to shorter text.

use crate::unicode_text::{canonically_equal, has_prefix, trim_whitespaces_and_newlines};

/// A live partial transcript kept stable as it grows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StableTranscript {
    text: String,
}

impl StableTranscript {
    /// The text shown.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Merges an incoming partial; true when the shown text changed. A partial that is a prefix
    /// of the text shown is ignored.
    pub fn update(&mut self, incoming: &str) -> bool {
        let next = trim_whitespaces_and_newlines(incoming);
        if canonically_equal(next, &self.text) {
            return false;
        }
        if !next.is_empty() && !self.text.is_empty() && has_prefix(&self.text, next) {
            return false;
        }
        next.clone_into(&mut self.text);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_growing_partial_is_shown() {
        let mut stable = StableTranscript::default();
        assert!(!stable.update("  "));
        assert!(stable.update(" hello "));
        assert_eq!(stable.text(), "hello");
        assert!(stable.update("hello there"));
        assert_eq!(stable.text(), "hello there");
        assert!(!stable.update("hello there\n"));
    }

    #[test]
    fn shown_text_never_shrinks_to_a_prefix() {
        let mut stable = StableTranscript::default();
        stable.update("hello there");
        assert!(!stable.update("hello"));
        assert_eq!(stable.text(), "hello there");
    }

    #[test]
    fn a_revised_partial_replaces_the_text() {
        let mut stable = StableTranscript::default();
        stable.update("I saw the see");
        assert!(stable.update("I saw the sea"));
        assert_eq!(stable.text(), "I saw the sea");
    }

    #[test]
    fn an_empty_partial_clears_it() {
        let mut stable = StableTranscript::default();
        stable.update("hello");
        assert!(stable.update(""));
        assert_eq!(stable.text(), "");
    }

    #[test]
    fn canonically_equal_text_is_unchanged() {
        let mut stable = StableTranscript::default();
        stable.update("caf\u{e9}");
        assert!(!stable.update("cafe\u{301}"));
    }
}
