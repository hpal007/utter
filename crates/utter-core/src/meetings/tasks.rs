//! A meeting's tasks: each action item the summary wrote as its text, who does it, the day it is
//! due and whether it is done. The due day is worked out here from the words someone said and the
//! meeting's day, never guessed. Days are counted from 1970-01-01 in the computer's own time.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::grounding;
use super::summary::{self, MeetingPrompt, MeetingSummary};
use crate::style::prompts::meeting;
use crate::time::{civil_from_days, days_from_civil};
use crate::unicode_text::{lowercased, trim_whitespaces};

/// The reply budget of the action items rewritten from a saved summary.
pub const REWRITE_TOKENS: u32 = 512;

/// One action item: the task without who does it, who does it ("You", a name or "Speaker N";
/// `None` when no one in the call was named), the day it is due as `YYYY-MM-DD` (only when
/// someone said one), and whether it was ticked.
///
/// A meeting summarized before items had these parts saved each as one line of text, such as
/// "You: Send the deck"; it reads as that `text` with no owner and `plain`, and is written back
/// as the same line until it is ticked or rewritten ([`rewrite_prompt`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ActionItem {
    pub text: String,
    pub owner: Option<String>,
    pub due: Option<String>,
    pub done: bool,
    pub plain: bool,
}

/// An action item as the meeting file holds it.
#[derive(Serialize, Deserialize)]
struct SavedItem {
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    due: Option<String>,
    #[serde(default)]
    done: bool,
}

/// A test's item from `Who: task`, or the task alone.
#[cfg(test)]
impl From<&str> for ActionItem {
    fn from(line: &str) -> Self {
        let (owner, text) = match line.split_once(": ") {
            Some((who, task)) => (Some(who.to_owned()), task.to_owned()),
            None => (None, line.to_owned()),
        };
        Self {
            text,
            owner,
            ..Self::default()
        }
    }
}

/// An action item in a meeting file: a line of text from before items had parts, or the item.
#[derive(Deserialize)]
#[serde(untagged)]
enum Saved {
    Plain(String),
    Item(SavedItem),
}

impl Serialize for ActionItem {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.plain && !self.done {
            return serializer.serialize_str(&self.text);
        }
        SavedItem {
            text: self.text.clone(),
            owner: self.owner.clone(),
            due: self.due.clone(),
            done: self.done,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ActionItem {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match Saved::deserialize(deserializer)? {
            Saved::Plain(text) => Self {
                text,
                plain: true,
                ..Self::default()
            },
            Saved::Item(item) => Self {
                text: item.text,
                owner: item.owner,
                due: item.due,
                done: item.done,
                plain: false,
            },
        })
    }
}

impl ActionItem {
    /// The item as one line, `Who: task`, or the task alone with no owner.
    pub fn line(&self) -> String {
        match &self.owner {
            Some(owner) => format!("{owner}: {}", self.text),
            None => self.text.clone(),
        }
    }

    /// Whether it is yours and not done: what a meeting row's task count counts.
    pub fn open_for_you(&self) -> bool {
        !self.done && self.owner.as_deref() == Some("You")
    }
}

/// An action item as the summary writes it, `Meera: Send the sample data {by Friday} [12:40]`,
/// already with who does it first ([`summary::owner_first`]): who, as one of `speakers` spells
/// them (the transcript's names; You and Speaker N always read), the task, and the day the
/// words in braces name for a meeting on `day`; words that name no day stay in the task, as
/// "Send the deck (after the demo)". The times in square brackets are dropped.
pub fn read_item(item: &str, speakers: &[String], day: Option<i64>) -> ActionItem {
    let (rest, _) = grounding::cited(trim_whitespaces(item));
    let (rest, said) = without_said(&rest);
    let (owner, mut text) = summary::owner_and_task(&rest, speakers);
    let due = day.and_then(|day| due(&said, day)).map(date);
    if due.is_none() && !text.is_empty() && is_a_deadline(&said) {
        text = format!("{} ({said})", text.trim_end_matches('.'));
    }
    ActionItem {
        text,
        owner,
        due,
        done: false,
        plain: false,
    }
}

/// Whether `said` is words for a deadline, not the model's way of saying there was none.
fn is_a_deadline(said: &str) -> bool {
    let lowered = lowercased(said);
    let bare = lowered.trim_matches(|c: char| !c.is_alphanumeric());
    !bare.is_empty()
        && ![
            "none",
            "n/a",
            "na",
            "no",
            "not",
            "unknown",
            "unspecified",
            "deadline",
        ]
        .contains(&bare.split(' ').next().unwrap_or_default())
}

/// `item` without its last `{…}`, and the words inside it; `item` as it is with none.
pub fn without_said(item: &str) -> (String, String) {
    let Some(open) = item.rfind('{') else {
        return (item.to_owned(), String::new());
    };
    let Some(close) = item[open..].find('}').map(|at| open + at) else {
        return (item.to_owned(), String::new());
    };
    let said = trim_whitespaces(&item[open + 1..close]).to_owned();
    let before = item[..open].trim_end();
    let after = item[close + 1..].trim_start();
    let joined = if after.is_empty() || after.starts_with(['.', ',', '!', '?']) {
        format!("{before}{after}")
    } else {
        format!("{before} {after}")
    };
    (trim_whitespaces(&joined).to_owned(), said)
}

/// `fresh`, a meeting's new action items, with each that says the same as a ticked one of
/// `had` (same owner, same words but for case, spaces and a final full stop) ticked too, so
/// writing a meeting up again keeps what was done.
pub fn keep_done(had: &[ActionItem], fresh: Vec<ActionItem>) -> Vec<ActionItem> {
    fresh
        .into_iter()
        .map(|mut item| {
            item.done |= had.iter().any(|old| {
                old.done
                    && (old.owner == item.owner || old.owner.is_none())
                    && (same_text(&old.text, &item.text) || same_text(&old.text, &item.line()))
            });
            item
        })
        .collect()
}

/// Whether two tasks say the same, ignoring case, spaces and a final full stop.
fn same_text(a: &str, b: &str) -> bool {
    let squeezed = |text: &str| -> String {
        lowercased(text.trim_end().trim_end_matches('.'))
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect()
    };
    squeezed(a) == squeezed(b)
}

/// The request rewriting a saved summary's plain action items into who, task and the deadline
/// words: its `speakers` (You first), its key points and those items, never the transcript.
pub fn rewrite_prompt(speakers: &[String], summary: &MeetingSummary) -> MeetingPrompt {
    let mut lines = vec![format!("Speakers: {}", speakers.join(", ")), String::new()];
    lines.push("Summary:".to_owned());
    lines.extend(summary.all_points().map(|p| format!("- {p}")));
    lines.push(String::new());
    lines.push("Action items:".to_owned());
    lines.extend(
        summary
            .action_items
            .iter()
            .filter(|item| item.plain)
            .map(|item| format!("- {}", item.text)),
    );
    summary::prompt(meeting::TASKS, &lines.join("\n"), &[], REWRITE_TOKENS)
}

/// The plain items of `summary` replaced, in place, by the model's `reply` to
/// [`rewrite_prompt`], each read with `speakers` and the meeting's `day`; the others kept. `None`
/// when the reply has no item, or not as many as the plain items it rewrites, so nothing is lost.
pub fn rewritten(
    summary: &MeetingSummary,
    reply: &str,
    speakers: &[String],
    day: Option<i64>,
) -> Option<Vec<ActionItem>> {
    let lines = summary::action_lines(reply);
    let plain = summary.action_items.iter().filter(|i| i.plain).count();
    if lines.is_empty() || lines.len() != plain {
        return None;
    }
    let mut fresh = lines
        .iter()
        .map(|line| read_item(&summary::owner_first(line, speakers), speakers, day));
    summary
        .action_items
        .iter()
        .map(|item| {
            if item.plain {
                fresh.next()
            } else {
                Some(item.clone())
            }
        })
        .collect()
}

/// The day `local_seconds` (Unix seconds moved into the computer's own time) falls on.
pub fn day_of(local_seconds: i64) -> i64 {
    local_seconds.div_euclid(86_400)
}

/// A day as `2026-11-06`.
pub fn date(day: i64) -> String {
    let (year, month, of_month) = civil_from_days(day);
    format!("{year:04}-{month:02}-{of_month:02}")
}

/// The day a `YYYY-MM-DD` date names.
pub fn day_from_date(date: &str) -> Option<i64> {
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let of_month: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&of_month) {
        return None;
    }
    Some(days_from_civil(year, month, of_month))
}

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// The day of the week, 0 for Sunday.
fn weekday(day: i64) -> usize {
    // 1970-01-01 was a Thursday.
    (day + 4).rem_euclid(7) as usize
}

/// A `YYYY-MM-DD` date as `Fri 6 Nov`; the date as it is when it is not one.
pub fn shown_due(due: &str) -> String {
    let Some(day) = day_from_date(due) else {
        return due.to_owned();
    };
    let (_, month, of_month) = civil_from_days(day);
    format!(
        "{} {of_month} {}",
        WEEKDAYS[weekday(day)],
        MONTHS[month as usize - 1]
    )
}

/// How far past a date with a month may be and still be this year's, in days.
const PAST_DAYS: i64 = 30;

/// The day the deadline words `said` name, for a meeting on `day`; `None` for words these rules
/// do not read. Today and tomorrow; a weekday is the next one after the meeting's day ("next
/// Friday" the one after that); this week and the end of the week are its Friday, no day
/// once that is past; next week the next Monday; the end of the month its last day; a date with a month that date, next year
/// when it is past by more than 30 days; "the 15th" the next one; "in two weeks" that many days on.
/// A time of day beside a day is left out, and alone it is today's.
pub fn due(said: &str, day: i64) -> Option<i64> {
    let lowered = lowercased(said);
    let mut words: Vec<&str> = lowered
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    while let Some(first) = words.first() {
        if ["by", "before", "on", "till", "until", "due", "latest"].contains(first) {
            words.remove(0);
        } else {
            break;
        }
    }
    words.retain(|w| *w != "the");
    while matches!(words.last(), Some(&("latest" | "at"))) {
        words.pop();
    }
    let timed = without_time_of_day(&mut words, said.contains(':'));
    let weekday_now = weekday(day) as i64;
    let friday = day - (weekday_now + 6) % 7 + 4;
    let next_weekday = |wanted: usize| {
        let ahead = (wanted as i64 - weekday_now).rem_euclid(7);
        day + if ahead == 0 { 7 } else { ahead }
    };
    match words.as_slice() {
        ["today"] => return Some(day),
        [] | ["this"] if timed => return Some(day),
        ["tomorrow"] => return Some(day + 1),
        ["day", "after", "tomorrow"] => return Some(day + 2),
        ["in" | "within", count, unit] | [count, unit]
            if days_in(unit).is_some() && count_named(count).is_some() =>
        {
            return Some(day + count_named(count)? * days_in(unit)?);
        }
        ["end", "of", "next", "week"] => return Some(next_weekday(1) + 4),
        [one] if one.ends_with(|c: char| c.is_alphabetic()) && day_number(one).is_some() => {
            return next_of_month(day_number(one)?, day);
        }
        ["this", "week"] | ["end", "of", "week"] | ["end", "of", "this", "week"] => {
            return (friday >= day).then_some(friday);
        }
        ["next", "week"] => return Some(next_weekday(1)),
        ["end", "of", "month"] | ["end", "of", "this", "month"] | ["month", "end"] => {
            let (year, month, _) = civil_from_days(day);
            return Some(days_from_civil(year, month + 1, 1) - 1);
        }
        [one] | ["this" | "coming", one] if weekday_named(one).is_some() => {
            return weekday_named(one).map(next_weekday);
        }
        ["next", one] if weekday_named(one).is_some() => {
            return weekday_named(one).map(|w| next_weekday(w) + 7);
        }
        _ => {}
    }
    dated(&words, day)
}

/// Takes the time of day out of a deadline's `words` ("Friday evening", "EOD Friday", "today 5 pm");
/// whether there was one. `with_minutes` when the time was written as 5:30.
fn without_time_of_day(words: &mut Vec<&str>, with_minutes: bool) -> bool {
    let had = words.len();
    for phrase in [&["end", "of", "day"][..], &["first", "thing"]] {
        while let Some(at) = words.windows(phrase.len()).position(|w| w == phrase) {
            words.drain(at..at + phrase.len());
        }
    }
    let digits = |w: &str| !w.is_empty() && w.chars().all(|c| c.is_ascii_digit());
    while let Some(at) = words.iter().position(|w| {
        ["am", "pm"].iter().any(|half| {
            w.strip_suffix(half)
                .is_some_and(|n| n.is_empty() || digits(n))
        })
    }) {
        // "5 pm" and "5:30 pm" are two and three words here; "5pm" and "5:30pm" one and two.
        let figures = usize::from(words[at].len() == 2) + usize::from(with_minutes);
        let from = (0..figures).fold(at, |from, _| match from.checked_sub(1) {
            Some(before) if digits(words[before]) => before,
            _ => from,
        });
        words.drain(from..=at);
    }
    if words.last() == Some(&"at") {
        words.pop();
    }
    words.retain(|w| {
        ![
            "eod",
            "cob",
            "morning",
            "afternoon",
            "evening",
            "night",
            "tonight",
            "noon",
        ]
        .contains(w)
    });
    words.len() < had
}

/// How many days a unit said after a count is.
fn days_in(unit: &str) -> Option<i64> {
    match unit {
        "day" | "days" => Some(1),
        "week" | "weeks" => Some(7),
        _ => None,
    }
}

/// A count of days or weeks, in words up to ten or in figures.
fn count_named(word: &str) -> Option<i64> {
    const NAMES: [&str; 11] = [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    ];
    if ["a", "an"].contains(&word) {
        return Some(1);
    }
    let count = NAMES.iter().position(|name| *name == word);
    count
        .map(|n| n as i64)
        .or_else(|| word.parse().ok())
        .filter(|n| (1..=60).contains(n))
}

/// The first `of_month` on or after `day`, in a month that has one.
fn next_of_month(of_month: u32, day: i64) -> Option<i64> {
    let (year, month, _) = civil_from_days(day);
    (month..month + 3)
        .map(|m| (year + i64::from((m - 1) / 12), (m - 1) % 12 + 1))
        .map(|(year, month)| (month, days_from_civil(year, month, of_month)))
        .find(|(month, date)| *date >= day && civil_from_days(*date).1 == *month)
        .map(|(_, date)| date)
}

/// The weekday a word names, full or cut short ("fri", "tues"), 0 for Sunday.
fn weekday_named(word: &str) -> Option<usize> {
    const NAMES: [&str; 7] = [
        "sunday",
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
    ];
    NAMES
        .iter()
        .position(|name| word.len() >= 3 && name.starts_with(word))
}

/// The month a word names, full or cut short ("dec", "sept"), 1 for January.
fn month_named(word: &str) -> Option<u32> {
    const NAMES: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    NAMES
        .iter()
        .position(|name| word.len() >= 3 && name.starts_with(word))
        .map(|at| at as u32 + 1)
}

/// A day of the month written as a number, with or without "st", "nd", "rd" or "th".
fn day_number(word: &str) -> Option<u32> {
    let digits = ["st", "nd", "rd", "th"]
        .iter()
        .find_map(|end| word.strip_suffix(end))
        .unwrap_or(word);
    digits.parse().ok().filter(|n| (1..=31).contains(n))
}

/// A date with a month: "5 Dec", "5th of December", "Dec 5", with a year or without.
fn dated(words: &[&str], day: i64) -> Option<i64> {
    let words: Vec<&str> = words.iter().copied().filter(|w| *w != "of").collect();
    let (of_month, month, year) = match words.as_slice() {
        [a, b] | [a, b, _] if day_number(a).is_some() && month_named(b).is_some() => {
            (day_number(a)?, month_named(b)?, words.get(2))
        }
        [a, b] | [a, b, _] if month_named(a).is_some() && day_number(b).is_some() => {
            (day_number(b)?, month_named(a)?, words.get(2))
        }
        _ => return None,
    };
    if let Some(year) = year {
        let year: i64 = year.parse().ok().filter(|y| (2000..=2100).contains(y))?;
        return Some(days_from_civil(year, month, of_month));
    }
    let (this_year, _, _) = civil_from_days(day);
    let this = days_from_civil(this_year, month, of_month);
    Some(if this < day - PAST_DAYS {
        days_from_civil(this_year + 1, month, of_month)
    } else {
        this
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn speakers() -> Vec<String> {
        vec!["Meera Rao".to_owned(), "Asha".to_owned()]
    }

    /// Monday 2 Nov 2026.
    fn monday() -> i64 {
        days_from_civil(2026, 11, 2)
    }

    #[test]
    fn an_action_item_reads_as_owner_text_and_due() {
        assert_eq!(
            read_item(
                "Meera: Send the sample data {by Friday} [12:40, 14:02]",
                &speakers(),
                Some(monday())
            ),
            ActionItem {
                text: "Send the sample data".into(),
                owner: Some("Meera Rao".into()),
                due: Some("2026-11-06".into()),
                done: false,
                plain: false,
            }
        );
        let you = read_item("You: Book the room", &speakers(), Some(monday()));
        assert_eq!(
            (you.owner.as_deref(), you.text.as_str(), you.due),
            (Some("You"), "Book the room", None)
        );
        let other = read_item("Speaker 3: Build the pipeline {soon}", &[], Some(monday()));
        assert_eq!(
            (other.owner.as_deref(), other.text.as_str(), other.due),
            (Some("Speaker 3"), "Build the pipeline (soon)", None)
        );
        // The model's way of saying no deadline was named is no deadline.
        let none = read_item("You: Book the room {none}", &speakers(), Some(monday()));
        assert_eq!(none.text, "Book the room");
        // No one named, and words that name no day: no owner and no date, never a guess.
        let nobody = read_item("Share pricing after the demo", &speakers(), Some(monday()));
        assert_eq!((nobody.owner, nobody.due), (None, None));
        assert_eq!(nobody.text, "Share pricing after the demo");
        // Without the meeting's day no date is worked out.
        assert_eq!(read_item("You: Send it {tomorrow}", &[], None).due, None);
    }

    #[test]
    fn due_is_worked_out_from_the_words_said() {
        let friday = days_from_civil(2026, 11, 6);
        for (said, expected) in [
            ("today", Some("2026-11-02")),
            ("by tomorrow", Some("2026-11-03")),
            ("by Friday", Some("2026-11-06")),
            ("Fri", Some("2026-11-06")),
            ("Monday", Some("2026-11-09")),
            ("next Friday", Some("2026-11-13")),
            ("this week", Some("2026-11-06")),
            ("next week", Some("2026-11-09")),
            ("by the end of the week", Some("2026-11-06")),
            ("end of the month", Some("2026-11-30")),
            ("5 Dec", Some("2026-12-05")),
            ("by 5th December", Some("2026-12-05")),
            ("Dec 5", Some("2026-12-05")),
            ("on 3 Jan", Some("2027-01-03")),
            ("20 Oct", Some("2026-10-20")),
            ("by Friday evening", Some("2026-11-06")),
            ("EOD Friday", Some("2026-11-06")),
            ("Friday at the latest", Some("2026-11-06")),
            ("coming Friday", Some("2026-11-06")),
            ("Tuesday morning", Some("2026-11-03")),
            ("first thing tomorrow", Some("2026-11-03")),
            ("by end of day tomorrow", Some("2026-11-03")),
            ("day after tomorrow", Some("2026-11-04")),
            ("end of day", Some("2026-11-02")),
            ("tonight", Some("2026-11-02")),
            ("this evening", Some("2026-11-02")),
            ("by 5 pm today", Some("2026-11-02")),
            ("tomorrow at 5:30 pm", Some("2026-11-03")),
            ("5 Dec 5pm", Some("2026-12-05")),
            ("by 5 pm", Some("2026-11-02")),
            ("in two weeks", Some("2026-11-16")),
            ("within 3 days", Some("2026-11-05")),
            ("in a week", Some("2026-11-09")),
            ("end of next week", Some("2026-11-13")),
            ("by the 15th", Some("2026-11-15")),
            ("the 1st", Some("2026-12-01")),
            ("next month", None),
            ("in a couple of weeks", None),
            ("after the demo", None),
            ("soon", None),
            ("", None),
        ] {
            assert_eq!(due(said, monday()).map(date).as_deref(), expected, "{said}");
        }
        // A weekday said on that weekday is the next week's.
        assert_eq!(
            due("Friday", friday).map(date).as_deref(),
            Some("2026-11-13")
        );
        // On a Saturday, the week's Friday is past.
        assert_eq!(due("by the end of the week", friday + 1), None);
        assert_eq!(shown_due("2026-10-16"), "Fri 16 Oct");
    }

    /// A meeting file from before items had parts still reads, each line as a plain item, and
    /// is written back the same until an item is ticked.
    #[test]
    fn plain_items_from_old_files_still_read() {
        let old: MeetingSummary = serde_json::from_value(serde_json::json!({
            "points": ["One"],
            "actionItems": ["You: Send the deck", {"text": "Book it", "owner": "Asha", "due": "2026-11-06", "done": true}],
        }))
        .unwrap();
        assert_eq!(
            old.action_items[0],
            ActionItem {
                text: "You: Send the deck".into(),
                plain: true,
                ..ActionItem::default()
            }
        );
        assert_eq!(old.action_items[1].owner.as_deref(), Some("Asha"));
        assert!(old.action_items[1].done);
        let saved = serde_json::to_value(&old).unwrap();
        assert_eq!(saved["actionItems"][0], "You: Send the deck");
        assert_eq!(
            saved["actionItems"][1],
            serde_json::json!({"text": "Book it", "owner": "Asha", "due": "2026-11-06", "done": true})
        );
        let mut ticked = old;
        ticked.action_items[0].done = true;
        let saved = serde_json::to_value(&ticked).unwrap();
        assert_eq!(
            saved["actionItems"][0],
            serde_json::json!({"text": "You: Send the deck", "done": true})
        );
    }

    #[test]
    fn a_new_write_up_keeps_what_was_ticked() {
        let item = |owner: Option<&str>, text: &str, done: bool| ActionItem {
            text: text.into(),
            owner: owner.map(str::to_owned),
            done,
            ..ActionItem::default()
        };
        let had = [
            item(Some("You"), "Book the room.", true),
            item(Some("Asha"), "Send the deck", false),
            item(None, "Asha: Call the bank", true),
        ];
        let kept = keep_done(
            &had,
            vec![
                item(Some("You"), "book the  room", false),
                item(Some("Asha"), "Send the deck", false),
                item(Some("Asha"), "Call the bank", false),
                item(Some("Asha"), "Book the room", false),
            ],
        );
        assert_eq!(
            kept.iter().map(|i| i.done).collect::<Vec<_>>(),
            [true, false, true, false]
        );
    }

    /// The backfill's request carries the speakers, points and plain items, and its reply
    /// replaces the plain items in place; a reply missing an item changes nothing.
    #[test]
    fn plain_items_are_rewritten_from_the_saved_summary() {
        let summary: MeetingSummary = serde_json::from_value(serde_json::json!({
            "points": ["Asha shares the deck on Friday."],
            "actionItems": [
                "You to review the deck by Friday",
                {"text": "Book it", "owner": "Asha", "done": true},
                "Asha: Send the deck"
            ],
        }))
        .unwrap();
        let names = vec!["You".to_owned(), "Asha".to_owned()];
        let asked = rewrite_prompt(&names, &summary);
        assert!(asked.system.contains(meeting::TASKS));
        assert!(asked.user.contains("Speakers: You, Asha"));
        assert!(asked.user.contains("- Asha shares the deck on Friday."));
        assert!(
            asked
                .user
                .contains("- You to review the deck by Friday\n- Asha: Send the deck")
        );
        assert!(!asked.user.contains("Book it"));
        let reply = "ACTION ITEMS:\n- You: Review the deck {by Friday}\n- Asha: Send the deck";
        let items = rewritten(&summary, reply, &names, Some(monday())).unwrap();
        assert_eq!(
            items,
            [
                ActionItem {
                    due: Some("2026-11-06".into()),
                    .."You: Review the deck".into()
                },
                ActionItem {
                    done: true,
                    .."Asha: Book it".into()
                },
                "Asha: Send the deck".into(),
            ]
        );
        assert_eq!(
            rewritten(
                &summary,
                "ACTION ITEMS:\n- You: Review the deck",
                &names,
                None
            ),
            None
        );
        assert_eq!(rewritten(&summary, "Sure!", &names, None), None);
    }
}
