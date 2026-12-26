//! The live transcript shown while a meeting records: finished lines so far and the words each
//! side is saying now. Lines and line ends come from the streaming speech model.

use serde::{Deserialize, Serialize};

use super::capture_rules::CallSide;
use super::stage::format_timestamp;
use crate::unicode_text::trim_whitespaces_and_newlines;

/// One finished live line, as the record's `liveTurns` keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveCallTurn {
    pub id: u32,
    pub side: CallSide,
    pub text: String,
    /// Seconds into its side's half.
    pub at: f64,
    /// Who the call window showed saying a far-side line ([`super::live_names`]); for the live
    /// view only, so not kept in `liveTurns`: the saved transcript is named after the call.
    #[serde(skip)]
    pub name: Option<String>,
}

/// The live lines so far, in the order they were said, and the words each side is saying now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveTranscript {
    pub turns: Vec<LiveCallTurn>,
    pub you_saying: Option<String>,
    pub them_saying: Option<String>,
    next_id: u32,
}

impl LiveTranscript {
    /// Adds a finished line said at `at`, after every line said at or before it, and clears the
    /// side's words in progress. A blank line is dropped.
    pub fn commit(&mut self, side: CallSide, text: &str, at: f64) {
        self.commit_named(side, None, text, at);
    }

    /// [`Self::commit`], the line said by `name`.
    pub fn commit_named(&mut self, side: CallSide, name: Option<String>, text: &str, at: f64) {
        *self.saying_mut(side) = None;
        let text = trim_whitespaces_and_newlines(text);
        if text.is_empty() {
            return;
        }
        let index = self
            .turns
            .iter()
            .rposition(|turn| turn.at <= at)
            .map_or(0, |i| i + 1);
        self.turns.insert(
            index,
            LiveCallTurn {
                id: self.next_id,
                side,
                text: text.to_owned(),
                at,
                name,
            },
        );
        self.next_id += 1;
    }

    /// Sets the words `side` is saying now; blank text clears them.
    pub fn set_saying(&mut self, side: CallSide, text: &str) {
        let text = trim_whitespaces_and_newlines(text);
        *self.saying_mut(side) = (!text.is_empty()).then(|| text.to_owned());
    }

    pub fn saying(&self, side: CallSide) -> Option<&str> {
        match side {
            CallSide::You => self.you_saying.as_deref(),
            CallSide::Them => self.them_saying.as_deref(),
        }
    }

    fn saying_mut(&mut self, side: CallSide) -> &mut Option<String> {
        match side {
            CallSide::You => &mut self.you_saying,
            CallSide::Them => &mut self.them_saying,
        }
    }

    /// The finished lines as `[mm:ss] You: text`.
    pub fn text(&self) -> String {
        render(&self.turns)
    }
}

/// Saved live lines as `[mm:ss] You: text`, by time, in order of arrival at the same time.
pub fn render(turns: &[LiveCallTurn]) -> String {
    let mut sorted: Vec<&LiveCallTurn> = turns.iter().collect();
    sorted.sort_by(|a, b| a.at.total_cmp(&b.at));
    sorted
        .iter()
        .map(|t| {
            format!(
                "[{}] {}: {}",
                format_timestamp(t.at),
                t.side.label(),
                t.text
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_clears_its_sides_words_so_far() {
        let mut t = LiveTranscript::default();
        t.set_saying(CallSide::You, "hello th");
        t.set_saying(CallSide::Them, "hi");
        t.commit(CallSide::You, "hello there", 3.0);
        assert_eq!(t.saying(CallSide::You), None);
        assert_eq!(t.saying(CallSide::Them), Some("hi"));
        t.commit(CallSide::Them, "hi back", 5.0);
        assert_eq!(t.turns.iter().map(|t| t.id).collect::<Vec<_>>(), vec![0, 1]);
        assert_eq!(t.saying(CallSide::Them), None);
        t.set_saying(CallSide::Them, "  ");
        t.commit(CallSide::Them, "   ", 1.0);
        assert_eq!(t.turns.len(), 2);
        assert_eq!(t.saying(CallSide::Them), None);
    }

    #[test]
    fn lines_are_in_the_order_they_were_said() {
        let mut t = LiveTranscript::default();
        t.commit(CallSide::You, "Sure.", 7.0);
        t.commit(CallSide::Them, "So the plan for next week is this.", 5.0);
        t.commit(CallSide::You, "And one more.", 7.0);
        assert_eq!(
            t.turns.iter().map(|t| t.at).collect::<Vec<_>>(),
            vec![5.0, 7.0, 7.0]
        );
        assert_eq!(
            t.turns.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![1, 0, 2]
        );
        assert_eq!(
            t.text(),
            "[00:05] Them: So the plan for next week is this.\n[00:07] You: Sure.\n[00:07] You: And one more."
        );
        let saved = vec![
            LiveCallTurn {
                id: 0,
                side: CallSide::You,
                text: "Late.".into(),
                at: 9.0,
                name: None,
            },
            LiveCallTurn {
                id: 1,
                side: CallSide::Them,
                text: "Early.".into(),
                at: 3.0,
                name: None,
            },
            LiveCallTurn {
                id: 2,
                side: CallSide::You,
                text: "Also late.".into(),
                at: 9.0,
                name: None,
            },
        ];
        assert_eq!(
            render(&saved),
            "[00:03] Them: Early.\n[00:09] You: Late.\n[00:09] You: Also late."
        );
        assert_eq!(
            serde_json::to_value(&saved[1]).unwrap_or_default(),
            serde_json::json!({"id": 1, "side": "them", "text": "Early.", "at": 3.0})
        );
    }
}
