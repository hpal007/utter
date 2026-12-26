//! Checks a cleanup model's reply must pass before it is delivered, and the sanitizing done
//! first.

use super::prompt_echo;
use crate::unicode_text::{
    character_count, is_letter, is_number, lowercased, trim_whitespaces_and_newlines,
};
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;
use unicode_segmentation::UnicodeSegmentation;

/// Words a reply may have beyond twice the input before it counts as runaway.
pub const RUNAWAY_WORD_ALLOWANCE: usize = 12;

/// Why a reply is not delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    /// Prompt scaffolding survived in the reply.
    PromptEcho,
    /// Far longer than what was said.
    RunawayOutput,
    /// The model answered or carried out the dictation instead of cleaning it.
    InstructionExecuted,
}

impl Rejection {
    /// The name logged and shown as the failure reason.
    pub fn as_str(self) -> &'static str {
        match self {
            Rejection::PromptEcho => "prompt_echo",
            Rejection::RunawayOutput => "runaway_output",
            Rejection::InstructionExecuted => "instruction_executed",
        }
    }
}

/// The reply trimmed, with a wrapping code fence removed, a pair of quotes around the whole
/// reply removed, and the sentinel `EMPTY` read as nothing.
pub fn sanitize(reply: &str) -> String {
    let mut result = prompt_echo::strip_fences(trim_whitespaces_and_newlines(reply));
    if result.is_empty() {
        return result;
    }
    if result.starts_with('"') && result.ends_with('"') && character_count(&result) > 1 {
        let inner = &result[1..result.len() - 1];
        if !inner.contains('"') {
            result = trim_whitespaces_and_newlines(inner).to_owned();
        }
    }
    if result == "EMPTY" {
        return String::new();
    }
    result
}

/// Why `output` must not be delivered for `source`, or `None` when it is sound.
pub fn rejection(output: &str, source: &str) -> Option<Rejection> {
    check(output, source, true)
}

/// [`rejection`] for a cloud reply: the runaway rule applies to on-device models only.
pub fn cloud_rejection(output: &str, source: &str) -> Option<Rejection> {
    check(output, source, false)
}

fn check(output: &str, source: &str, on_device: bool) -> Option<Rejection> {
    if prompt_echo::survives(output) {
        return Some(Rejection::PromptEcho);
    }
    if on_device && word_count(output) > word_count(source) * 2 + RUNAWAY_WORD_ALLOWANCE {
        return Some(Rejection::RunawayOutput);
    }
    if appears_to_have_executed_instruction(source, output) {
        return Some(Rejection::InstructionExecuted);
    }
    None
}

/// Counts runs of letters, numbers and apostrophes.
fn word_count(text: &str) -> usize {
    split_characters(text, |c| is_letter(c) || is_number(c) || c == "'").len()
}

const INSTRUCTION_MARKERS: [&str; 21] = [
    "ask",
    "answer",
    "compose",
    "create",
    "draft",
    "email",
    "generate",
    "make",
    "message",
    "prompt",
    "reply",
    "respond",
    "response",
    "summarize",
    "tell",
    "translate",
    "write",
    "claude",
    "chatgpt",
    "ai",
    "llm",
];

const STOP_WORDS: [&str; 58] = [
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "can", "could", "for", "from", "had",
    "has", "have", "he", "her", "him", "his", "i", "if", "in", "into", "is", "it", "its", "just",
    "me", "my", "of", "on", "or", "our", "please", "she", "so", "that", "the", "their", "them",
    "then", "there", "this", "to", "um", "uh", "was", "we", "were", "what", "when", "where", "who",
    "with", "would", "you", "your",
];

/// Words that begin a spoken correction ("five twenty, no, make it nine forty"): a marker
/// right after one, not at the start of the dictation, is part of the correction, not an
/// instruction to the model.
const CORRECTION_CUES: [&str; 7] = ["no", "actually", "sorry", "wait", "rather", "mean", "oops"];

/// Number words and the figures cleanup writes for them, so "nine forty" and "9:40" overlap.
pub(crate) const NUMBER_WORDS: [(&str, &str); 28] = [
    ("zero", "0"),
    ("one", "1"),
    ("two", "2"),
    ("three", "3"),
    ("four", "4"),
    ("five", "5"),
    ("six", "6"),
    ("seven", "7"),
    ("eight", "8"),
    ("nine", "9"),
    ("ten", "10"),
    ("eleven", "11"),
    ("twelve", "12"),
    ("thirteen", "13"),
    ("fourteen", "14"),
    ("fifteen", "15"),
    ("sixteen", "16"),
    ("seventeen", "17"),
    ("eighteen", "18"),
    ("nineteen", "19"),
    ("twenty", "20"),
    ("thirty", "30"),
    ("forty", "40"),
    ("fifty", "50"),
    ("sixty", "60"),
    ("seventy", "70"),
    ("eighty", "80"),
    ("ninety", "90"),
];

static ASSISTANT_PREAMBLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^\s*(sure|certainly|absolutely|here(?:'s| is)|i(?:'d| would) be happy to|i can)\b",
    )
    .expect("a valid pattern")
});

/// True when the reply looks like an answer to the dictation rather than the dictation cleaned.
fn appears_to_have_executed_instruction(raw: &str, cleaned: &str) -> bool {
    let raw_tokens = significant_tokens(raw);
    let cleaned_tokens = significant_tokens(cleaned);
    if raw_tokens.is_empty() || cleaned_tokens.is_empty() {
        return false;
    }
    let raw_markers = instruction_markers(raw);
    if raw_markers.is_empty() {
        return false;
    }
    let markers_kept = raw_markers.iter().any(|m| cleaned_tokens.contains(m));
    let overlap = raw_tokens.intersection(&cleaned_tokens).count();
    let overlap_ratio = overlap as f64 / raw_tokens.len().max(1) as f64;
    let preamble = ASSISTANT_PREAMBLE.is_match(cleaned) && !ASSISTANT_PREAMBLE.is_match(raw);
    preamble || (!markers_kept && overlap_ratio < 0.35)
}

/// The instruction markers in `raw`, except one right after a correction cue that does not open
/// the dictation: "no, make it nine forty" corrects what was said, and a model that resolves
/// it rightly drops "make".
fn instruction_markers(raw: &str) -> HashSet<String> {
    let words = lowercased_words(raw);
    words
        .iter()
        .enumerate()
        .filter(|(at, word)| {
            INSTRUCTION_MARKERS.contains(&word.as_str())
                && !(*at >= 2 && CORRECTION_CUES.contains(&words[at - 1].as_str()))
        })
        .map(|(_, word)| word.clone())
        .collect()
}

/// Lowercased words of two or more characters that are not stop words, split on anything that
/// is not a letter or a number, with number words written as figures.
fn significant_tokens(text: &str) -> HashSet<String> {
    lowercased_words(text)
        .into_iter()
        .map(|word| {
            NUMBER_WORDS
                .iter()
                .find(|(spoken, _)| *spoken == word)
                .map_or(word, |(_, figure)| (*figure).to_owned())
        })
        .filter(|t| character_count(t) > 1 && !STOP_WORDS.contains(&t.as_str()))
        .collect()
}

/// Lowercased runs of letters and numbers, in order.
fn lowercased_words(text: &str) -> Vec<String> {
    split_characters(&lowercased(text), |c| is_letter(c) || is_number(c))
}

/// The runs of characters (grapheme clusters) that `keep` accepts.
fn split_characters(text: &str, keep: impl Fn(&str) -> bool) -> Vec<String> {
    let mut runs = Vec::new();
    let mut run = String::new();
    for character in text.graphemes(true) {
        if keep(character) {
            run.push_str(character);
        } else if !run.is_empty() {
            runs.push(std::mem::take(&mut run));
        }
    }
    if !run.is_empty() {
        runs.push(run);
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizing_takes_quotes_and_the_sentinel() {
        assert_eq!(sanitize("  \"Hello there.\"  "), "Hello there.");
        assert_eq!(sanitize("EMPTY"), "");
        assert_eq!(sanitize("\""), "\"");
    }

    #[test]
    fn quotes_inside_the_reply_keep_the_outer_ones() {
        let reply = "\"I'm here,\" he said. \"Let's go.\"";
        assert_eq!(sanitize(reply), reply);
    }

    #[test]
    fn a_long_answer_is_runaway() {
        let source = "send it friday";
        assert_eq!(rejection("Send it Friday.", source), None);
        let long = "word ".repeat(19);
        assert_eq!(rejection(&long, source), Some(Rejection::RunawayOutput));
        assert_eq!(cloud_rejection(&long, source), None);
    }

    #[test]
    fn an_answer_to_the_dictation_is_caught() {
        let raw = "write an email to rahul about the launch";
        assert_eq!(
            rejection(
                "Sure, here is the email: Hi Rahul, the launch is on track.",
                raw
            ),
            Some(Rejection::InstructionExecuted)
        );
        assert_eq!(
            rejection("Write an email to Rahul about the launch.", raw),
            None
        );
    }

    /// A correction cleanup resolved, with "make" gone and the time in figures, is the dictation
    /// cleaned.
    #[test]
    fn a_resolved_correction_is_not_an_executed_instruction() {
        assert_eq!(
            rejection("Kek for 9:40.", "Kek for five twenty no make it nine forty"),
            None
        );
        assert_eq!(
            rejection(
                "Bake The Pi for 9:40.",
                "Bake The Pi for Five Twenty. No, Make It Nine Forty"
            ),
            None
        );
        assert_eq!(
            rejection("Send it to Priya.", "send it to rahul sorry write priya"),
            None
        );
    }

    /// A cue opening the dictation corrects nothing, so its marker still counts.
    #[test]
    fn an_instruction_after_an_opening_cue_is_still_caught() {
        let raw = "actually write an email to rahul about the launch";
        assert_eq!(
            rejection("Hi Rahul, the launch is on track. Best, Meera", raw),
            Some(Rejection::InstructionExecuted)
        );
        assert_eq!(
            rejection(
                "Sure, here is the email: Hi Rahul, the launch is on track.",
                raw
            ),
            Some(Rejection::InstructionExecuted)
        );
    }

    #[test]
    fn number_words_overlap_with_figures() {
        assert!(significant_tokens("nine forty").is_subset(&significant_tokens("9:40")));
    }

    #[test]
    fn hindi_counts_as_words() {
        assert_eq!(word_count("कल की मीटिंग कैंसिल"), 4);
    }
}
