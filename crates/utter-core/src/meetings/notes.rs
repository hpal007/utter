//! The person's meeting notes: lines timed when first typed, the excerpt of the call each note
//! is filled in from, and the check on the model's filled-in note.

use super::stage::format_timestamp;
use crate::unicode_text::{
    canonically_equal, character_count, has_prefix, is_newline, is_whitespace, trim_whitespaces,
    trim_whitespaces_and_newlines,
};
use unicode_segmentation::UnicodeSegmentation;

/// One line of the notes: its text, seconds into the call it was first typed (`None` when typed
/// after the call), and the sentence the model filled it in as.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct NoteLine {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filled: Option<String>,
}

/// The marks a typed list line starts with.
const LIST_MARKS: [&str; 3] = ["-", "*", "•"];

/// Most words a filled-in note may have.
pub const MAX_FILLED_WORDS: usize = 60;

/// Whether `character`, a whole cluster, is a list mark, compared canonically.
fn is_list_mark(character: &str) -> bool {
    LIST_MARKS
        .iter()
        .any(|mark| canonically_equal(character, mark))
}

/// `text` after its first cluster.
fn after_first(text: &str) -> &str {
    text.graphemes(true)
        .next()
        .map_or(text, |first| &text[first.len()..])
}

/// The notes' non-blank lines, trimmed, without a leading list mark.
pub fn lines(notes: &str) -> Vec<String> {
    notes
        .split(is_newline)
        .filter_map(|raw| {
            let mut line = trim_whitespaces(raw);
            while line.graphemes(true).next().is_some_and(is_list_mark) {
                line = after_first(line).trim_start_matches(' ');
            }
            let text = trim_whitespaces(line);
            (!text.is_empty()).then(|| text.to_owned())
        })
        .collect()
}

/// `notes` as timed lines. A line already in `previous` keeps its time and filled-in words; a
/// line being typed or edited, one of whose words is the start of the other, keeps the time of
/// the nearest line it grew from and loses its filled-in words; any other line is timed `now`.
pub fn timed(notes: &str, previous: &[NoteLine], now: Option<f64>) -> Vec<NoteLine> {
    let texts = lines(notes);
    let mut used = vec![false; previous.len()];
    let mut result: Vec<Option<NoteLine>> = vec![None; texts.len()];
    for (index, text) in texts.iter().enumerate() {
        if let Some(found) =
            (0..previous.len()).find(|&j| !used[j] && canonically_equal(&previous[j].text, text))
        {
            used[found] = true;
            result[index] = Some(previous[found].clone());
        }
    }
    for (index, text) in texts.iter().enumerate() {
        if result[index].is_some() {
            continue;
        }
        // The first of the nearest on a tie.
        let grown_from = (0..previous.len())
            .filter(|&j| {
                !used[j]
                    && (has_prefix(text, &previous[j].text) || has_prefix(&previous[j].text, text))
            })
            .min_by_key(|&j| j.abs_diff(index));
        let at = match grown_from {
            Some(j) => {
                used[j] = true;
                previous[j].at
            }
            None => now,
        };
        result[index] = Some(NoteLine {
            text: text.clone(),
            at,
            filled: None,
        });
    }
    result.into_iter().flatten().collect()
}

/// Seconds of the call before a note's time that its request carries.
pub const SECONDS_BEFORE: f64 = 120.0;
/// Seconds of the call after a note's time that its request carries.
pub const SECONDS_AFTER: f64 = 60.0;
/// Most characters of said lines one note's request carries.
pub const EXCERPT_LIMIT: usize = 3_000;

/// A line of the call: when it began and ended, who, and what they said.
#[derive(Debug, Clone, PartialEq)]
pub struct SaidLine {
    pub at: f64,
    pub end: f64,
    pub speaker: String,
    pub text: String,
}

impl SaidLine {
    /// Seconds from `at` to the line: none while it was being said.
    fn seconds_from(&self, at: f64) -> f64 {
        (self.at - at).max(at - self.end).max(0.0)
    }
}

/// The lines said from [`SECONDS_BEFORE`] ahead of `at` to [`SECONDS_AFTER`] past it, a line
/// counting while any of it was said then, as `[mm:ss] Name: words`, the farthest from `at`
/// left out until they fit [`EXCERPT_LIMIT`]; a line longer than that alone keeps the words
/// said about when the note was typed. Empty when nothing was said then.
pub fn excerpt(said: &[SaidLine], at: f64) -> String {
    let mut near: Vec<&SaidLine> = said
        .iter()
        .filter(|line| line.end >= at - SECONDS_BEFORE && line.at <= at + SECONDS_AFTER)
        .collect();
    let render = |lines: &[&SaidLine]| {
        lines
            .iter()
            .map(|line| {
                format!(
                    "[{}] {}: {}",
                    format_timestamp(line.at),
                    line.speaker,
                    words_near(line, at)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    while near.len() > 1 && character_count(&render(&near)) > EXCERPT_LIMIT {
        // The last of the farthest on a tie.
        let farthest = (0..near.len())
            .max_by(|&a, &b| {
                near[a]
                    .seconds_from(at)
                    .total_cmp(&near[b].seconds_from(at))
            })
            .unwrap_or_default();
        near.remove(farthest);
    }
    render(&near)
}

/// `line`'s words, or for one longer than [`EXCERPT_LIMIT`], that many of them about where it
/// was at `at`, its words taken as said evenly: two thirds before, one after.
fn words_near(line: &SaidLine, at: f64) -> &str {
    let count = character_count(&line.text);
    if count <= EXCERPT_LIMIT {
        return &line.text;
    }
    let span = (line.end - line.at).max(f64::EPSILON);
    let fraction = ((at - line.at) / span).clamp(0.0, 1.0);
    let middle = (fraction * count as f64) as usize;
    let first = middle
        .saturating_sub(EXCERPT_LIMIT * 2 / 3)
        .min(count - EXCERPT_LIMIT);
    let byte = |index: usize| {
        line.text
            .grapheme_indices(true)
            .nth(index)
            .map_or(line.text.len(), |(i, _)| i)
    };
    &line.text[byte(first)..byte(first + EXCERPT_LIMIT)]
}

/// One note's request text: the note, then what was said around it.
pub fn fill_request(note: &str, excerpt: &str) -> String {
    format!("Note: {note}\n\nSaid around it:\n{excerpt}")
}

/// The model's reply as a filled-in note, or `None` when it is not one: the first paragraph,
/// without a leading label, list mark or quotes, at most [`MAX_FILLED_WORDS`] words.
pub fn clean_filled(reply: &str) -> Option<String> {
    let paragraph = reply
        .split("\n\n")
        .map(trim_whitespaces_and_newlines)
        .find(|paragraph| !paragraph.is_empty())
        .unwrap_or_default();
    let mut text = paragraph.replace('\n', " ");
    for label in ["Note:", "note:", "Rewritten note:"] {
        if has_prefix(&text, label) {
            text = text[label.len()..].to_owned();
        }
    }
    let mut text = trim_whitespaces(&text);
    if text.graphemes(true).next().is_some_and(is_list_mark) {
        text = after_first(text);
    }
    let text = text.trim_matches(|c| matches!(c, '"' | '“' | '”') || is_whitespace(c));
    let words = text
        .graphemes(true)
        .collect::<Vec<_>>()
        .split(|&character| character == " ")
        .filter(|word| !word.is_empty())
        .count();
    (1..=MAX_FILLED_WORDS)
        .contains(&words)
        .then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_excerpt_is_the_lines_around_the_note() {
        let said: Vec<SaidLine> = (0..60)
            .map(|i| SaidLine {
                at: f64::from(i * 10),
                end: f64::from(i * 10 + 5),
                speaker: if i % 2 == 0 { "You" } else { "Priya" }.to_owned(),
                text: format!("line {i}"),
            })
            .collect();
        let near = excerpt(&said, 300.0);
        assert!(
            near.starts_with("[03:00] You: line 18"),
            "starts two minutes before"
        );
        assert!(
            near.ends_with("[06:00] You: line 36"),
            "ends a minute after"
        );
        assert!(excerpt(&said, 5_000.0).is_empty(), "nothing said near it");
        let long: Vec<SaidLine> = (0..40)
            .map(|i| SaidLine {
                at: f64::from(i),
                end: f64::from(i),
                speaker: "You".to_owned(),
                text: "x".repeat(200),
            })
            .collect();
        let cut = excerpt(&long, 20.0);
        assert!(
            character_count(&cut) <= EXCERPT_LIMIT,
            "kept under the limit"
        );
        assert!(cut.contains("[00:20] You:"), "the line at the note stays");
    }

    /// A note typed three minutes into a five-minute turn gets that turn, and of a turn too
    /// long to send whole, the words said about then.
    #[test]
    fn a_long_turn_counts_while_it_is_said() {
        let turn = |text: String| SaidLine {
            at: 0.0,
            end: 300.0,
            speaker: "Priya".to_owned(),
            text,
        };
        let short = [turn("the launch moves to friday".to_owned())];
        assert!(excerpt(&short, 180.0).contains("the launch moves to friday"));
        let words: String = (0..3_000).map(|i| format!("w{i} ")).collect();
        let long = excerpt(&[turn(words)], 150.0);
        assert!(character_count(&long) <= EXCERPT_LIMIT + 20);
        // Halfway through the turn, so the words about halfway through it.
        assert!(long.contains("w1500 "), "{}", &long[..80]);
        assert!(!long.contains("w10 "));
    }

    /// Every leading mark goes, with the spaces after it, whether or not a space follows.
    #[test]
    fn lines_drop_every_leading_mark() {
        assert_eq!(
            lines("- one\n-two\n* - • three\n\t*bold*\n  \n•"),
            ["one", "two", "three", "bold*"]
        );
    }

    /// An edited line takes the time of the nearest earlier line it grew from, not the first.
    #[test]
    fn an_edited_line_keeps_the_nearest_time() {
        let line = |text: &str, at| NoteLine {
            text: text.to_owned(),
            at: Some(at),
            filled: None,
        };
        let previous = [line("call", 1.0), line("other", 2.0), line("call", 3.0)];
        let timed = timed("x\ny\ncall back", &previous, Some(9.0));
        assert_eq!(timed[2].at, Some(3.0));
    }

    /// A blank line only splits on `\n\n`; the reply's spacing is kept; single quotes stay;
    /// "Rewritten note:" goes; 60 words pass.
    #[test]
    fn clean_filled_keeps_the_replys_own_spacing() {
        assert_eq!(
            clean_filled("Rewritten note:  \"Ship  it.\"\n \nMore").as_deref(),
            Some("Ship  it.\"   More")
        );
        assert_eq!(clean_filled("'quoted'").as_deref(), Some("'quoted'"));
        assert!(clean_filled(&"word ".repeat(60)).is_some());
        assert!(clean_filled(&"word ".repeat(61)).is_none());
    }
}
