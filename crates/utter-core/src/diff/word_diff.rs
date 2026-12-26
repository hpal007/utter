//! The word-level difference between two texts, as runs of equal, deleted and inserted words.

use super::token_alignment::{self, AlignmentStep};
use crate::unicode_text::{canonical_key, split_on_whitespace};

/// What a run of words is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Equal,
    Deleted,
    Inserted,
}

impl Kind {
    /// The kind's name in fixtures and the History diff view.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Equal => "equal",
            Kind::Deleted => "deleted",
            Kind::Inserted => "inserted",
        }
    }
}

/// A run of words of one kind, joined by single spaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub kind: Kind,
    pub text: String,
}

impl Segment {
    fn new(kind: Kind, text: String) -> Self {
        Segment { kind, text }
    }
}

/// Most tokens per side diffed word by word; past it the whole text counts as replaced, which
/// keeps the O(n²) table near 32 MB.
pub const TOKEN_LIMIT: usize = 2000;

/// The runs that turn `old` into `new`, word by word.
pub fn segments(old: &str, new: &str) -> Vec<Segment> {
    let (a, b) = (tokens(old), tokens(new));
    let (a_keys, b_keys): (Vec<String>, Vec<String>) = (
        a.iter().map(|t| canonical_key(t)).collect(),
        b.iter().map(|t| canonical_key(t)).collect(),
    );
    if a_keys == b_keys {
        return if a.is_empty() {
            Vec::new()
        } else {
            vec![Segment::new(Kind::Equal, a.join(" "))]
        };
    }
    if a.is_empty() {
        return vec![Segment::new(Kind::Inserted, b.join(" "))];
    }
    if b.is_empty() {
        return vec![Segment::new(Kind::Deleted, a.join(" "))];
    }
    if a.len() > TOKEN_LIMIT || b.len() > TOKEN_LIMIT {
        return vec![
            Segment::new(Kind::Deleted, a.join(" ")),
            Segment::new(Kind::Inserted, b.join(" ")),
        ];
    }

    let mut result: Vec<Segment> = Vec::new();
    let mut append = |kind: Kind, text: &str| match result.last_mut() {
        Some(last) if last.kind == kind => {
            last.text.push(' ');
            last.text.push_str(text);
        }
        _ => result.push(Segment::new(kind, text.to_owned())),
    };
    for step in token_alignment::steps(&a_keys, &b_keys, |p, q| p == q) {
        match step {
            AlignmentStep::Same(i, _) => append(Kind::Equal, a[i]),
            AlignmentStep::OnlyInFirst(i) => append(Kind::Deleted, a[i]),
            AlignmentStep::OnlyInSecond(j) => append(Kind::Inserted, b[j]),
        }
    }
    result
}

/// The whitespace-separated words of `text`.
fn tokens(text: &str) -> Vec<&str> {
    split_on_whitespace(text)
        .into_iter()
        .map(|(_, token)| token)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonically_equal_words_are_equal() {
        assert_eq!(
            segments("caf\u{e9} ok", "cafe\u{301} ok"),
            [Segment::new(Kind::Equal, "caf\u{e9} ok".to_owned())]
        );
    }

    #[test]
    fn past_the_token_limit_the_whole_text_is_replaced() {
        let old = vec!["a"; TOKEN_LIMIT + 1].join(" ");
        let new = format!("{old} b");
        let result = segments(&old, &new);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].kind, Kind::Deleted);
        assert_eq!(result[1], Segment::new(Kind::Inserted, new));
    }
}
