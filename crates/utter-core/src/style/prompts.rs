//! Names each prompt in `prompts/` and fills its `{{placeholders}}` with a
//! plain replace. The texts are `crate::prompts`.

use crate::prompts as text;

/// Dictation cleanup rules and their addenda; `MEDIUM` is On's text.
pub mod cleanup {
    use super::text;
    use crate::unicode_text::has_prefix;

    /// The cleanup rules.
    pub const MEDIUM: &str = text::CLEANUP_MEDIUM;

    /// Appended for the Terminal & code group.
    pub const CODING: &str = text::CLEANUP_CODING;

    /// How `MEDIUM`'s punctuation line begins; left out where `CODING` says it
    /// its own way.
    pub const PUNCTUATION_LINE_START: &str = "- Fix punctuation";

    /// `MEDIUM` without the lines that start with any of `starts`.
    pub fn medium_leaving_out(starts: &[&str]) -> String {
        MEDIUM
            .split('\n')
            .filter(|line| !starts.iter().any(|start| has_prefix(line, start)))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// The speaker's own terms, appended to cleanup prompts.
pub mod vocabulary {
    use super::{fill, text};
    use crate::unicode_text::trim_whitespaces_and_newlines;

    /// The vocabulary block for `terms`, each trimmed; `None` when none is left.
    pub fn instruction<S: AsRef<str>>(terms: &[S]) -> Option<String> {
        let cleaned: Vec<&str> = terms
            .iter()
            .map(|t| trim_whitespaces_and_newlines(t.as_ref()))
            .filter(|t| !t.is_empty())
            .collect();
        if cleaned.is_empty() {
            return None;
        }
        Some(fill(text::VOCABULARY, "terms", &cleaned.join(", ")))
    }
}

/// Snippet placeholders have to survive cleanup untouched.
pub const SNIPPET_MARKER_NOTE: &str = text::SNIPPET_MARKER_NOTE;

/// Turns what is on screen into a sentence the cleanup prompt can use.
pub mod context {
    use super::text;

    /// The context prompt.
    pub const PROMPT: &str = text::CONTEXT;
}

/// A meeting's role, title, summary, merge, gist, tasks, notes and live question
/// prompts, and the Hinglish rules.
pub mod meeting {
    use super::{fill, text};

    /// Leads every meeting request's instructions.
    pub const ROLE: &str = text::MEETING_ROLE;

    /// Who the call was with and what about, six words at most, in English.
    pub const TITLE: &str = text::MEETING_TITLE;

    /// Follows the title task when its reply, `title`, was not a title of six words at most.
    pub fn title_again(title: &str) -> String {
        fill(text::MEETING_TITLE_AGAIN, "title", title)
    }

    /// The key points and action items, in the format the summary parser reads.
    pub const SUMMARY: &str = text::MEETING_SUMMARY;

    /// A long meeting's part summaries merged into one.
    pub const COMBINE: &str = text::MEETING_COMBINE;

    /// Follows the summary task of a meeting where one person gave a talk: the listeners'
    /// questions and their answers go in a Q&A section. Other meetings are never asked for one.
    pub const QUESTIONS: &str = text::MEETING_QUESTIONS;

    /// Follows the merge task of a meeting where one person gave a talk: the parts' Q&A
    /// sections join into one, last.
    pub const COMBINE_QUESTIONS: &str = text::MEETING_COMBINE_QUESTIONS;

    /// `task`, with `talk_rules` after it when the meeting was a talk.
    pub fn for_talk(task: &str, talk_rules: &str, talk: bool) -> String {
        if talk {
            format!("{task}\n{talk_rules}")
        } else {
            task.to_owned()
        }
    }

    /// Follows the summary task for part `part` of `parts` of a long meeting: the topic titles
    /// the parts before it were written up with, in order, and the one the last part ended on.
    pub fn earlier(part: usize, parts: usize, topics: &[String], last: &str) -> String {
        let list: Vec<String> = topics.iter().map(|t| format!("- {t}")).collect();
        let filled = fill(text::MEETING_EARLIER, "part", &part.to_string());
        let filled = fill(&filled, "parts", &parts.to_string());
        fill(&fill(&filled, "topics", &list.join("\n")), "last", last)
    }

    /// Asks for the numbered points of the topic titled `title` grouped into smaller subjects.
    pub fn split(title: &str) -> String {
        fill(text::MEETING_SPLIT, "title", title)
    }

    /// A gist written from a saved summary's title and points, for a meeting summarized
    /// before the summary wrote one.
    pub const GIST: &str = text::MEETING_GIST;

    /// A saved summary's action items from before they said apart who and by when, rewritten
    /// into `Who: task {when}`.
    pub const TASKS: &str = text::MEETING_TASKS;

    /// One typed note written out from what was said around it.
    pub const NOTES: &str = text::MEETING_NOTES;

    /// A question asked while the meeting records, answered from its live lines so far.
    /// The question `question`, asked `now` into the call (as `12:40`).
    pub fn ask(question: &str, now: &str) -> String {
        fill(&fill(text::MEETING_ASK, "now", now), "question", question)
    }

    /// Follows the title, summary, merge and notes tasks of a meeting with Devanagari in it.
    pub const HINGLISH: &str = text::MEETING_HINGLISH;

    /// A meeting's turns in Devanagari rewritten in Roman letters.
    pub const ROMAN: &str = text::MEETING_ROMAN;

    /// `task`, with [`HINGLISH`] after it when `hindi`.
    pub fn task(task: &str, hindi: bool) -> String {
        if hindi {
            format!("{task}\n\n{HINGLISH}")
        } else {
            task.to_owned()
        }
    }

    /// The user message: `text`, fenced.
    pub fn user_message(transcript: &str) -> String {
        fill(text::MEETING_USER_MESSAGE, "text", transcript)
    }
}

/// `template` with each `{{key}}` replaced by `value`.
fn fill(template: &str, key: &str, value: &str) -> String {
    template.replace(&format!("{{{{{key}}}}}"), value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_segmentation::UnicodeSegmentation;

    /// The line a coding app's rules leave out is there once, so leaving it out is never a
    /// silent no-op.
    #[test]
    fn left_out_line_exists() {
        let start = cleanup::PUNCTUATION_LINE_START;
        let count = cleanup::MEDIUM
            .split('\n')
            .filter(|l| l.starts_with(start))
            .count();
        assert_eq!(count, 1, "{start}");
        assert_eq!(cleanup::medium_leaving_out(&[]), cleanup::MEDIUM);
    }

    /// The vocabulary block forbids swapping a term for a similar-sounding word
    /// and does not license the terms "when relevant".
    #[test]
    fn vocabulary_wording() {
        let block = text::VOCABULARY.to_lowercase();
        assert!(block.contains("never substitute"));
        assert!(block.contains("merely sounds similar"));
        assert!(block.contains("leave it exactly as it is"));
        assert!(!block.contains("high-priority"));
        assert!(!block.contains("when relevant"));
    }

    /// The cleanup prompt keeps its no-markdown and no-bullets rules.
    #[test]
    fn cleanup_keeps_its_rules() {
        assert!(cleanup::MEDIUM.contains("- No markdown."));
        assert!(cleanup::MEDIUM.contains("Do not turn prose into bullets"));
    }

    /// The meeting prompts stay the meeting's own.
    #[test]
    fn meeting_prompts() {
        assert!(meeting::TITLE.contains("in English"));
        assert!(meeting::SUMMARY.contains("Write in English"));
        assert!(meeting::COMBINE.contains("Write in English"));
        for heading in [
            "HEADLINE:\n",
            "TOPICS:\n",
            "DECISIONS:\n",
            "ACTION ITEMS:\n",
        ] {
            assert!(meeting::SUMMARY.contains(heading), "{heading}");
        }
        assert!(meeting::SUMMARY.contains("\n## a short title"));
        // Who does a task, one way: `Who: task` (summary::owner_first).
        assert!(meeting::SUMMARY.contains("after the \"- \""));
        assert!(meeting::SUMMARY.contains("\"- You: \", \"- Speaker 2: \" or their name"));
        // A merge reads and writes the headline, topics and decisions, never action items.
        assert!(
            meeting::COMBINE.contains("TOPICS:\n") && !meeting::COMBINE.contains("ACTION ITEMS")
        );
        // Each item cites the lines it comes from, and a merge keeps them.
        assert!(meeting::SUMMARY.contains("\"- Asha: Send the file [12:30]\""));
        assert!(meeting::COMBINE.contains("the times of all it joins"));
        assert!(meeting::ROLE.graphemes(true).count() < 400);
        assert!(meeting::NOTES.contains("exactly as typed"));
        assert!(meeting::NOTES.contains("exactly as the note spells it"));
        assert!(meeting::NOTES.graphemes(true).count() < 600);
        assert_eq!(
            meeting::user_message("hello"),
            "<<<TRANSCRIPT\nhello\nTRANSCRIPT"
        );
    }

    /// A title says who the call was with and what about, so meetings can be told apart in the
    /// list, and never ends in a filler word; the gist adds who took part and how it ended,
    /// never the subject again.
    #[test]
    fn titles_and_gists_tell_meetings_apart() {
        assert!(meeting::TITLE.contains("\"Acme Bank: car insurance renewal\""));
        assert!(meeting::TITLE.contains("never a name or organisation the text does not give"));
        assert!(meeting::TITLE.contains("Never use the words Discussion, Meeting, Summary"));
        assert!(meeting::TITLE.contains("Six words at most"));
        for gist in [meeting::SUMMARY, meeting::COMBINE, meeting::GIST] {
            assert!(gist.contains("who took part and how it ended"), "{gist}");
            assert!(
                gist.contains("never as \"Speaker 1\" and never as You"),
                "{gist}"
            );
        }
        for gist in [meeting::SUMMARY, meeting::COMBINE] {
            assert!(
                gist.contains("Never restate what the meeting was about"),
                "{gist}"
            );
        }
        assert!(meeting::GIST.contains("Never repeat the title"));
    }

    #[test]
    fn a_value_is_inserted_verbatim() {
        assert_eq!(
            meeting::user_message("a {{text}} $1 \\n"),
            "<<<TRANSCRIPT\na {{text}} $1 \\n\nTRANSCRIPT"
        );
    }
}
