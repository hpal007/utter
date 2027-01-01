//! Holds a summary item to the transcript lines it cites: the model ends each key point and
//! action item with the times of the lines it comes from, as `[12:30]` or `[12:30, 14:02]`. An
//! item with a number said nowhere near those lines is left out, and an action item whose owner
//! said nothing near them, and is not named in them, goes to the one who said the cited lines.
//! The times are taken off before the item is shown.

use crate::numbers;
use std::collections::HashSet;

/// How far either side of a cited time a line counts as near it, in seconds: a request and the
/// "yes" that takes it on, a sum worked out over a few lines.
pub const NEAR_SECONDS: u32 = 30;

/// One `[mm:ss] Name: text` line of a rendered transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub at: u32,
    pub speaker: String,
    pub text: String,
}

/// The `[mm:ss] Name: text` lines of a rendered transcript (`transcript::render`); any other line
/// is left out.
pub fn lines(transcript: &str) -> Vec<Line> {
    transcript
        .lines()
        .filter_map(|line| {
            let (time, rest) = line.strip_prefix('[')?.split_once("] ")?;
            let (speaker, text) = rest.split_once(": ")?;
            Some(Line {
                at: seconds(time)?,
                speaker: speaker.trim().to_owned(),
                text: text.to_owned(),
            })
        })
        .collect()
}

/// `mm:ss` or `h:mm:ss` in seconds.
fn seconds(time: &str) -> Option<u32> {
    let parts: Vec<u32> = time
        .trim()
        .split(':')
        .map(|part| part.parse().ok())
        .collect::<Option<_>>()?;
    match parts.as_slice() {
        [m, s] if *s < 60 => m.checked_mul(60)?.checked_add(*s),
        [h, m, s] if *m < 60 && *s < 60 => h.checked_mul(3600)?.checked_add(m * 60 + s),
        _ => None,
    }
}

/// `item` without the times it ends with, and those times in seconds. Square brackets or
/// parentheses, before a full stop or after it ("… file [12:30, 14:02]."); an item that ends
/// with none is returned as it is, with no times.
pub fn cited(item: &str) -> (String, Vec<u32>) {
    let whole = item.trim_end();
    let trimmed = whole.trim_end_matches('.');
    let stop = &whole[trimmed.len()..];
    let close = match trimmed.chars().last() {
        Some(']') => '[',
        Some(')') => '(',
        _ => return (item.to_owned(), Vec::new()),
    };
    let Some(open) = trimmed.rfind(close) else {
        return (item.to_owned(), Vec::new());
    };
    let inside = &trimmed[open + 1..trimmed.len() - 1];
    let times: Option<Vec<u32>> = inside
        .split([',', ';'])
        .map(|time| seconds(time.trim().trim_start_matches("at ")))
        .collect();
    match times {
        Some(times) if !times.is_empty() => {
            let text = trimmed[..open].trim_end();
            let stop = if text.ends_with(['.', '!', '?']) {
                ""
            } else {
                stop
            };
            (format!("{text}{stop}"), times)
        }
        _ => (item.to_owned(), Vec::new()),
    }
}

/// The lines within [`NEAR_SECONDS`] of any of `times`, and the person's notes (a line with no
/// speaker); every line when there are no times.
pub fn near<'a>(all: &'a [Line], times: &[u32]) -> Vec<&'a Line> {
    all.iter()
        .filter(|line| {
            times.is_empty()
                || line.speaker.is_empty()
                || times.iter().any(|&at| line.at.abs_diff(at) <= NEAR_SECONDS)
        })
        .collect()
}

/// Whether every number in `item` is one said in `lines`, in figures or in words.
pub fn numbers_said(item: &str, lines: &[&Line]) -> bool {
    let wanted = numbers::figures(item);
    if wanted.is_empty() {
        return true;
    }
    let mut said = HashSet::new();
    for line in lines {
        said.extend(numbers::values(&line.text));
    }
    wanted.iter().all(|value| said.contains(value))
}

/// The task the summary prompt gives as its example ("- Asha: Send the file [12:30]"), which a
/// model sometimes writes back as a task of the meeting's own.
const PROMPT_EXAMPLE_TASK: &str = "send the file";

/// Whether the action item `item` (`Who: task` or the task alone) is the summary prompt's example
/// task copied back: it starts as the example does, and none of `lines` (the lines it cites, or
/// the whole transcript when it cites none) says "file" or "files" ("profile" does not count).
pub fn copied_from_prompt(item: &str, lines: &[&Line]) -> bool {
    let task = item.split_once(": ").map_or(item, |(_, task)| task);
    let speaks_of_a_file = |line: &&Line| {
        line.text
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| word.eq_ignore_ascii_case("file") || word.eq_ignore_ascii_case("files"))
    };
    task.trim().to_lowercase().starts_with(PROMPT_EXAMPLE_TASK)
        && !lines.iter().any(speaks_of_a_file)
}

/// `owner` as the cited `lines` bear it out: kept when they spoke near them or are named in them;
/// otherwise the one speaker of the lines said at the cited `times` themselves, or `None` when
/// those had more than one speaker, or none.
pub fn owner_said(owner: &str, near: &[&Line], times: &[u32]) -> Option<String> {
    let lowered = owner.to_lowercase();
    // Named by the whole name or the first: "Arjun will send it" names Arjun Rao.
    let first = lowered
        .split_once(' ')
        .map(|(first, _)| first)
        .filter(|first| *first != "speaker");
    let spoke = near.iter().any(|line| line.speaker == owner);
    let named = near
        .iter()
        .map(|line| line.text.to_lowercase())
        .any(|text| {
            text.contains(&lowered)
                || first.is_some_and(|first| {
                    text.split(|c: char| !c.is_alphanumeric())
                        .any(|word| word == first)
                })
        });
    if spoke || named {
        return Some(owner.to_owned());
    }
    let mut at: Vec<&str> = near
        .iter()
        // The person's notes ride along as a line with no speaker.
        .filter(|line| times.contains(&line.at) && !line.speaker.is_empty())
        .map(|line| line.speaker.as_str())
        .collect();
    at.dedup();
    match at.as_slice() {
        [one] => Some((*one).to_owned()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(at: u32, speaker: &str, text: &str) -> Line {
        Line {
            at,
            speaker: speaker.to_owned(),
            text: text.to_owned(),
        }
    }

    #[test]
    fn a_rendered_transcript_is_read_into_lines() {
        let read = lines("[00:05] You: hello\n[1:02:03] Speaker 2: बीस: yes\nnot a line");
        assert_eq!(
            read,
            vec![line(5, "You", "hello"), line(3723, "Speaker 2", "बीस: yes")]
        );
    }

    #[test]
    fn the_times_an_item_ends_with_are_taken_off() {
        assert_eq!(
            cited("You: Ask Claude for a faster way [40:18, 40:45]"),
            (
                "You: Ask Claude for a faster way".to_owned(),
                vec![2418, 2445]
            )
        );
        assert_eq!(
            cited("Rohan confirmed the structure [1:31, 1:41]."),
            ("Rohan confirmed the structure.".to_owned(), vec![91, 101])
        );
        assert_eq!(
            cited("The pilot starts Monday. (at 1:02:03)"),
            ("The pilot starts Monday.".to_owned(), vec![3723])
        );
        for plain in ["Fix it (Urgent)", "Ship [v2]", "No times"] {
            assert_eq!(cited(plain), (plain.to_owned(), Vec::new()));
        }
    }

    /// The lines say ten seconds a bead, 2,500 beads, 25,000 seconds, about 400 minutes; an
    /// item saying 640 minutes is not borne out.
    #[test]
    fn a_number_said_nowhere_near_is_not_borne_out() {
        let said = [
            line(
                2305,
                "Rohan",
                "Ten beads so दस बार ट्वेंटी फाइव हंड्रेड मनके गिनो, पच्चीस हज़ार बनेंगे और रफ्ली छः सौ",
            ),
            line(2315, "Rohan", "So that is four hundred roughly"),
            line(2318, "Rohan", "Right चार सौ"),
        ];
        let near: Vec<&Line> = said.iter().collect();
        assert!(numbers_said(
            "Stringing 2,500 beads takes 25,000 seconds",
            &near
        ));
        assert!(numbers_said("About 400 minutes, roughly 600", &near));
        assert!(numbers_said("Ten seconds a bead", &near));
        assert!(!numbers_said(
            "Stringing 25,000 beads could take 640 minutes",
            &near
        ));
    }

    /// "Check with Nani" given to Speaker 2, when You said it at 40:18 and 40:45, goes to You.
    #[test]
    fn an_owner_who_said_nothing_near_goes_to_who_said_it() {
        let said = [
            line(2418, "You", "एक बार नानी से पूछता हूँ"),
            line(2442, "Rohan", "पूछते हैं केक के बारे में"),
            line(2445, "You", "let me थोड़ा नानी से पूछता हूँ"),
            line(3000, "Speaker 2", "far away"),
        ];
        let times = [2418, 2445];
        let near = near(&said, &times);
        assert_eq!(owner_said("Speaker 2", &near, &times), Some("You".into()));
        assert_eq!(owner_said("Rohan", &near, &times), Some("Rohan".into()));
        assert_eq!(owner_said("You", &near, &times), Some("You".into()));
        let both = [2418, 2442];
        assert_eq!(owner_said("Speaker 2", &near, &both), None);
    }

    #[test]
    fn huge_times_do_not_overflow() {
        assert_eq!(seconds("99999999:30"), None);
    }

    #[test]
    fn an_owner_named_in_the_lines_is_kept() {
        let said = [line(10, "Speaker 2", "Rohan, can you share the deck?")];
        let near: Vec<&Line> = said.iter().collect();
        assert_eq!(owner_said("Rohan", &near, &[10]), Some("Rohan".into()));
    }
}
