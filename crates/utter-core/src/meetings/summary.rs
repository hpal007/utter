//! The meeting write-up: title, summary and action items, what each speaker did, and the notes
//! filled in, written by the meeting summary model. The caller sends the requests through `ask`.
//! Lengths are counted in grapheme clusters.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;

use super::grounding::{self, Line};
use super::naming::Invitee;
use super::notes::{self, NoteLine, SaidLine};
use super::stage::{MeetingModel, MeetingStage, MeetingStageRun, Outcome};
use super::tasks::{self, ActionItem};
use super::transcript::LabeledTurn;
use crate::models::helper_launch;
use crate::style::ScriptPolicy;
use crate::style::prompt_echo;
use crate::style::prompts::{meeting, vocabulary};
use crate::unicode_text::{
    character_count, is_letter, is_newline, is_number, lowercased, trim_whitespaces,
    trim_whitespaces_and_newlines,
};

/// A meeting's write-up: a headline with its outcome, the subjects it talked about each with
/// its points, what it decided, its action items (each its task, who does it, when it is due and
/// whether it is done), and its gist: who took part and how it ended in a few words, the line
/// under its title in the list of meetings. A summary written before summaries had topics has
/// its key points in `points` and no headline, topics or decisions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeetingSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headline: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub topics: Vec<SummaryTopic>,
    /// Key points under no topic: those of a summary written before summaries had topics.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<String>,
    #[serde(rename = "actionItems")]
    pub action_items: Vec<ActionItem>,
    /// `None` when the model wrote none that reads as one, and in a summary written before
    /// the summary wrote gists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gist: Option<String>,
}

/// One subject a meeting talked about: its title and what was said about it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SummaryTopic {
    pub title: String,
    pub points: Vec<String>,
}

impl MeetingSummary {
    /// Every key point: each topic's in order, then those under no topic.
    pub fn all_points(&self) -> impl Iterator<Item = &String> {
        self.topics
            .iter()
            .flat_map(|topic| topic.points.iter())
            .chain(self.points.iter())
    }

    /// Every line of the summary but its action items and gist, to rewrite one in place: the
    /// headline, each topic's title and points, the points under no topic and the decisions.
    pub fn lines_mut(&mut self) -> impl Iterator<Item = &mut String> {
        self.headline
            .iter_mut()
            .chain(
                self.topics
                    .iter_mut()
                    .flat_map(|topic| std::iter::once(&mut topic.title).chain(&mut topic.points)),
            )
            .chain(self.points.iter_mut())
            .chain(self.decisions.iter_mut())
    }

    /// The summary as plain text: the headline, `Summary:` with each topic under `## title`,
    /// `Decisions:` when it has any, and `Action items:`.
    pub fn text(&self) -> String {
        let mut lines = Vec::new();
        if let Some(headline) = &self.headline {
            lines.push(headline.clone());
            lines.push(String::new());
        }
        lines.push("Summary:".to_owned());
        for topic in &self.topics {
            lines.push(format!("## {}", topic.title));
            lines.extend(topic.points.iter().map(|p| format!("- {p}")));
        }
        lines.extend(self.points.iter().map(|p| format!("- {p}")));
        if !self.decisions.is_empty() {
            lines.push(String::new());
            lines.push("Decisions:".to_owned());
            lines.extend(self.decisions.iter().map(|d| format!("- {d}")));
        }
        lines.push(String::new());
        lines.push("Action items:".to_owned());
        if self.action_items.is_empty() {
            lines.push("- none".to_owned());
        } else {
            lines.extend(self.action_items.iter().map(|a| format!("- {}", a.line())));
        }
        lines.join("\n")
    }
}

/// A summary as the model's reply reads: its headline, topics, points under no topic and
/// decisions, its action items as lines (`Who: task`, with the deadline words in braces and the
/// times cited, until they are read into [`ActionItem`]s), and its gist.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SummaryReply {
    pub headline: Option<String>,
    pub topics: Vec<SummaryTopic>,
    pub points: Vec<String>,
    pub decisions: Vec<String>,
    pub action_items: Vec<String>,
    pub gist: Option<String>,
}

impl SummaryReply {
    /// Whether it says anything about the meeting: a point under a topic or under none.
    fn has_points(&self) -> bool {
        !self.points.is_empty() || self.topics.iter().any(|t| !t.points.is_empty())
    }
}

/// Why a write-up could not be made, in plain words.
#[derive(Debug, Clone, PartialEq)]
pub enum SummaryError {
    /// The reply was not in the asked-for format.
    Unreadable,
    /// The reply still carried the prompt's scaffolding.
    EchoedPrompt,
    /// The reply ran on far past what it was given.
    Runaway,
    /// The reply stopped at its length limit.
    CutOff,
    /// The provider at `place` asked for `retry_after` seconds before `model` is asked again.
    RateLimited {
        place: String,
        model: String,
        retry_after: f64,
    },
    /// Even the smallest part is more than the model named can hold.
    TooBigForModel(String),
    /// The request failed: the provider's or the connection's words.
    Failed(String),
}

impl std::fmt::Display for SummaryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreadable => f.write_str(
                "The model\u{2019}s reply was not a summary. Try again, or choose another summary model.",
            ),
            Self::EchoedPrompt => f.write_str(
                "The model answered with the prompt instead of a summary. Try again, or choose another summary model.",
            ),
            Self::Runaway => f.write_str(
                "The model\u{2019}s reply ran on far longer than the meeting. Try again, or choose another summary model.",
            ),
            Self::CutOff => f.write_str(
                "The model\u{2019}s reply was cut off at its length limit. Try again, or choose another summary model.",
            ),
            Self::RateLimited {
                place,
                model,
                retry_after,
            } => write!(
                f,
                "{place} is limiting {model} for now; try again in {} s.",
                // Whole seconds, truncated.
                retry_after.max(0.0) as u64
            ),
            Self::TooBigForModel(model) => write!(
                f,
                "Even a short part of this meeting is more than {model} can hold. Choose another \
                 summary model: `utter config set meeting_summary`."
            ),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for SummaryError {}

impl SummaryError {
    /// Whether the error is about one reply, so the same request cut smaller may still be
    /// answered; the others are about the model or the connection.
    pub fn is_about_the_reply(&self) -> bool {
        matches!(
            self,
            Self::Unreadable | Self::EchoedPrompt | Self::Runaway | Self::CutOff
        )
    }
}

/// Most characters one request carries; a longer meeting is summarized in parts, then combined.
pub const CHUNK_LIMIT: usize = 12_000;
/// The smallest part a meeting is cut into for a model with a small context.
pub const SMALLEST_CHUNK: usize = 500;
/// Reply budgets in tokens for a title, a summary and one filled-in note.
pub const TITLE_TOKENS: u32 = 48;
pub const SUMMARY_TOKENS: u32 = 3_000;
pub const NOTE_TOKENS: u32 = 128;
/// Most words a gist has, and the reply budget of a gist written from a saved summary.
pub const MAX_GIST_WORDS: usize = 8;
/// Most points one topic is shown with; a longer one is split into smaller subjects.
pub const MAX_TOPIC_POINTS: usize = 6;
/// The title of the section that holds a talk's questions, kept whole however long.
const QUESTIONS_TITLE: &str = "Q&A";
/// Reply budget for the titles and point numbers of one topic split.
const SPLIT_TOKENS: u32 = 200;
pub const GIST_TOKENS: u32 = 32;
/// A transcript shorter than this has nothing to summarize.
pub const MINIMUM_CHARACTERS: usize = 200;
/// Words a reply may have beyond twice its source's.
pub const RUNAWAY_WORD_ALLOWANCE: usize = 12;
/// Most characters of the summary, or of the transcript when there is none, the title request
/// carries, and the fewest characters of transcript that say what the meeting is about.
pub const TITLE_SOURCE_LIMIT: usize = 2_500;
pub const TITLE_MINIMUM_CHARACTERS: usize = 120;
/// The longest per-minute wait sat out, how many times one request is sent again, and the
/// seconds added to the provider's whole-second wait.
pub const LONGEST_RATE_LIMIT_WAIT: f64 = 60.0;
pub const RATE_LIMIT_RETRIES: usize = 3;
pub const RATE_LIMIT_MARGIN: f64 = 1.0;

/// The person's own notes first, then the transcript.
pub fn summary_source(transcript: &str, notes: Option<&str>) -> String {
    let notes = notes.map(trim_whitespaces_and_newlines).unwrap_or_default();
    let transcript = trim_whitespaces_and_newlines(transcript);
    if notes.is_empty() {
        return transcript.to_owned();
    }
    format!("My notes:\n{notes}\n\nTranscript:\n{transcript}")
}

/// `text` split at line ends into pieces of at most `limit` characters; a single line longer than
/// that is cut where it has to be.
pub fn chunks(text: &str, limit: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current = String::new();
    for line in text.split('\n') {
        let mut line: Vec<&str> = line.graphemes(true).collect();
        while line.len() > limit {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
            }
            chunks.push(line[..limit].concat());
            line.drain(..limit);
        }
        let line = line.concat();
        let joined = if current.is_empty() {
            line.clone()
        } else {
            format!("{current}\n{line}")
        };
        if character_count(&joined) > limit {
            chunks.push(std::mem::replace(&mut current, line));
        } else {
            current = joined;
        }
    }
    if !trim_whitespaces_and_newlines(&current).is_empty() {
        chunks.push(current);
    }
    chunks
}

/// The reply with fences stripped, or an error when it echoes the prompt or runs far past its
/// `source`.
pub fn checked_reply(reply: &str, source: &str) -> Result<String, SummaryError> {
    let answer = prompt_echo::strip_fences(trim_whitespaces_and_newlines(reply));
    if prompt_echo::survives(&answer) {
        return Err(SummaryError::EchoedPrompt);
    }
    if word_count(&answer) > word_count(source) * 2 + RUNAWAY_WORD_ALLOWANCE {
        return Err(SummaryError::Runaway);
    }
    Ok(answer)
}

/// Runs of letters, digits and apostrophes.
fn word_count(text: &str) -> usize {
    let mut count = 0;
    let mut inside = false;
    for character in text.graphemes(true) {
        let part = is_letter(character) || is_number(character) || character == "'";
        if part && !inside {
            count += 1;
        }
        inside = part;
    }
    count
}

/// The model's reply as a summary, or `None` when it gave no points. Headings are matched
/// loosely and bullets may be `-`, `*`, `•` or numbered; an action item may have no bullet when
/// it says who does it first, but no other unbulleted line is one (a closing fence, a sign-off).
/// Under `TOPICS:`, a line starting with `#`, or wholly in bold, starts a topic: its title, the
/// marks and a final colon taken off; points before the first title are under no topic, and a
/// topic with no points is left out. The headline is the lines under `HEADLINE:` (or after it on
/// its line) joined by spaces. "none", alone, doubly bulleted ("- - none"), with a colon
/// ("- none:") or citing times ("- none [12:30]"), is no item, nor after who does it for an action item; a point that says what
/// has none ("Decisions: none") is one. The gist is the first line under `GIST:`, or the words
/// after it on its own line, as [`clean_gist`] reads it.
pub fn parse(reply: &str) -> Option<SummaryReply> {
    let read = sections(reply, Section::Points);
    read.has_points().then_some(read)
}

/// The action items of a reply that gives only them, under `ACTION ITEMS:` or with no heading,
/// read as [`parse`] reads them.
pub fn action_lines(reply: &str) -> Vec<String> {
    sections(reply, Section::Actions).action_items
}

/// A part of the summary's reply.
#[derive(PartialEq)]
enum Section {
    Headline,
    Topics,
    Points,
    Decisions,
    Actions,
    Gist,
}

/// The section a heading line starts, from its words with marks and the colon taken off.
fn heading_section(heading: &str) -> Option<Section> {
    match heading {
        "headline" => Some(Section::Headline),
        "topics" => Some(Section::Topics),
        "summary" | "key points" => Some(Section::Points),
        "decisions" | "decisions made" | "key decisions" => Some(Section::Decisions),
        "action items" | "action item" | "actions" | "next steps" => Some(Section::Actions),
        _ => None,
    }
}

/// `heading` without a count after it: "action items (2)".
fn uncounted(heading: &str) -> &str {
    match heading.rsplit_once('(') {
        Some((before, count))
            if count
                .strip_suffix(')')
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())) =>
        {
            before.trim_end()
        }
        _ => heading,
    }
}

/// Whether `line`, lowercased as `heading`, heads the action items in more words: "## Action
/// items for the team". Only a line marked as a heading, never a task that starts that way.
fn heads_actions(line: &str, heading: &str) -> bool {
    (line.starts_with(['#', '*']) || line.ends_with(':'))
        && !line.starts_with("* ")
        && heading.starts_with("action items ")
}

/// A topic's title, when `line` (under `TOPICS:`) starts one: `## Title`, `### Title:` or
/// `**Title**`.
fn topic_title(line: &str) -> Option<String> {
    let bold = line.starts_with("**") && line.ends_with("**") && line.len() > 4;
    if !line.starts_with('#') && !bold {
        return None;
    }
    let title = trim_whitespaces(
        line.trim_matches(|c: char| "#*_ ".contains(c))
            .trim_end_matches(':')
            .trim_end_matches(|c: char| "*_ ".contains(c)),
    );
    (!title.is_empty()).then(|| title.to_owned())
}

/// The reply's parts, read from `start` until a heading says otherwise.
fn sections(reply: &str, start: Section) -> SummaryReply {
    let mut section = start;
    let mut read = SummaryReply::default();
    let mut headline: Vec<String> = Vec::new();
    for raw in reply.split(is_newline) {
        let line = trim_whitespaces(raw);
        if line.is_empty() {
            continue;
        }
        let lowered = lowercased(line);
        let heading = lowered.trim_matches(|c: char| "#*_: ".contains(c));
        if let Some(after) = gist_after_heading(line) {
            section = Section::Gist;
            if !after.is_empty() {
                read.gist = clean_gist(after);
            }
            continue;
        }
        let next = heading_section(uncounted(heading))
            .or_else(|| heads_actions(line, heading).then_some(Section::Actions));
        if let Some(next) = next {
            section = next;
            continue;
        }
        // "HEADLINE: The pilot starts Monday" on one line.
        if let Some((label, after)) = line.split_once(':')
            && lowercased(label).trim_matches(|c: char| "#*_ ".contains(c)) == "headline"
        {
            section = Section::Headline;
            let after = trim_whitespaces(after.trim_start_matches(|c: char| "*_ ".contains(c)));
            if !after.is_empty() {
                headline.push(after.to_owned());
            }
            continue;
        }
        match section {
            Section::Gist => {
                if read.gist.is_none() {
                    read.gist = clean_gist(line);
                }
                continue;
            }
            Section::Headline => {
                let text = bullet_text(line).unwrap_or_else(|| line.replace("**", ""));
                headline.push(trim_whitespaces(&text).to_owned());
                continue;
            }
            Section::Topics => {
                if let Some(title) = topic_title(line) {
                    read.topics.push(SummaryTopic {
                        title,
                        points: Vec::new(),
                    });
                    continue;
                }
            }
            Section::Points | Section::Decisions | Section::Actions => {}
        }
        let Some(item) = bullet_text(line).or_else(|| {
            (section == Section::Actions)
                .then(|| trim_whitespaces(&line.replace("**", "")).to_owned())
                .filter(|item| says_who_first(item))
        }) else {
            continue;
        };
        // The times it cites come off first: "none [12:30]" is no item either.
        let lowered = lowercased(&grounding::cited(&item).0);
        let lowered = lowered.trim_matches(|c: char| ". -:".contains(c));
        let what = match section {
            Section::Actions => lowered.split_once(": ").map_or(lowered, |(_, task)| task),
            _ => lowered,
        };
        if matches!(what, "none" | "n/a") || !what.chars().any(char::is_alphanumeric) {
            continue;
        }
        match section {
            Section::Actions => read.action_items.push(item),
            Section::Decisions => read.decisions.push(item),
            Section::Topics => match read.topics.last_mut() {
                Some(topic) => topic.points.push(item),
                None => read.points.push(item),
            },
            // The headline's and the gist's lines were taken above.
            Section::Points | Section::Headline | Section::Gist => read.points.push(item),
        }
    }
    read.topics.retain(|topic| !topic.points.is_empty());
    let headline = headline.join(" ");
    read.headline = (!headline.is_empty()).then_some(headline);
    read
}

/// What follows a `GIST:` heading on its line (empty when nothing does), marks such as `**` and
/// `#` around the heading allowed; `None` for any other line.
fn gist_after_heading(line: &str) -> Option<&str> {
    let bare = line.trim_start_matches(|c: char| "#*_ ".contains(c));
    let label = bare.get(..4)?;
    if !label.eq_ignore_ascii_case("gist") {
        return None;
    }
    let rest = bare[4..].trim_start_matches(|c: char| "*_ ".contains(c));
    let rest = rest.strip_prefix(':')?;
    Some(trim_whitespaces(
        rest.trim_start_matches(|c: char| "*_ ".contains(c)),
    ))
}

/// The model's gist as the list of meetings shows it: a bullet, quotes and a final full stop
/// taken off; `None` when it is empty, runs past [`MAX_GIST_WORDS`] words, or names someone as
/// "Speaker N", which says nothing to someone reading the list.
pub fn clean_gist(reply: &str) -> Option<String> {
    let line = reply
        .split(is_newline)
        .map(trim_whitespaces)
        .find(|l| !l.is_empty())?;
    let line = bullet_text(line).unwrap_or_else(|| line.replace("**", ""));
    let marks = |c: char| "\"'\u{201C}\u{201D}\u{2018}\u{2019} .*".contains(c);
    let line = line.trim_matches(marks);
    let line = gist_after_heading(line).unwrap_or(line).trim_matches(marks);
    let words: Vec<&str> = line.split(' ').filter(|w| !w.is_empty()).collect();
    let names_a_speaker = words
        .windows(2)
        .any(|pair| pair[0] == "Speaker" && pair[1].starts_with(|c: char| c.is_ascii_digit()));
    (!words.is_empty() && words.len() <= MAX_GIST_WORDS && !names_a_speaker)
        .then(|| words.join(" "))
}

/// Whether `item` says who does it first, as `Who: task`, who in a few words.
fn says_who_first(item: &str) -> bool {
    /// "Speaker 1 and Speaker 6" is five.
    const MAX_OWNER_WORDS: usize = 6;
    item.split_once(": ").is_some_and(|(who, task)| {
        let words = who.split_whitespace().count();
        (1..=MAX_OWNER_WORDS).contains(&words) && !trim_whitespaces(task).is_empty()
    })
}

/// The text of a bullet or numbered line, or `None` for any other line; a line starting in bold
/// has no bullet.
fn bullet_text(line: &str) -> Option<String> {
    let mut rest = line;
    if let Some(first) = rest
        .chars()
        .next()
        .filter(|c| "-*•".contains(*c) && !rest.starts_with("**"))
    {
        rest = &rest[first.len_utf8()..];
    } else {
        let digits: usize = rest
            .graphemes(true)
            .take_while(|g| is_number(g))
            .map(str::len)
            .sum();
        if digits == 0 {
            return None;
        }
        rest = &rest[digits..];
        rest = rest.strip_prefix('.').or_else(|| rest.strip_prefix(')'))?;
    }
    // A small model sometimes writes a second bullet after the first: "- - You: Send it".
    let mut rest = trim_whitespaces(rest);
    while let Some(after) = ["- ", "* ", "• "]
        .iter()
        .find_map(|marker| rest.strip_prefix(marker))
    {
        rest = trim_whitespaces(after);
    }
    let text = rest.replace("**", "").replace("[ ] ", "");
    (!text.is_empty()).then_some(text)
}

/// An action item as `Who: task`, the one form the window, `utter meeting show` and the Markdown
/// show, when it says who does it as `Who: task`, `task (Who)`, `task (owner: Who)`,
/// `task - Who`, `Who - task`, `Who to task` or `Who will task`, and the task without a "will"
/// or "to" before it. Who is You, a Speaker N or one of `speakers` (the transcript's names), or
/// several of them joined by commas or "and"; an item naming anyone else, or no one, is left as
/// it is, so "Fix it (Urgent)" keeps its "Urgent".
pub fn owner_first(item: &str, speakers: &[String]) -> String {
    let item = trim_whitespaces(item);
    let first = |who: String, task: &str, stop: &str| {
        let task = without(trim_whitespaces(task), &["will ", "to "]);
        format!("{who}: {}{stop}", capitalized(task))
    };
    if let Some((who, task)) = item.split_once(": ")
        && let Some(who) = owner_before_colon(who, speakers)
    {
        return first(who, task, "");
    }
    let (body, stop) = item
        .strip_suffix('.')
        .map_or((item, ""), |body| (body, "."));
    if let Some(inside) = body.strip_suffix(')')
        && let Some(open) = inside.rfind('(')
        && let Some(who) = owner(without(&inside[open + 1..], OWNER_MARKERS), speakers)
        && !trim_whitespaces(&inside[..open]).is_empty()
    {
        return first(who, &inside[..open], stop);
    }
    for dash in [" - ", " \u{2013} ", " \u{2014} "] {
        if let Some((task, who)) = body.rsplit_once(dash)
            && let Some(who) = owner(without(who, OWNER_MARKERS), speakers)
        {
            return first(who, task, stop);
        }
        if let Some((who, task)) = item.split_once(dash)
            && let Some(who) = owner(who, speakers)
        {
            return first(who, task, "");
        }
    }
    for verb in [" to ", " will "] {
        if let Some((who, task)) = item.split_once(verb)
            && let Some(who) = owner(who, speakers)
        {
            return first(who, task, "");
        }
    }
    item.to_owned()
}

/// `phrase` as who does a task, each person as the transcript spells them, when everyone it
/// names (joined by commas, "and" or "&") is You, a Speaker N or one of `speakers`, by their
/// whole name or its first word.
fn owner(phrase: &str, speakers: &[String]) -> Option<String> {
    let people: Vec<&str> = phrase
        .split([',', '&'])
        .flat_map(|part| part.split(" and "))
        .map(trim_whitespaces)
        .filter(|part| !part.is_empty())
        .collect();
    let mut named = people
        .iter()
        .map(|person| one_owner(person, speakers))
        .collect::<Option<Vec<String>>>()?;
    let last = named.pop()?;
    Some(if named.is_empty() {
        last
    } else {
        format!("{} and {last}", named.join(", "))
    })
}

/// Who does a task written `Who: task`: [`owner`]'s reading, or else the one speaker the phrase
/// shares a name with, since a model spells names its own way ("Elna Maria Costa" for ELENA
/// MARIA COSTA).
fn owner_before_colon(phrase: &str, speakers: &[String]) -> Option<String> {
    owner(phrase, speakers).or_else(|| named_in(phrase, speakers))
}

/// The one named speaker (not You or a Speaker N) one of whose names of three letters or more is
/// a word of `phrase`, a phrase of at most four words; `None` for none or several.
fn named_in(phrase: &str, speakers: &[String]) -> Option<String> {
    const MAX_PHRASE_WORDS: usize = 4;
    const SHORTEST_NAME: usize = 3;
    let words_of = |text: &str| -> Vec<String> {
        let mut words = vec![String::new()];
        for character in lowercased(text).graphemes(true) {
            if is_letter(character) || is_number(character) {
                if let Some(word) = words.last_mut() {
                    word.push_str(character);
                }
            } else if words.last().is_some_and(|word| !word.is_empty()) {
                words.push(String::new());
            }
        }
        words.retain(|word| !word.is_empty());
        words
    };
    let words = words_of(phrase);
    if words.is_empty() || words.len() > MAX_PHRASE_WORDS {
        return None;
    }
    let mut matching = speakers.iter().filter(|name| {
        one_owner(name, &[]).is_none()
            && words_of(name)
                .iter()
                .any(|part| part.graphemes(true).count() >= SHORTEST_NAME && words.contains(part))
    });
    let found = matching.next()?;
    matching.next().is_none().then(|| found.clone())
}

/// One person in `owner`'s phrase, as the transcript spells them.
fn one_owner(person: &str, speakers: &[String]) -> Option<String> {
    let lowered = lowercased(person);
    if lowered == "you" {
        return Some("You".to_owned());
    }
    if let Some(number) = lowered.strip_prefix("speaker ")
        && !number.is_empty()
        && number.chars().all(|c| c.is_ascii_digit())
    {
        return Some(format!("Speaker {number}"));
    }
    if let Some(name) = speakers.iter().find(|name| lowercased(name) == lowered) {
        return Some(name.clone());
    }
    // A first name two speakers share names neither.
    let mut firsts = speakers
        .iter()
        .filter_map(|name| name.split(' ').next())
        .filter(|first| lowercased(first) == lowered);
    let first = firsts.next()?;
    firsts.next().is_none().then(|| first.to_owned())
}

/// Who does an action item written `Who: task` (as [`owner_first`] writes it) and the task:
/// who as one of `speakers` spells their whole name, when they are named by its first word;
/// `None` and the whole item when it names no one in the call.
pub fn owner_and_task(item: &str, speakers: &[String]) -> (Option<String>, String) {
    let item = trim_whitespaces(item);
    if let Some((who, task)) = item.split_once(": ")
        && let Some(found) = owner_before_colon(who, speakers)
        && !trim_whitespaces(task).is_empty()
    {
        return (
            Some(whole_name(found, speakers)),
            trim_whitespaces(task).to_owned(),
        );
    }
    (None, item.to_owned())
}

/// `owner` as one of `speakers` spells their whole name, when it is that name's first word.
fn whole_name(owner: String, speakers: &[String]) -> String {
    if speakers.contains(&owner) {
        return owner;
    }
    speakers
        .iter()
        .find(|name| name.split(' ').next().is_some_and(|first| first == owner))
        .cloned()
        .unwrap_or(owner)
}

/// What may come before who does a task in `task (owner: Who)`.
const OWNER_MARKERS: &[&str] = &["owners:", "owner:", "assignee:", "assigned to ", "by "];

/// `phrase` without the first of `markers` it starts with, in any case.
fn without<'a>(phrase: &'a str, markers: &[&str]) -> &'a str {
    let phrase = trim_whitespaces(phrase);
    for marker in markers {
        if phrase
            .get(..marker.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(marker))
        {
            return trim_whitespaces(&phrase[marker.len()..]);
        }
    }
    phrase
}

/// `task` with its first letter a capital, unless its first word has one already ("iOS").
fn capitalized(task: &str) -> String {
    let first_word = task.split(' ').next().unwrap_or_default();
    if first_word.chars().any(char::is_uppercase) {
        return task.to_owned();
    }
    let mut characters = task.chars();
    characters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(characters).collect()
    })
}

/// The speakers a rendered transcript's `[mm:ss] Name: text` lines name, each once.
pub fn speakers_in(text: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for line in text.split(is_newline) {
        if let Some(rest) = line.strip_prefix('[')
            && let Some((_, rest)) = rest.split_once("] ")
            && let Some((name, _)) = rest.split_once(": ")
            && !trim_whitespaces(name).is_empty()
            && !names.iter().any(|known| known == trim_whitespaces(name))
        {
            names.push(trim_whitespaces(name).to_owned());
        }
    }
    names
}

/// The most words a title has.
const TITLE_WORDS: usize = 6;

/// The model's reply as a title: its first line, a `Title:` and quotes or stops around it
/// removed, one to [`TITLE_WORDS`] words; `None` otherwise.
pub fn clean_title(reply: &str) -> Option<String> {
    let line = title_line(reply);
    let words = line.split(' ').filter(|w| !w.is_empty()).count();
    (words > 0 && words <= TITLE_WORDS).then_some(line)
}

/// The first line of the model's reply, a `Title:` and quotes or stops around it removed, its
/// words one space apart, however many there are.
fn title_line(reply: &str) -> String {
    let mut line = reply
        .split(is_newline)
        .map(trim_whitespaces)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    let marks = |c: char| "\"'\u{201C}\u{201D}\u{2018}\u{2019} .:-*#".contains(c);
    // The label may sit inside the marks ("**Title:** …"), so they come off on both sides of it.
    line = line.trim_matches(marks);
    for prefix in ["Title:", "title:"] {
        line = line.strip_prefix(prefix).unwrap_or(line);
    }
    let line = line.trim_matches(marks);
    let words: Vec<&str> = line.split(' ').filter(|w| !w.is_empty()).collect();
    words.join(" ")
}

/// The request for the gist of a meeting summarized before the summary wrote one: its saved
/// `title`, when it has one of its own, and its key points, never the transcript.
pub fn gist_prompt(title: Option<&str>, summary: &MeetingSummary) -> MeetingPrompt {
    let points = points_text(&summary.all_points().cloned().collect::<Vec<_>>());
    let text = match title.map(trim_whitespaces).filter(|t| !t.is_empty()) {
        Some(title) => format!("Title: {title}\n\n{points}"),
        None => points,
    };
    prompt(meeting::GIST, &text, &[], GIST_TOKENS)
}

/// One request to the summary model: instructions and the fenced text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeetingPrompt {
    pub system: String,
    pub user: String,
    /// The most tokens the reply may take.
    pub response_tokens: u32,
}

/// The most characters of a meeting Claude on the person's plan reads in one request: the
/// whole of a long meeting, well inside its context.
pub const WHOLE_MEETING_LIMIT: usize = 400_000;

/// Whether `prompt` fits the helper's context, counting two characters a token so a part
/// written in Devanagari fits too.
pub fn fits_helper(prompt: &MeetingPrompt) -> bool {
    let characters = character_count(&prompt.system) + character_count(&prompt.user);
    characters / 2 + prompt.response_tokens as usize
        <= helper_launch::MEETING_SUMMARY_CONTEXT_TOKENS as usize
}

/// The person's Words, then the names of those invited not already among them, for the
/// summary's vocabulary, so an owner is spelt as the calendar has them. An invitee
/// the calendar names only by address is left out.
pub fn vocabulary_with_invitees(mut terms: Vec<String>, invited: &[Invitee]) -> Vec<String> {
    for invitee in invited {
        let name = invitee.name.trim();
        if name.is_empty()
            || name.contains('@')
            || terms.iter().any(|t| lowercased(t) == lowercased(name))
        {
            continue;
        }
        terms.push(name.to_owned());
    }
    terms
}

/// `task` after the role, the vocabulary after them when asked, `text` fenced as the message,
/// with a reply of at most `tokens`.
pub fn prompt(task: &str, text: &str, terms: &[String], tokens: u32) -> MeetingPrompt {
    let mut system = format!("{}\n\n{task}", meeting::ROLE);
    if let Some(block) = vocabulary::instruction(terms) {
        system.push_str("\n\n");
        system.push_str(&block);
    }
    MeetingPrompt {
        system,
        user: meeting::user_message(text),
        response_tokens: tokens,
    }
}

/// What the summary stage wrote: a title, the summary and the filled-in notes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MeetingWriteUp {
    pub title: Option<String>,
    pub summary: Option<MeetingSummary>,
    /// The notes' lines, each timed one filled in where it could be; `None` when no note has a
    /// time or nothing was said.
    pub notes: Option<Vec<NoteLine>>,
}

/// What a write-up is made from.
#[derive(Debug, Clone, Copy)]
pub struct WriteUpSource<'a> {
    /// The rendered transcript (`MeetingRecord::text`).
    pub text: &'a str,
    pub notes: Option<&'a str>,
    /// The notes' lines with when each was typed (`MeetingRecord::note_lines`).
    pub note_lines: Option<&'a [NoteLine]>,
    /// What was said, in order (`MeetingRecord::said_lines`).
    pub said: &'a [SaidLine],
    pub turns: &'a [LabeledTurn],
    /// A stand-in title, or one the model wrote; a typed one is kept.
    pub title_may_be_written: bool,
    /// The person's dictionary terms.
    pub vocabulary: &'a [String],
    /// The day the meeting started on, in this computer's time, from which a task's due day is
    /// worked out ([`tasks::due`]); `None` gives no task a date.
    pub day: Option<i64>,
}

/// Writes up one meeting: the summary in parts merged, then the title from it, then the
/// notes, through `ask`, which sends one request and returns the model's raw reply. The title is written from the transcript's start when there is no summary.
/// A meeting with Devanagari in its transcript or notes has the Hinglish rules after the title,
/// summary, merge and notes tasks. `wait` sits out a per-minute limit; `progress` gets what is
/// written so far. `ready` is the reason the model cannot run, when it cannot; nothing
/// is sent then. `fits` says whether one request fits the model's context, and `part_limit` is
/// the most characters of the meeting one summary request reads ([`CHUNK_LIMIT`] for a small
/// model, [`WHOLE_MEETING_LIMIT`] for one that reads a whole meeting). The run's `seconds` is
/// the caller's.
#[allow(clippy::too_many_arguments)]
pub fn write_up(
    source_of: WriteUpSource<'_>,
    model: &MeetingModel,
    ready: Result<(), String>,
    fits: &dyn Fn(&MeetingPrompt) -> bool,
    part_limit: usize,
    ask: &mut dyn FnMut(&MeetingPrompt) -> Result<String, SummaryError>,
    wait: &mut dyn FnMut(f64),
    progress: &mut dyn FnMut(&MeetingWriteUp),
) -> (MeetingWriteUp, MeetingStageRun) {
    let run = |outcome, note: Option<String>| MeetingStageRun {
        note,
        ..MeetingStageRun::new(MeetingStage::Summary, model.clone(), outcome)
    };
    let length = character_count(source_of.text);
    let wants_title = source_of.title_may_be_written && length >= TITLE_MINIMUM_CHARACTERS;
    let wants_summary = length >= MINIMUM_CHARACTERS;
    if !wants_title && !wants_summary {
        return (
            MeetingWriteUp::default(),
            run(
                Outcome::Skipped,
                Some("the transcript is too short to write up".to_owned()),
            ),
        );
    }
    if let Err(why) = ready {
        return (MeetingWriteUp::default(), run(Outcome::Failed, Some(why)));
    }
    let mut asker = Asker {
        ask,
        fits,
        part_limit,
        model: &model.label,
        wait,
        waited: 0.0,
        place: None,
    };
    let terms = source_of.vocabulary;
    let hindi = has_hindi(source_of);
    let mut write_up = MeetingWriteUp::default();
    if !wants_summary {
        let outcome = match title(&mut asker, source_of.text, terms, hindi) {
            Ok(title) => {
                write_up.title = Some(title);
                (
                    Outcome::Ran,
                    Some("too short for a summary, so a title only".to_owned()),
                )
            }
            Err(why) => (Outcome::Failed, Some(format!("No title: {why}"))),
        };
        let note = asker.with_wait_note(outcome.1);
        return (write_up, run(outcome.0, note));
    }
    let mut summary_failure = None;
    let mut parts_missing = 0;
    let mut parts_apart = false;
    match summarize(
        &mut asker,
        &summary_source(source_of.text, source_of.notes),
        terms,
        hindi,
        is_talk(source_of.turns),
        source_of.day,
    ) {
        Ok(Summarized {
            summary,
            missing,
            apart,
        }) => {
            write_up.summary = Some(summary);
            parts_missing = missing;
            parts_apart = apart;
            progress(&write_up);
        }
        Err(error) => summary_failure = Some(error.to_string()),
    }
    // The title says what the summary says, so a word the speech model misheard is not in it.
    let mut title_failure = None;
    if wants_title {
        let titled = write_up
            .summary
            .as_ref()
            .map_or_else(|| source_of.text.to_owned(), MeetingSummary::text);
        match title(&mut asker, &titled, terms, hindi) {
            Ok(title) => {
                write_up.title = Some(title);
                progress(&write_up);
            }
            Err(why) => title_failure = Some(why),
        }
    }
    // Asked whether or not the summary worked.
    write_up.notes = filled_notes(&mut asker, source_of, terms, hindi);
    let (outcome, note) = match summary_failure {
        Some(why) => (Outcome::Failed, Some(why)),
        None => {
            let notes: Vec<String> = [
                (parts_missing > 0).then(|| missing_parts_note(parts_missing)),
                parts_apart.then(|| PARTS_APART.to_owned()),
                title_failure.map(|why| format!("No title: {why}")),
            ]
            .into_iter()
            .flatten()
            .collect();
            (Outcome::Ran, (!notes.is_empty()).then(|| notes.join(" ")))
        }
    };
    let note = asker.with_wait_note(note);
    (write_up, run(outcome, note))
}

/// A title for the meeting from the start of `text`, or why there is none. A reply that is not
/// a short title is asked for once more, told what it wrote; why there is none quotes both.
fn title(
    asker: &mut Asker<'_>,
    text: &str,
    terms: &[String],
    hindi: bool,
) -> Result<String, String> {
    let head: String = text.graphemes(true).take(TITLE_SOURCE_LIMIT).collect();
    let task = meeting::task(meeting::TITLE, hindi);
    let first = asker
        .ask(&prompt(&task, &head, terms, TITLE_TOKENS))
        .map_err(|error| error.to_string())?;
    if let Some(title) = clean_title(&first) {
        return Ok(title);
    }
    let first = title_line(&first);
    let again = format!("{task}\n\n{}", meeting::title_again(&first));
    let reply = asker
        .ask(&prompt(&again, &head, terms, TITLE_TOKENS))
        .map_err(|error| error.to_string())?;
    clean_title(&reply).ok_or_else(|| {
        format!(
            "the replies were not a short title: \"{first}\", then \"{}\"",
            title_line(&reply)
        )
    })
}

/// The fewest speakers a talk has: the one giving it and at least two listening.
const TALK_SPEAKERS: usize = 3;

/// The least share of the speaking time the one giving a talk holds.
const TALK_SHARE: f64 = 0.6;

/// Whether one person gave a talk in the meeting of `turns`: at least [`TALK_SPEAKERS`] spoke,
/// and one of them held at least [`TALK_SHARE`] of the time spoken. Only a talk is asked for a
/// Q&A section; a call between two, or a meeting where several talk in turn, is not.
pub fn is_talk(turns: &[LabeledTurn]) -> bool {
    let mut spoken: BTreeMap<u32, f64> = BTreeMap::new();
    for turn in turns {
        *spoken.entry(turn.label).or_default() += (turn.end - turn.start).max(0.0);
    }
    spoken.retain(|_, seconds| *seconds > 0.0);
    let total: f64 = spoken.values().sum();
    let most = spoken.values().copied().fold(0.0, f64::max);
    spoken.len() >= TALK_SPEAKERS && most >= TALK_SHARE * total
}

/// Whether the meeting has Devanagari in its transcript or notes.
fn has_hindi(source_of: WriteUpSource<'_>) -> bool {
    ScriptPolicy::applies(source_of.text) || source_of.notes.is_some_and(ScriptPolicy::applies)
}

/// The note on a summary whose parts the model could not merge.
const PARTS_APART: &str = "The call was summarized in parts that could not be merged, so each \
    part's topics follow one another.";

/// What [`summarize`] made.
struct Summarized {
    summary: MeetingSummary,
    /// How many parts are missing from it.
    missing: usize,
    /// Its parts follow one another, not merged.
    apart: bool,
}

/// The note on a summary written without some of its parts.
fn missing_parts_note(missing: usize) -> String {
    match missing {
        1 => "One part of the call could not be summarized and is missing from the summary.".into(),
        many => format!(
            "{many} parts of the call could not be summarized and are missing from the summary."
        ),
    }
}

/// The summary in parts merged: each part summarized, owners written first with the speakers
/// `text` names, and held to the lines it cites ([`grounded`]); then, with more than one part,
/// the parts' headlines, topics and decisions merged round by round until one part is left,
/// topic by topic and with nothing cut to a count. Merges read no action items, so they shrink;
/// every part's action items are kept in order, each once. Parts that cannot be merged are kept one
/// after the other ([`one_after_another`]). A part whose reply is unusable (cut off,
/// unreadable, the prompt echoed, run on) is asked again in two halves; a half that fails too is
/// left out and counted, so one bad reply does not lose the rest. With nothing written in a
/// round, its first error fails the summary. Each action item is then read into who, the task
/// and the day it is due for a meeting on `day` ([`tasks::read_item`]).
fn summarize(
    asker: &mut Asker<'_>,
    text: &str,
    terms: &[String],
    hindi: bool,
    talk: bool,
    day: Option<i64>,
) -> Result<Summarized, SummaryError> {
    let speakers = speakers_in(text);
    let said = grounding_lines(text);
    let task = meeting::task(
        &meeting::for_talk(meeting::SUMMARY, meeting::QUESTIONS, talk),
        hindi,
    );
    let pieces = asker.pieces(text, &task, terms)?;
    let mut missing = 0;
    let read = |items: Vec<String>| -> Vec<ActionItem> {
        items
            .iter()
            .map(|item| tasks::read_item(item, &speakers, day))
            .filter(|item| !item.text.is_empty())
            .collect()
    };
    let mut parts: Vec<SummaryReply> =
        summarize_pieces(asker, &pieces, &task, terms, &mut missing)?
            .into_iter()
            .map(|part| grounded(part, &said, &speakers))
            .collect();
    if parts.len() == 1 {
        let part = uncited(parts.remove(0));
        if !part.has_points() {
            // Every point held a figure nobody said: no summary beats one with no points.
            return Err(SummaryError::Unreadable);
        }
        let action_items = read(each_once(part.action_items.clone().into_iter()));
        let part = split_long_topics(asker, part, terms)?;
        return Ok(Summarized {
            summary: written(part, action_items),
            missing,
            apart: false,
        });
    }
    let action_items = each_once(parts.iter().flat_map(|part| {
        part.action_items
            .iter()
            .map(|item| grounding::cited(item).0)
    }));
    let task = meeting::task(
        &meeting::for_talk(meeting::COMBINE, meeting::COMBINE_QUESTIONS, talk),
        hindi,
    );
    while parts.len() > 1 {
        let joined: Vec<String> = parts.iter().map(part_text).collect();
        let pieces = asker.pieces(&joined.join("\n\n"), &task, terms)?;
        if pieces.len() >= parts.len() {
            break;
        }
        match merged_pieces(asker, &pieces, &task, terms)? {
            Some(merged) => parts = merged,
            None => break,
        }
    }
    let apart = parts.len() > 1;
    // The last merge read the whole meeting's parts, so its headline and gist are the meeting's.
    let whole = if apart {
        one_after_another(parts)
    } else {
        parts.remove(0)
    };
    let merged = uncited(grounded(whole, &said, &speakers));
    if !merged.has_points() {
        return Err(SummaryError::Unreadable);
    }
    let merged = split_long_topics(asker, merged, terms)?;
    Ok(Summarized {
        summary: written(merged, read(action_items)),
        missing,
        apart,
    })
}

/// One round of merges: each of `pieces` merged into one part, a piece whose reply is unusable
/// asked once more. `None` when that fails too: what it holds is kept as it is, never cut.
fn merged_pieces(
    asker: &mut Asker<'_>,
    pieces: &[String],
    task: &str,
    terms: &[String],
) -> Result<Option<Vec<SummaryReply>>, SummaryError> {
    let mut merged = Vec::new();
    for piece in pieces {
        let part = match ask_part(asker, task, piece, terms) {
            Err(error) if error.is_about_the_reply() => ask_part(asker, task, piece, terms),
            first => first,
        };
        match part {
            Ok(part) => merged.push(part),
            Err(error) if error.is_about_the_reply() => return Ok(None),
            Err(error) => return Err(error),
        }
    }
    Ok(Some(merged))
}

/// `parts` as one summary, each part's topics, points and decisions after the one before. It has
/// no gist: none of theirs is the whole meeting's.
fn one_after_another(parts: Vec<SummaryReply>) -> SummaryReply {
    let headlines: Vec<String> = parts
        .iter()
        .filter_map(|part| part.headline.as_ref())
        .map(|headline| {
            let (text, _) = grounding::cited(headline);
            format!("{}.", text.trim_end_matches('.'))
        })
        .collect();
    let mut whole = SummaryReply {
        headline: (!headlines.is_empty()).then(|| headlines.join(" ")),
        ..SummaryReply::default()
    };
    for part in parts {
        whole.topics.extend(part.topics);
        whole.points.extend(part.points);
        whole.decisions.extend(part.decisions);
    }
    whole.decisions = each_once(whole.decisions.into_iter());
    whole
}

/// The summary a reply makes, with `action_items` read from its lines.
fn written(reply: SummaryReply, action_items: Vec<ActionItem>) -> MeetingSummary {
    MeetingSummary {
        headline: reply.headline,
        topics: reply.topics,
        points: reply.points,
        decisions: reply.decisions,
        action_items,
        gist: reply.gist,
    }
}

/// A part's summary as a merge reads it: its headline, its topics each under `## title`, the
/// points under no topic and its decisions, each with the times it cites; never its action
/// items, which are kept apart.
fn part_text(part: &SummaryReply) -> String {
    let mut lines = Vec::new();
    if let Some(headline) = &part.headline {
        lines.push(format!("HEADLINE: {headline}"));
    }
    lines.push("TOPICS:".to_owned());
    for topic in &part.topics {
        lines.push(format!("## {}", topic.title));
        lines.extend(topic.points.iter().map(|p| format!("- {p}")));
    }
    lines.extend(part.points.iter().map(|p| format!("- {p}")));
    if !part.decisions.is_empty() {
        lines.push("DECISIONS:".to_owned());
        lines.extend(part.decisions.iter().map(|d| format!("- {d}")));
    }
    lines.join("\n")
}

/// The transcript lines in `text` ([`grounding::lines`]), and the person's notes before them as
/// a line with no speaker or time ([`summary_source`]).
fn grounding_lines(text: &str) -> Vec<Line> {
    let mut said = grounding::lines(text);
    if let Some(notes) = text
        .strip_prefix("My notes:\n")
        .and_then(|rest| rest.split_once("\n\nTranscript:\n"))
        .map(|(notes, _)| notes)
    {
        said.push(Line {
            at: 0,
            speaker: String::new(),
            text: notes.to_owned(),
        });
    }
    said
}

/// `part` held to what was `said`, since a small model writes numbers and owners the transcript
/// does not bear out: its owners written first with `speakers`; an item
/// with a number not said near the lines it cites (anywhere, when it cites none) left out; an
/// action item whose one owner, a speaker, said nothing near the lines it cites and is not named
/// in them given to the one who said those lines, or written with no owner when several did; an
/// action item that is the prompt's example copied back ([`grounding::copied_from_prompt`]) left
/// out. The times stay on each item, for a merge to carry.
pub fn grounded(part: SummaryReply, said: &[Line], speakers: &[String]) -> SummaryReply {
    let known = |who: &str| who == "You" || speakers.iter().any(|s| s == who);
    let hold = |item: &String, action: bool| -> Option<String> {
        let (text, times) = grounding::cited(item);
        // The deadline words are the speaker's own, so they are held to nothing and put back.
        let (text, when) = tasks::without_said(&text);
        let near = grounding::near(said, &times);
        let mut text = if action {
            owner_first(&text, speakers)
        } else {
            text
        };
        if !grounding::numbers_said(&text, &near)
            || (action && grounding::copied_from_prompt(&text, &near))
        {
            return None;
        }
        if action
            && !times.is_empty()
            && let Some((who, task)) = text.split_once(": ")
            && let who = whole_name(who.to_owned(), speakers)
            && known(&who)
        {
            text = match grounding::owner_said(&who, &near, &times) {
                Some(owner) => format!("{owner}: {task}"),
                None => task.to_owned(),
            };
        }
        if !when.is_empty() {
            text = format!("{text} {{{when}}}");
        }
        Some(cite(&text, &times))
    };
    let points =
        |items: &[String]| -> Vec<String> { items.iter().filter_map(|p| hold(p, false)).collect() };
    let mut topics: Vec<SummaryTopic> = part
        .topics
        .iter()
        .map(|topic| SummaryTopic {
            title: topic.title.clone(),
            points: points(&topic.points),
        })
        .collect();
    topics.retain(|topic| !topic.points.is_empty());
    SummaryReply {
        headline: part.headline.as_ref().and_then(|h| hold(h, false)),
        topics,
        points: points(&part.points),
        decisions: points(&part.decisions),
        action_items: part
            .action_items
            .iter()
            .filter_map(|a| hold(a, true))
            .collect(),
        gist: part.gist,
    }
}

/// `text` with `times` after it as the model cites them, or alone with none.
fn cite(text: &str, times: &[u32]) -> String {
    if times.is_empty() {
        return text.to_owned();
    }
    let times: Vec<String> = times
        .iter()
        .map(|&at| super::format_timestamp(f64::from(at)))
        .collect();
    format!("{text} [{}]", times.join(", "))
}

/// `summary` with the times taken off every item.
fn uncited(summary: SummaryReply) -> SummaryReply {
    let bare = |items: Vec<String>| -> Vec<String> {
        items.iter().map(|item| grounding::cited(item).0).collect()
    };
    SummaryReply {
        headline: summary.headline.map(|h| grounding::cited(&h).0),
        topics: summary
            .topics
            .into_iter()
            .map(|topic| SummaryTopic {
                title: topic.title,
                points: bare(topic.points),
            })
            .collect(),
        points: bare(summary.points),
        decisions: bare(summary.decisions),
        action_items: bare(summary.action_items),
        gist: summary.gist,
    }
}

/// Each of `pieces` summarized with `task`, a piece whose reply is unusable asked again in two
/// halves, and a half that fails too counted in `missing`; the first such error when none is
/// written. An error about the model or the connection fails it at once.
fn summarize_pieces(
    asker: &mut Asker<'_>,
    pieces: &[String],
    task: &str,
    terms: &[String],
    missing: &mut usize,
) -> Result<Vec<SummaryReply>, SummaryError> {
    let mut parts: Vec<SummaryReply> = Vec::new();
    let mut first_error = None;
    for (index, piece) in pieces.iter().enumerate() {
        let task = match earlier(&parts, index, pieces.len()) {
            Some(earlier) => format!("{task}\n\n{earlier}"),
            None => task.to_owned(),
        };
        let task = task.as_str();
        match ask_part(asker, task, piece, terms) {
            Ok(part) => parts.push(part),
            Err(error) if error.is_about_the_reply() => {
                let halves = chunks(piece, character_count(piece).div_ceil(2).max(1));
                for half in &halves {
                    match ask_part(asker, task, half, terms) {
                        Ok(part) => parts.push(part),
                        Err(error) if error.is_about_the_reply() => {
                            *missing += 1;
                            first_error.get_or_insert(error);
                        }
                        Err(error) => return Err(error),
                    }
                }
            }
            Err(error) => return Err(error),
        }
    }
    if parts.is_empty() {
        return Err(first_error.unwrap_or(SummaryError::Unreadable));
    }
    Ok(parts)
}

/// The summary of `piece` as `task` asks for it.
fn ask_part(
    asker: &mut Asker<'_>,
    task: &str,
    piece: &str,
    terms: &[String],
) -> Result<SummaryReply, SummaryError> {
    let reply = asker.ask(&prompt(task, piece, terms, SUMMARY_TOKENS))?;
    parse(&reply).ok_or(SummaryError::Unreadable)
}

/// What a part of a long meeting is told of the parts written up before it: their topic
/// titles, each once in the order they came up, and the title the last one ended on; `None` for
/// the first part, or when the parts before it named no topic.
fn earlier(parts: &[SummaryReply], index: usize, count: usize) -> Option<String> {
    let mut titles: Vec<String> = Vec::new();
    for title in parts
        .iter()
        .flat_map(|part| part.topics.iter().map(|t| &t.title))
    {
        let key = lowercased(trim_whitespaces(title));
        if !titles
            .iter()
            .any(|t| lowercased(trim_whitespaces(t)) == key)
        {
            titles.push(title.clone());
        }
    }
    let last = parts.iter().rev().find_map(|part| part.topics.last())?;
    Some(meeting::earlier(index + 1, count, &titles, &last.title))
}

/// `summary` with each topic of more than [`MAX_TOPIC_POINTS`] points, the Q&A aside, split into
/// the smaller subjects the model groups its points into ([`split_groups`]). The points are the
/// topic's own, word for word and each once; a topic whose reply groups them some other way, or
/// cannot be read, stays whole.
fn split_long_topics(
    asker: &mut Asker<'_>,
    summary: SummaryReply,
    terms: &[String],
) -> Result<SummaryReply, SummaryError> {
    let mut topics = Vec::new();
    for topic in summary.topics {
        if topic.points.len() <= MAX_TOPIC_POINTS || topic.title == QUESTIONS_TITLE {
            topics.push(topic);
            continue;
        }
        let numbered: Vec<String> = topic
            .points
            .iter()
            .enumerate()
            .map(|(i, point)| format!("{}. {point}", i + 1))
            .collect();
        let request = prompt(
            &meeting::split(&topic.title),
            &numbered.join("\n"),
            terms,
            SPLIT_TOKENS,
        );
        let groups = match asker.ask(&request) {
            Ok(reply) => split_groups(&reply, topic.points.len()),
            Err(error) if error.is_about_the_reply() => None,
            Err(error) => return Err(error),
        };
        match groups {
            Some(groups) => {
                topics.extend(groups.into_iter().map(|(title, numbers)| SummaryTopic {
                    title,
                    points: numbers.iter().map(|&n| topic.points[n].clone()).collect(),
                }))
            }
            None => topics.push(topic),
        }
    }
    Ok(SummaryReply { topics, ..summary })
}

/// The subjects a split reply groups `count` points into: each title with its points' indexes
/// in order, the groups in the order of their first point; `None` unless there are two or more
/// groups and every point is in exactly one.
fn split_groups(reply: &str, count: usize) -> Option<Vec<(String, Vec<usize>)>> {
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for line in reply.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(title) = topic_title(line) {
            groups.push((title, Vec::new()));
            continue;
        }
        let (_, numbers) = groups.last_mut()?;
        for number in line.split(',').map(str::trim).filter(|n| !n.is_empty()) {
            let number: usize = number.trim_end_matches('.').parse().ok()?;
            numbers.push(number.checked_sub(1)?);
        }
    }
    let mut seen: Vec<usize> = groups.iter().flat_map(|(_, n)| n.iter().copied()).collect();
    seen.sort_unstable();
    if groups.len() < 2
        || groups.iter().any(|(_, n)| n.is_empty())
        || seen != (0..count).collect::<Vec<_>>()
    {
        return None;
    }
    for (_, numbers) in &mut groups {
        numbers.sort_unstable();
    }
    groups.sort_by_key(|(_, numbers)| numbers[0]);
    Some(groups)
}

/// Key points as a merge reads them, under `Summary:`.
fn points_text(points: &[String]) -> String {
    let mut lines = vec!["Summary:".to_owned()];
    lines.extend(points.iter().map(|p| format!("- {p}")));
    lines.join("\n")
}

/// `items` in order, an item the same as one before it but for case and a final full stop left
/// out.
fn each_once(items: impl Iterator<Item = String>) -> Vec<String> {
    let mut seen = Vec::new();
    let mut kept = Vec::new();
    for item in items {
        let key = lowercased(trim_whitespaces(&item).trim_end_matches('.'));
        if !seen.contains(&key) {
            seen.push(key);
            kept.push(item);
        }
    }
    kept
}

/// Each note typed during the call, written out from what was said around when it was typed,
/// one request per note. A note typed after the call, one with nothing said near
/// it, and one whose request fails or whose reply is not a note keep no filled-in words. `None`
/// when no note has a time or nothing was said.
fn filled_notes(
    asker: &mut Asker<'_>,
    source_of: WriteUpSource<'_>,
    terms: &[String],
    hindi: bool,
) -> Option<Vec<NoteLine>> {
    let mut lines = source_of.note_lines?.to_vec();
    if !lines.iter().any(|line| line.at.is_some()) || source_of.said.is_empty() {
        return None;
    }
    let task = meeting::task(meeting::NOTES, hindi);
    for line in &mut lines {
        line.filled = None;
        let Some(at) = line.at else { continue };
        let excerpt = notes::excerpt(source_of.said, at);
        if excerpt.is_empty() {
            continue;
        }
        let request = prompt(
            &task,
            &notes::fill_request(&line.text, &excerpt),
            terms,
            NOTE_TOKENS,
        );
        if !(asker.fits)(&request) {
            continue;
        }
        if let Ok(reply) = asker.ask(&request) {
            line.filled = notes::clean_filled(&reply);
        }
    }
    Some(lines)
}

/// Sends requests, sitting out per-minute limits, and remembers how long it waited.
struct Asker<'a> {
    ask: &'a mut dyn FnMut(&MeetingPrompt) -> Result<String, SummaryError>,
    fits: &'a dyn Fn(&MeetingPrompt) -> bool,
    /// The most characters of the meeting one request reads ([`write_up`]).
    part_limit: usize,
    /// The model's label, for a meeting too big for it.
    model: &'a str,
    wait: &'a mut dyn FnMut(f64),
    waited: f64,
    place: Option<String>,
}

impl Asker<'_> {
    /// `text` whole when it is at most `part_limit` characters and fits the model, else in
    /// parts of at most `part_limit`, cut smaller until every one fits.
    fn pieces(
        &self,
        text: &str,
        task: &str,
        terms: &[String],
    ) -> Result<Vec<String>, SummaryError> {
        let mut limit = self
            .part_limit
            .min(character_count(text).max(SMALLEST_CHUNK));
        loop {
            let pieces = chunks(text, limit);
            if pieces
                .iter()
                .all(|piece| (self.fits)(&prompt(task, piece, terms, SUMMARY_TOKENS)))
            {
                return Ok(pieces);
            }
            if limit <= SMALLEST_CHUNK {
                return Err(SummaryError::TooBigForModel(self.model.to_owned()));
            }
            limit = SMALLEST_CHUNK.max(limit * 2 / 3);
        }
    }

    /// One request's checked reply, sent again after each per-minute limit's wait, at most
    /// `RATE_LIMIT_RETRIES` times; a longer wait fails it.
    fn ask(&mut self, prompt: &MeetingPrompt) -> Result<String, SummaryError> {
        let mut retries = 0;
        loop {
            match (self.ask)(prompt) {
                Err(SummaryError::RateLimited {
                    place, retry_after, ..
                }) if retries < RATE_LIMIT_RETRIES && retry_after <= LONGEST_RATE_LIMIT_WAIT => {
                    retries += 1;
                    let seconds = retry_after + RATE_LIMIT_MARGIN;
                    (self.wait)(seconds);
                    self.waited += seconds;
                    self.place = Some(place);
                }
                Ok(reply) => return checked_reply(&reply, &prompt.user),
                Err(error) => return Err(error),
            }
        }
    }

    /// `note` with how long the run sat out per-minute limits, before any final period.
    fn with_wait_note(&self, note: Option<String>) -> Option<String> {
        let Some(place) = self.place.as_ref().filter(|_| self.waited > 0.0) else {
            return note;
        };
        let waited = format!(
            "after waiting {} s for {place}\u{2019}s per-minute limit",
            self.waited.round() as u64
        );
        Some(match note {
            None => waited,
            Some(note) => match note.strip_suffix('.') {
                Some(sentence) => format!("{sentence}, {waited}."),
                None => format!("{note}, {waited}"),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::meetings::transcript::{self, TurnTrack};

    /// Action items as `Who: task` lines.
    fn lines(items: &[ActionItem]) -> Vec<String> {
        items.iter().map(ActionItem::line).collect()
    }

    /// The sectioned reply: a headline over two lines, topics under `##` and bold titles, a
    /// point before any title, decisions and action items.
    #[test]
    fn a_sectioned_reply_reads_into_headline_topics_and_decisions() {
        let reply = "HEADLINE:\nThe pilot goes to 40 stores on Monday.\nAsha fixes the login first.\n\
            TOPICS:\n- A point before any title [01:00]\n\
            ## Store pilot rollout\n- Asha said 40 stores are ready [02:10]\n- Ravi wants 20 first [02:40]\n\
            **Login bug:**\n- It fails on old phones [05:00]\n\
            ## Empty topic\n\
            DECISIONS:\n- Start with 40 stores [03:00]\n\
            ACTION ITEMS:\n- Asha: Fix the login {by Friday} [05:10]\n\
            GIST:\nStore pilot and login fix";
        let read = parse(reply).unwrap();
        assert_eq!(
            read.headline.as_deref(),
            Some("The pilot goes to 40 stores on Monday. Asha fixes the login first.")
        );
        assert_eq!(read.points, ["A point before any title [01:00]"]);
        assert_eq!(
            read.topics,
            vec![
                SummaryTopic {
                    title: "Store pilot rollout".into(),
                    points: vec![
                        "Asha said 40 stores are ready [02:10]".into(),
                        "Ravi wants 20 first [02:40]".into()
                    ],
                },
                SummaryTopic {
                    title: "Login bug".into(),
                    points: vec!["It fails on old phones [05:00]".into()],
                },
            ]
        );
        assert_eq!(read.decisions, ["Start with 40 stores [03:00]"]);
        assert_eq!(
            read.action_items,
            ["Asha: Fix the login {by Friday} [05:10]"]
        );
        assert_eq!(read.gist.as_deref(), Some("Store pilot and login fix"));
    }

    /// A headline on its heading's line, and "- none" under decisions.
    #[test]
    fn a_headline_on_its_line_and_no_decisions() {
        let read = parse(
            "HEADLINE: Nothing was settled.\nTOPICS:\n## Budget\n- Costs went up [00:30]\nDECISIONS:\n- none\nACTION ITEMS:\n- none",
        )
        .unwrap();
        assert_eq!(read.headline.as_deref(), Some("Nothing was settled."));
        assert!(read.decisions.is_empty());
        assert_eq!(read.topics.len(), 1);
    }

    /// A reply with topic titles but no points says nothing.
    #[test]
    fn titles_with_no_points_are_no_summary() {
        assert_eq!(
            parse("HEADLINE:\nA call.\nTOPICS:\n## Budget\n## Hiring"),
            None
        );
    }

    /// The old format still reads: points under `SUMMARY:` with no topic.
    #[test]
    fn the_old_format_still_reads() {
        let read = parse("SUMMARY:\n- Ship on Friday\nACTION ITEMS:\n- none").unwrap();
        assert_eq!(read.points, ["Ship on Friday"]);
        assert!(read.topics.is_empty() && read.headline.is_none());
    }

    /// A summary saved before topics reads with its points; one with topics writes no empty
    /// `points` and reads back the same.
    #[test]
    fn summaries_old_and_new_read_from_the_record() {
        let old: MeetingSummary =
            serde_json::from_str(r#"{"points":["Ship"],"actionItems":[]}"#).unwrap();
        assert_eq!(old.points, ["Ship"]);
        assert!(old.topics.is_empty());
        let new = MeetingSummary {
            headline: Some("Shipped.".into()),
            topics: vec![SummaryTopic {
                title: "Release".into(),
                points: vec!["Ship".into()],
            }],
            decisions: vec!["Ship Friday".into()],
            ..MeetingSummary::default()
        };
        let json = serde_json::to_string(&new).unwrap();
        assert!(!json.contains("\"points\":[]"), "{json}");
        assert_eq!(serde_json::from_str::<MeetingSummary>(&json).unwrap(), new);
        assert_eq!(new.all_points().collect::<Vec<_>>(), ["Ship"]);
    }

    #[test]
    fn invitees_names_join_the_vocabulary_once() {
        let invitee = |name: &str| Invitee {
            name: name.into(),
            address: None,
        };
        let terms = vocabulary_with_invitees(
            vec!["Gemma".into(), "priya sharma".into()],
            &[
                invitee("Priya Sharma"),
                invitee("Rahul Verma"),
                invitee("ops@example.com"),
                invitee(" "),
            ],
        );
        assert_eq!(terms, ["Gemma", "priya sharma", "Rahul Verma"]);
    }

    /// Loose headings, any bullet, "none" skipped, bullets before a heading as points, and an
    /// action item without one.
    #[test]
    fn replies_parse_into_points_and_action_items() {
        let reply = "Intro line\n- Early point\n**SUMMARY:**\n* Budget agreed\n2) Launch moved to May\n## Action items\n1. **Asha** sends the deck\n- [ ] Book a room\n- None.\n- - none\n- Rohan: None\nNext steps:\n• Follow up\n**You**: book the room";
        let summary = parse(reply).unwrap();
        assert_eq!(
            summary.points,
            vec!["Early point", "Budget agreed", "Launch moved to May"]
        );
        assert_eq!(
            summary.action_items,
            vec![
                "Asha sends the deck",
                "Book a room",
                "Follow up",
                "You: book the room"
            ]
        );
        assert_eq!(parse("ACTION ITEMS:\n- Only an action"), None);
        assert_eq!(parse("Nothing here"), None);
    }

    /// "none [12:30]" is no item: with its time taken off, only "none" would show.
    #[test]
    fn none_citing_a_time_is_no_item() {
        let reply = "TOPICS:\n## Plan\n- Ship in May [1:00]\nDECISIONS:\n- Ship in May [1:00]\n- none [12:30]\n- None. [3:10]\nACTION ITEMS:\n- Asha: none [4:00]";
        let summary = parse(reply).unwrap();
        assert_eq!(summary.decisions, vec!["Ship in May [1:00]"]);
        assert!(summary.action_items.is_empty());
    }

    /// A point that says what has none stays; a line with no bullet after ACTION ITEMS is a
    /// task only when it says who does it first.
    #[test]
    fn a_point_may_say_none_and_a_sign_off_is_no_task() {
        let reply = "SUMMARY:\n- Decisions: none\n- None.\n- ---\nACTION ITEMS:\n- You: none\n- none:\nSpeaker 1 and Speaker 6: test the API\nLet me know if you need anything else.\n```";
        let summary = parse(reply).unwrap();
        assert_eq!(summary.points, ["Decisions: none"]);
        assert_eq!(
            summary.action_items,
            ["Speaker 1 and Speaker 6: test the API"]
        );
    }

    #[test]
    fn the_summary_reads_as_text_with_none_for_no_actions() {
        let summary = MeetingSummary {
            points: vec!["One".into()],
            action_items: vec![],
            gist: None,
            ..MeetingSummary::default()
        };
        assert_eq!(summary.text(), "Summary:\n- One\n\nAction items:\n- none");
        assert_eq!(
            serde_json::to_value(&summary).unwrap(),
            serde_json::json!({"points": ["One"], "actionItems": []})
        );
        // The gist is saved beside the points, and a summary saved without one reads.
        let with_gist = MeetingSummary {
            gist: Some("Pilot checks before production".into()),
            ..summary.clone()
        };
        let saved = serde_json::to_value(&with_gist).unwrap();
        assert_eq!(saved["gist"], "Pilot checks before production");
        assert_eq!(
            serde_json::from_value::<MeetingSummary>(saved).unwrap(),
            with_gist
        );
        let old: MeetingSummary =
            serde_json::from_value(serde_json::json!({"points": ["One"], "actionItems": []}))
                .unwrap();
        assert_eq!(old, summary);
    }

    /// The gist is the line under GIST, or after it on its own line, a final full stop and
    /// quotes taken off; one too long or naming a Speaker N is no gist, and the sections around
    /// it read as before.
    #[test]
    fn the_gist_is_read_from_its_own_line() {
        let reply = "SUMMARY:\n- Class A visits stay weekly [01:10]\nACTION ITEMS:\n- Asha: Send the list [02:00]\nGIST:\nClass A visit frequency stays the same.";
        let summary = parse(reply).unwrap();
        assert_eq!(
            summary.gist.as_deref(),
            Some("Class A visit frequency stays the same")
        );
        assert_eq!(summary.points, ["Class A visits stay weekly [01:10]"]);
        assert_eq!(summary.action_items, ["Asha: Send the list [02:00]"]);

        let inline = "SUMMARY:\n- A point\n**Gist:** \"Pilot checks before production\"\nACTION ITEMS:\n- You: Book it";
        let summary = parse(inline).unwrap();
        assert_eq!(
            summary.gist.as_deref(),
            Some("Pilot checks before production")
        );
        assert_eq!(summary.action_items, ["You: Book it"]);

        for (gist, read) in [
            (
                "- Office chair stock, prices and discounts",
                Some("Office chair stock, prices and discounts"),
            ),
            ("Speaker 1 confirms the chair prices", None),
            ("One two three four five six seven eight nine", None),
            ("", None),
        ] {
            let summary = parse(&format!("SUMMARY:\n- A point\nGIST:\n{gist}")).unwrap();
            assert_eq!(summary.gist.as_deref(), read, "{gist}");
        }
        assert_eq!(parse("SUMMARY:\n- A point").unwrap().gist, None);
        assert_eq!(
            clean_gist("Gist: Quick chat about items and prices."),
            Some("Quick chat about items and prices".into())
        );
    }

    /// A saved summary's gist is asked from its title and points alone.
    #[test]
    fn a_saved_summarys_gist_is_asked_from_its_title_and_points() {
        let summary = MeetingSummary {
            points: vec![
                "Class A stays weekly.".into(),
                "Class B moves to monthly.".into(),
            ],
            action_items: vec!["Asha: Send the list".into()],
            gist: None,
            ..MeetingSummary::default()
        };
        let asked = gist_prompt(Some("Beat Plan Review"), &summary);
        assert!(asked.system.contains(meeting::GIST), "{}", asked.system);
        assert!(asked.user.contains(
            "Title: Beat Plan Review\n\nSummary:\n- Class A stays weekly.\n- Class B moves to monthly."
        ));
        assert!(!asked.user.contains("Send the list"));
        assert_eq!(asked.response_tokens, GIST_TOKENS);
        assert!(!gist_prompt(None, &summary).user.contains("Title:"));
    }

    #[test]
    fn chunks_split_at_line_ends_and_cut_a_long_line() {
        assert_eq!(chunks("aa\nbb\ncc", 5), vec!["aa\nbb", "cc"]);
        assert_eq!(chunks("abcdefgh\nij", 3), vec!["abc", "def", "gh", "ij"]);
        assert_eq!(chunks("abcdefgh\ni", 4), vec!["abcd", "efgh", "i"]);
        assert_eq!(chunks("x\n\n  ", 10), vec!["x\n\n  "]);
        assert!(chunks("\n", 10).is_empty());
        // Clusters, not bytes: five flags fit a limit of five.
        let flags = "🇮🇳".repeat(5);
        assert_eq!(chunks(&flags, 5), vec![flags.clone()]);
    }

    /// A title too long is asked for once more, told what it wrote; when that one is too long
    /// too, why there is none quotes both replies.
    #[test]
    fn a_title_too_long_is_asked_for_once_more() {
        let ask_title = |replies: [&str; 2]| {
            let text = "[00:05] Elena: The kitchen tap repair is booked for the Monday \
                        slot and has to move to Friday. "
                .repeat(4);
            let mut asked: Vec<String> = Vec::new();
            let mut ask = |p: &MeetingPrompt| -> Result<String, SummaryError> {
                asked.push(p.system.clone());
                Ok(replies[(asked.len() - 1).min(1)].to_owned())
            };
            let mut asker = Asker {
                ask: &mut ask,
                fits: &|_| true,
                part_limit: CHUNK_LIMIT,
                model: "test",
                wait: &mut |_| {},
                waited: 0.0,
                place: None,
            };
            let title = title(&mut asker, &text, &[], false);
            (title, asked)
        };
        let long = "Elena: Kitchen tap repair moved from Monday to Friday slot";
        let (title, asked) = ask_title(["Elena: Kitchen tap repair Friday", long]);
        assert_eq!(title.as_deref(), Ok("Elena: Kitchen tap repair Friday"));
        assert_eq!(asked.len(), 1, "a short title is asked for once");

        let (title, asked) = ask_title([long, "Elena: Kitchen tap repair Friday"]);
        assert_eq!(title.as_deref(), Ok("Elena: Kitchen tap repair Friday"));
        assert_eq!(asked.len(), 2);
        assert!(asked[1].contains(meeting::TITLE));
        assert!(asked[1].contains(&format!("\"{long}\"")), "{}", asked[1]);

        let (title, asked) = ask_title([long, &format!("**Title:** {long}")]);
        assert_eq!(asked.len(), 2, "asked once more, never twice");
        assert_eq!(
            title,
            Err(format!(
                "the replies were not a short title: \"{long}\", then \"{long}\""
            ))
        );
    }

    #[test]
    fn titles_are_one_short_line() {
        assert_eq!(
            clean_title("\n Title: \u{201C}Budget review.\u{201D}\nmore").as_deref(),
            Some("Budget review")
        );
        assert_eq!(
            clean_title("**Q3 planning**").as_deref(),
            Some("Q3 planning")
        );
        assert_eq!(clean_title("one two three four five six seven"), None);
        assert_eq!(clean_title("  \n"), None);
        assert_eq!(
            clean_title("**Title:** Weekly Sync").as_deref(),
            Some("Weekly Sync")
        );
    }

    #[test]
    fn a_reply_echoing_the_prompt_or_running_on_is_refused() {
        assert_eq!(
            checked_reply("<<<TRANSCRIPT\nfine\nTRANSCRIPT", "a b").unwrap(),
            "fine"
        );
        let long = "word ".repeat(40);
        assert_eq!(
            checked_reply(&long, "one two three"),
            Err(SummaryError::Runaway)
        );
    }

    #[test]
    fn the_persons_notes_lead_the_summary_source() {
        assert_eq!(
            summary_source(" t ", Some(" n ")),
            "My notes:\nn\n\nTranscript:\nt"
        );
        assert_eq!(summary_source("t", Some("  ")), "t");
    }

    fn turns() -> Vec<LabeledTurn> {
        ["you", "them"]
            .iter()
            .enumerate()
            .map(|(i, id)| LabeledTurn {
                label: i as u32,
                speaker_id: (*id).to_owned(),
                start: i as f64,
                end: i as f64 + 1.0,
                text: "we should ship the build on friday".to_owned(),
                track: if i == 0 {
                    TurnTrack::You
                } else {
                    TurnTrack::Them
                },
                source: None,
            })
            .collect()
    }

    /// The summary, then the title from it, and nothing about each speaker; a per-minute limit
    /// is waited out and named in the note.
    #[test]
    fn a_write_up_asks_for_the_summary_and_the_title() {
        let text = "[00:00] You: we should ship the build on friday. ".repeat(6);
        let turns = turns();
        let model = MeetingModel::pass_through();
        let mut asked = Vec::new();
        let mut titled = String::new();
        let mut limited = false;
        let mut ask = |p: &MeetingPrompt| -> Result<String, SummaryError> {
            asked.push(p.system.clone());
            if p.system.contains(meeting::TITLE) {
                titled = p.user.clone();
                return Ok("Title: Friday release".into());
            }
            if p.system.contains(meeting::SUMMARY) {
                if !limited {
                    limited = true;
                    return Err(SummaryError::RateLimited {
                        place: "Groq".into(),
                        model: "m".into(),
                        retry_after: 4.0,
                    });
                }
                return Ok(
                    "SUMMARY:\n- Ship on Friday\nACTION ITEMS:\n- You build it\nGIST:\nThe Friday release plan".into(),
                );
            }
            panic!("only a summary and a title are asked for: {}", p.system)
        };
        let mut waits = Vec::new();
        let mut seen = 0;
        let (write_up, run) = write_up(
            WriteUpSource {
                text: &text,
                notes: None,
                note_lines: None,
                said: &[],
                turns: &turns,
                title_may_be_written: true,
                vocabulary: &["Kubernetes".to_owned()],
                day: None,
            },
            &model,
            Ok(()),
            &|_| true,
            CHUNK_LIMIT,
            &mut ask,
            &mut |s| waits.push(s),
            &mut |_| seen += 1,
        );
        assert_eq!(write_up.title.as_deref(), Some("Friday release"));
        assert!(
            titled.contains("- Ship on Friday") && !titled.contains("[00:00]"),
            "the title is written from the summary: {titled}"
        );
        let summary = write_up.summary.unwrap();
        assert_eq!(lines(&summary.action_items), ["You build it"]);
        assert_eq!(summary.gist.as_deref(), Some("The Friday release plan"));
        assert_eq!(waits, vec![5.0]);
        assert_eq!(seen, 2);
        assert_eq!(asked.len(), 3, "the summary twice, then the title");
        assert!(asked[0].contains("Kubernetes"));
        assert_eq!(run.outcome, Outcome::Ran);
        assert_eq!(
            run.note.as_deref(),
            Some("after waiting 5 s for Groq\u{2019}s per-minute limit")
        );
    }

    fn turn(label: u32, at: usize, text: &str) -> LabeledTurn {
        LabeledTurn {
            label,
            speaker_id: if label == 0 { "you" } else { "them" }.to_owned(),
            start: at as f64,
            end: at as f64 + 1.0,
            text: text.to_owned(),
            track: if label == 0 {
                TurnTrack::You
            } else {
                TurnTrack::Them
            },
            source: None,
        }
    }

    /// Writes up `turns` with a summary of `actions`.
    fn write_up_of(turns: &[LabeledTurn], actions: &str) -> MeetingWriteUp {
        let text = transcript::render(turns, &std::collections::HashMap::new());
        let mut ask = |p: &MeetingPrompt| -> Result<String, SummaryError> {
            Ok(
                if p.system.contains(meeting::SUMMARY) || p.system.contains(meeting::COMBINE) {
                    format!("SUMMARY:\n- The orders API works\nACTION ITEMS:\n{actions}")
                } else {
                    "Title: Orders API".to_owned()
                },
            )
        };
        let (write_up, _) = write_up(
            WriteUpSource {
                text: &text,
                notes: None,
                note_lines: None,
                said: &[],
                turns,
                title_may_be_written: true,
                vocabulary: &[],
                // Monday 2 Nov 2026.
                day: Some(crate::time::days_from_civil(2026, 11, 2)),
            },
            &MeetingModel::pass_through(),
            Ok(()),
            &|_| true,
            CHUNK_LIMIT,
            &mut ask,
            &mut |_| {},
            &mut |_| {},
        );
        write_up
    }

    /// `seconds` spoken by each label in turn, as one turn each.
    fn spoken(seconds: &[(u32, f64)]) -> Vec<LabeledTurn> {
        let mut at = 0.0;
        seconds
            .iter()
            .map(|&(label, length)| {
                let said = "we should ship the build on friday and test the orders api first. ";
                let mut turn = turn(label, 0, &said.repeat(4));
                (turn.start, turn.end) = (at, at + length);
                at += length;
                turn
            })
            .collect()
    }

    /// A talk is three or more speakers, one holding at least 60% of the time spoken; a call
    /// between two never is, however one-sided.
    #[test]
    fn only_a_meeting_where_one_person_gave_a_talk_is_a_talk() {
        assert!(is_talk(&spoken(&[
            (1, 700.0),
            (0, 100.0),
            (2, 100.0),
            (3, 100.0)
        ])));
        assert!(
            !is_talk(&spoken(&[(1, 900.0), (0, 100.0)])),
            "a call between two"
        );
        assert!(
            !is_talk(&spoken(&[(1, 400.0), (0, 300.0), (2, 300.0)])),
            "several talking in turn"
        );
        assert!(
            !is_talk(&spoken(&[(1, 700.0), (0, 300.0), (2, 0.0)])),
            "a speaker with no time spoken is not counted"
        );
        assert!(!is_talk(&[]));
    }

    /// The summary request asks for a Q&A section only when one person gave a talk.
    #[test]
    fn only_a_talk_is_asked_for_a_q_and_a_section() {
        let asked = |turns: &[LabeledTurn]| -> bool {
            let text = transcript::render(turns, &std::collections::HashMap::new());
            let mut questions = None;
            let mut ask = |p: &MeetingPrompt| -> Result<String, SummaryError> {
                if p.system.contains(meeting::SUMMARY) {
                    questions = Some(p.system.contains(meeting::QUESTIONS));
                    Ok(
                        "TOPICS:\n## Orders API\n- The orders API works\nACTION ITEMS:\n- none"
                            .to_owned(),
                    )
                } else {
                    Ok("Title: Orders API".to_owned())
                }
            };
            write_up(
                WriteUpSource {
                    text: &text,
                    notes: None,
                    note_lines: None,
                    said: &[],
                    turns,
                    title_may_be_written: true,
                    vocabulary: &[],
                    day: None,
                },
                &MeetingModel::pass_through(),
                Ok(()),
                &|_| true,
                CHUNK_LIMIT,
                &mut ask,
                &mut |_| {},
                &mut |_| {},
            );
            questions.expect("a summary was asked for")
        };
        assert!(asked(&spoken(&[
            (1, 700.0),
            (0, 100.0),
            (2, 100.0),
            (3, 100.0)
        ])));
        assert!(!asked(&spoken(&[(1, 600.0), (0, 400.0)])));
    }

    /// The Q&A rule shows its line's shape with slots, never names a model could copy as a
    /// question someone asked.
    #[test]
    fn the_q_and_a_rule_gives_no_names_to_copy() {
        assert!(meeting::QUESTIONS.contains("\"## Q&A\""));
        for name in ["Ravi", "Asha", "pilot", "Monday"] {
            assert!(!meeting::QUESTIONS.contains(name), "{name}");
        }
        for (task, rules) in [
            (meeting::SUMMARY, meeting::QUESTIONS),
            (meeting::COMBINE, meeting::COMBINE_QUESTIONS),
        ] {
            assert!(!task.contains("Q&A"), "{task}");
            assert_eq!(meeting::for_talk(task, rules, false), task);
            assert!(meeting::for_talk(task, rules, true).ends_with(rules));
        }
    }

    /// The forms a model writes action items in.
    #[test]
    fn owners_are_written_first_in_one_form() {
        let speakers = speakers_in(
            "[00:00] You: hi\n[00:05] Speaker 1: ok\n[1:02:03] Asha Rao: yes\n[00:09] You: so",
        );
        assert_eq!(speakers, ["You", "Speaker 1", "Asha Rao"]);
        let cases = [
            (
                "Check if the job is already finished (You)",
                "You: Check if the job is already finished",
            ),
            (
                "Check the greenhouse and seed tray (Speaker 1).",
                "Speaker 1: Check the greenhouse and seed tray.",
            ),
            (
                "Meera to be asked for spare keys (Speaker 2)",
                "Speaker 2: Meera to be asked for spare keys",
            ),
            (
                "speaker 2: meet with the choir on Thursday.",
                "Speaker 2: Meet with the choir on Thursday.",
            ),
            (
                "Test the new oven timer (owner: Speaker 1)",
                "Speaker 1: Test the new oven timer",
            ),
            (
                "Share the results - Speaker 2",
                "Speaker 2: Share the results",
            ),
            ("You \u{2014} book the room", "You: Book the room"),
            (
                "Speaker 1 and Speaker 6 to water all plants in pots",
                "Speaker 1 and Speaker 6: Water all plants in pots",
            ),
            ("You will send the deck", "You: Send the deck"),
            (
                "Speaker 1: Will finish building the shed in the next 3-4 days.",
                "Speaker 1: Finish building the shed in the next 3-4 days.",
            ),
            ("Send the invoice (Asha)", "Asha: Send the invoice"),
            (
                "Send the quote (asha rao, you)",
                "Asha Rao and You: Send the quote",
            ),
            ("you - iOS build", "You: iOS build"),
            // Already in the one form, or naming no speaker: as written.
            (
                "Kiran: Add plant labels to the tray.",
                "Kiran: Add plant labels to the tray.",
            ),
            (
                "Update the library opening hours.",
                "Update the library opening hours.",
            ),
            ("Fix the login bug (Urgent)", "Fix the login bug (Urgent)"),
            ("Send the deck (by Friday)", "Send the deck (by Friday)"),
            (
                "Talk to Leela about the tickets",
                "Talk to Leela about the tickets",
            ),
        ];
        for (item, expected) in cases {
            assert_eq!(owner_first(item, &speakers), expected, "{item}");
        }
    }

    /// An owner the model spells its own way before the colon is the one speaker it shares a name
    /// with, as the transcript spells them; two speakers sharing it, or a phrase too long for a
    /// name, leave the item as it is.
    #[test]
    fn an_owner_spelled_another_way_is_the_speaker_it_names() {
        let speakers: Vec<String> = ["You", "Rohan", "Tarun", "ELENA MARIA COSTA", "Asha Rao"]
            .map(str::to_owned)
            .to_vec();
        let cases = [
            (
                "Velmora's-Tarun: Share example recipes.",
                "Tarun: Share example recipes.",
            ),
            (
                "Elna Maria Costa: Give the picnic date by Monday",
                "ELENA MARIA COSTA: Give the picnic date by Monday",
            ),
            ("Ms. Rao: Send the invoice", "Asha Rao: Send the invoice"),
            (
                "Tarun and Rohan: Test the oven",
                "Tarun and Rohan: Test the oven",
            ),
            (
                "Rohan, Tarun's team: Test the oven",
                "Rohan, Tarun's team: Test the oven",
            ),
            (
                "Ask the team at Rohan's office: tomorrow",
                "Ask the team at Rohan's office: tomorrow",
            ),
            ("Note: Speaker 2 joined late", "Note: Speaker 2 joined late"),
        ];
        for (item, expected) in cases {
            assert_eq!(owner_first(item, &speakers), expected, "{item}");
        }
        let items = [
            "Velmora's-Tarun: Share example recipes",
            "Maria Costa: Upload the build",
        ]
        .map(str::to_owned);
        let owners: Vec<Option<String>> = items
            .iter()
            .map(|item| owner_and_task(item, &speakers).0)
            .collect();
        assert_eq!(
            owners,
            [Some("Tarun".into()), Some("ELENA MARIA COSTA".into())]
        );
    }

    /// An item is held to the lines it cites, and shown without their times.
    #[test]
    fn a_cited_item_is_held_to_its_lines() {
        let turns = [
            turn(1, 60, "ten seconds a bead, so twenty five hundred beads"),
            turn(
                2,
                65,
                "that is pachchis hazaar seconds, roughly four hundred minutes",
            ),
            turn(0, 600, "let me ask Nani for a faster way"),
            turn(2, 900, "I will send the deck by two"),
        ];
        let write_up = write_up_of(
            &turns,
            "- Speaker 2: Ask Nani for a faster way [10:00]\n\
             - Speaker 2: Send the deck by 2 PM [15:00]\n\
             - Speaker 1: String 2,500 beads in 400 minutes [01:00, 01:05]\n\
             - Speaker 1: String 25,000 beads in 640 minutes [01:00, 01:05]\n\
             - Speaker 1: Call the 3 neighbours [10:00]",
        );
        assert_eq!(
            lines(&write_up.summary.unwrap().action_items),
            [
                "You: Ask Nani for a faster way",
                "Speaker 2: Send the deck by 2 PM",
                "Speaker 1: String 2,500 beads in 400 minutes",
            ]
        );
    }

    /// The prompt's example task copied back is left out, with a second bullet or without, when
    /// no one spoke of a file; a doubled bullet on a real task is taken off, so it is kept once.
    #[test]
    fn the_prompts_example_task_is_no_task_of_the_call() {
        let turns = [
            turn(
                0,
                60,
                "I will draw up the flower bed today and share it with the team",
            ),
            turn(
                1,
                120,
                "okay and the planting starts on the fifteenth with the children in Pune",
            ),
            turn(
                0,
                180,
                "good, then we review the tool list after the planting",
            ),
        ];
        let write_up = write_up_of(
            &turns,
            "- You: Draw up the flower bed [01:00]\n\
             - - You: Draw up the flower bed [01:00]\n\
             - Asha: Send the file [12:30]\n\
             - - You: Send the file [12:30, 14:02] (Note: from the template)",
        );
        assert_eq!(
            lines(&write_up.summary.unwrap().action_items),
            ["You: Draw up the flower bed"]
        );
        let said = grounding::lines(
            "[01:00] You: I'll send you the file tonight\n[12:30] Meera: her profile is ready",
        );
        let at = |times: &[u32]| grounding::near(&said, times);
        assert!(!grounding::copied_from_prompt(
            "You: Send the file",
            &at(&[60])
        ));
        assert!(grounding::copied_from_prompt(
            "You: Send the file",
            &at(&[750])
        ));
        assert!(grounding::copied_from_prompt("Asha: Send the file", &[]));
    }

    /// Each action item is saved as its task, who does it and the day the words someone said
    /// name, held to its lines like any other; words that name no day give it none.
    #[test]
    fn action_items_are_saved_with_owner_and_due_day() {
        let turns = [
            turn(
                0,
                60,
                "I will send the deck by Friday once the photos from the fair are in",
            ),
            turn(
                1,
                120,
                "and I will build the bookshelf after the party, with the old wood from Pune",
            ),
            turn(
                0,
                180,
                "good, then we look at the paint colours in the next call",
            ),
        ];
        let write_up = write_up_of(
            &turns,
            "- You to send the deck {by Friday} [01:00]\n\
             - Speaker 1: Build the bookshelf {after the party} [02:00]",
        );
        let items = write_up.summary.unwrap().action_items;
        let shown: Vec<(Option<&str>, &str, Option<&str>, bool)> = items
            .iter()
            .map(|i| {
                (
                    i.owner.as_deref(),
                    i.text.as_str(),
                    i.due.as_deref(),
                    i.done,
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                (Some("You"), "Send the deck", Some("2026-11-06"), false),
                (
                    Some("Speaker 1"),
                    "Build the bookshelf (after the party)",
                    None,
                    false
                ),
            ]
        );
    }

    /// Owners named four ways in one reply come out in one, for the window, `utter meeting show`
    /// and the Markdown alike.
    #[test]
    fn a_reply_naming_owners_four_ways_comes_out_in_one_form() {
        let turns = [
            turn(0, 0, "can you check the seed tray for the new greenhouse"),
            turn(1, 5, "yes I will check it and test the new oven timer"),
            turn(2, 10, "I will meet with the choir on Thursday about it"),
            turn(0, 15, "good, and I will follow up with Meera on the keys"),
        ];
        let write_up = write_up_of(
            &turns,
            "- Check the seed tray (Speaker 1)\n\
             - Speaker 2: Meet with the choir on Thursday.\n\
             - **You**: follow up with Meera\n\
             - Test the oven timer - Speaker 1\n\
             - Update the library opening hours",
        );
        assert_eq!(
            lines(&write_up.summary.unwrap().action_items),
            [
                "Speaker 1: Check the seed tray",
                "Speaker 2: Meet with the choir on Thursday.",
                "You: Follow up with Meera",
                "Speaker 1: Test the oven timer",
                "Update the library opening hours",
            ]
        );
    }

    #[test]
    fn a_short_transcript_is_skipped_and_a_failed_model_sends_nothing() {
        let model = MeetingModel::pass_through();
        let mut ask =
            |_: &MeetingPrompt| -> Result<String, SummaryError> { panic!("nothing is sent") };
        let source = |text| WriteUpSource {
            text,
            notes: None,
            note_lines: None,
            said: &[],
            turns: &[],
            title_may_be_written: true,
            vocabulary: &[],
            day: None,
        };
        let (_, run) = write_up(
            source("hi"),
            &model,
            Ok(()),
            &|_| true,
            CHUNK_LIMIT,
            &mut ask,
            &mut |_| {},
            &mut |_| {},
        );
        assert_eq!(run.outcome, Outcome::Skipped);
        let long = "x".repeat(300);
        let (_, run) = write_up(
            source(&long),
            &model,
            Err("No API key for Groq.".into()),
            &|_| true,
            CHUNK_LIMIT,
            &mut ask,
            &mut |_| {},
            &mut |_| {},
        );
        assert_eq!(run.outcome, Outcome::Failed);
        assert_eq!(run.note.as_deref(), Some("No API key for Groq."));
    }

    /// With no summary, the title is written from the transcript.
    #[test]
    fn a_failed_summary_fails_the_run_and_a_bad_title_is_noted() {
        let text = "x ".repeat(150);
        let model = MeetingModel::pass_through();
        let mut titled = String::new();
        let mut ask = |p: &MeetingPrompt| -> Result<String, SummaryError> {
            if p.system.contains(meeting::TITLE) {
                titled = p.user.clone();
                Ok("far too many words for any title at all".into())
            } else {
                Err(SummaryError::Failed("the provider is down".into()))
            }
        };
        let (write_up, run) = write_up(
            WriteUpSource {
                text: &text,
                notes: None,
                note_lines: None,
                said: &[],
                turns: &[],
                title_may_be_written: true,
                vocabulary: &[],
                day: None,
            },
            &model,
            Ok(()),
            &|_| true,
            CHUNK_LIMIT,
            &mut ask,
            &mut |_| {},
            &mut |_| {},
        );
        assert_eq!(write_up.title, None);
        assert!(titled.contains("x x x"), "{titled}");
        assert_eq!(run.outcome, Outcome::Failed);
        assert_eq!(run.note.as_deref(), Some("the provider is down"));
    }

    fn note(text: &str, at: Option<f64>) -> NoteLine {
        NoteLine {
            text: text.to_owned(),
            at,
            filled: None,
        }
    }

    /// Twelve lines said ten seconds apart, You and Priya in turn.
    fn said() -> Vec<SaidLine> {
        (0..12)
            .map(|i| SaidLine {
                at: f64::from(i * 10),
                end: f64::from(i * 10 + 5),
                speaker: if i % 2 == 0 { "You" } else { "Priya" }.to_owned(),
                text: format!("we move the launch to friday, line {i}"),
            })
            .collect()
    }

    /// Writes up a long enough meeting with `lines` as its notes through `ask`, summary first.
    fn write_notes(
        lines: &[NoteLine],
        ask: &mut dyn FnMut(&MeetingPrompt) -> Result<String, SummaryError>,
    ) -> (MeetingWriteUp, MeetingStageRun) {
        let text = "[00:00] You: we should ship the build on friday. ".repeat(6);
        let said = said();
        let mut answer = |p: &MeetingPrompt| {
            if p.system.contains(meeting::NOTES) {
                return ask(p);
            }
            if p.system.contains(meeting::SUMMARY) {
                return Ok("SUMMARY:\n- Ship on Friday\nACTION ITEMS:\n- none".into());
            }
            Ok("Title: Launch".into())
        };
        write_up(
            WriteUpSource {
                text: &text,
                notes: None,
                note_lines: Some(lines),
                said: &said,
                turns: &[],
                title_may_be_written: true,
                vocabulary: &[],
                day: None,
            },
            &MeetingModel::pass_through(),
            Ok(()),
            &|_| true,
            CHUNK_LIMIT,
            &mut answer,
            &mut |_| {},
            &mut |_| {},
        )
    }

    /// A meeting with Devanagari in its transcript or notes has the Hinglish rules after its
    /// title, summary and notes tasks; one without has none.
    #[test]
    fn devanagari_brings_the_hinglish_rules() {
        let systems = |text: &str, notes: Option<&str>| {
            let said = said();
            let lines = [note("launch fri", Some(12.0))];
            let mut asked = Vec::new();
            let mut ask = |p: &MeetingPrompt| -> Result<String, SummaryError> {
                asked.push(p.system.clone());
                Ok(if p.system.contains(meeting::SUMMARY) {
                    "SUMMARY:\n- Ship on Friday\nACTION ITEMS:\n- none"
                } else if p.system.contains(meeting::NOTES) {
                    "The launch moves to Friday."
                } else {
                    "Title: Launch"
                }
                .into())
            };
            write_up(
                WriteUpSource {
                    text,
                    notes,
                    note_lines: Some(&lines),
                    said: &said,
                    turns: &turns(),
                    title_may_be_written: true,
                    vocabulary: &[],
                    day: None,
                },
                &MeetingModel::pass_through(),
                Ok(()),
                &|_| true,
                CHUNK_LIMIT,
                &mut ask,
                &mut |_| {},
                &mut |_| {},
            );
            asked
        };
        let has = |system: &String| system.contains(meeting::HINGLISH);
        let hindi = "[00:00] You: ठीक है, launch friday को करेंगे। ".repeat(6);
        let english = "[00:00] You: we should ship the build on friday. ".repeat(6);
        // The summary, the title, then the note.
        let with: Vec<bool> = systems(&hindi, None).iter().map(has).collect();
        assert_eq!(with, [true, true, true]);
        assert!(!systems(&english, None).iter().any(has));
        assert_eq!(
            systems(&english, Some("कल तक deck"))
                .iter()
                .filter(|s| has(s))
                .count(),
            3,
            "a note in Devanagari is enough"
        );
    }

    /// A long meeting whose summary requests are answered by `answer`, its part replies
    /// marked by the part's first line; the write-up and its run.
    fn long_write_up(
        answer: &mut dyn FnMut(&MeetingPrompt) -> Result<String, SummaryError>,
    ) -> (MeetingWriteUp, MeetingStageRun) {
        let text: String = (0..3 * CHUNK_LIMIT / 40)
            .map(|i| format!("[{:02}:{:02}] You: we ship part {i}\n", i / 60, i % 60))
            .collect();
        write_up(
            WriteUpSource {
                text: &text,
                notes: None,
                note_lines: None,
                said: &[],
                turns: &[],
                title_may_be_written: false,
                vocabulary: &[],
                day: None,
            },
            &MeetingModel::pass_through(),
            Ok(()),
            &|_| true,
            CHUNK_LIMIT,
            answer,
            &mut |_| {},
            &mut |_| {},
        )
    }

    /// A model that reads a whole meeting gets a long call in one request, with no merge.
    #[test]
    fn a_whole_meeting_model_reads_a_long_call_at_once() {
        let text: String = (0..3 * CHUNK_LIMIT / 40)
            .map(|i| format!("[{:02}:{:02}] You: we ship part {i}\n", i / 60, i % 60))
            .collect();
        let mut summaries = 0;
        let mut ask = |p: &MeetingPrompt| -> Result<String, SummaryError> {
            assert!(!p.system.contains(meeting::COMBINE));
            if p.system.contains(meeting::SUMMARY) {
                summaries += 1;
                return Ok("TOPICS:\n## Shipping\n- All shipped\nACTION ITEMS:\n- none".into());
            }
            Ok("Shipping".into())
        };
        let (write_up, _) = write_up(
            WriteUpSource {
                text: &text,
                notes: None,
                note_lines: None,
                said: &[],
                turns: &[],
                title_may_be_written: false,
                vocabulary: &[],
                day: None,
            },
            &MeetingModel::pass_through(),
            Ok(()),
            &|_| true,
            WHOLE_MEETING_LIMIT,
            &mut ask,
            &mut |_| {},
            &mut |_| {},
        );
        assert_eq!(summaries, 1);
        assert_eq!(write_up.summary.unwrap().topics.len(), 1);
    }

    /// A part whose reply is cut off is asked again in halves, and the summary is written.
    #[test]
    fn a_part_cut_off_is_asked_again_in_halves() {
        let mut asked = Vec::new();
        let (write_up, run) = long_write_up(&mut |p| {
            asked.push(character_count(&p.user));
            if p.system.contains(meeting::SUMMARY)
                && p.user.contains("we ship part 0\n")
                && character_count(&p.user) > CHUNK_LIMIT / 2 + 200
            {
                return Err(SummaryError::CutOff);
            }
            Ok("SUMMARY:\n- Ship it\nACTION ITEMS:\n- none".into())
        });
        assert!(write_up.summary.is_some());
        assert_eq!(run.outcome, Outcome::Ran);
        assert_eq!(run.note, None);
        assert!(asked.len() > 4, "{asked:?}");
    }

    /// A part that cannot be summarized even in halves is left out and named in the run's note;
    /// the rest is still summarized.
    #[test]
    fn a_part_that_never_reads_is_left_out_and_noted() {
        let (write_up, run) = long_write_up(&mut |p| {
            if p.system.contains(meeting::SUMMARY) && p.user.contains("we ship part 0\n") {
                return Ok("I cannot help with that.".into());
            }
            Ok("SUMMARY:\n- Ship it\nACTION ITEMS:\n- none".into())
        });
        assert!(write_up.summary.is_some());
        assert_eq!(run.outcome, Outcome::Ran);
        assert_eq!(
            run.note.as_deref(),
            Some("One part of the call could not be summarized and is missing from the summary.")
        );
    }

    /// A long call's merges read the parts' headlines, topics and decisions but never their
    /// tasks, so they shrink to one summary however many tasks the parts list, and keep every
    /// point the merge writes, topic by topic; every part's tasks are kept in order, a repeat
    /// once, and none a merge makes up.
    #[test]
    fn a_long_call_merges_its_points_and_keeps_every_task() {
        let text: String = (0..10 * CHUNK_LIMIT / 40)
            .map(|i| format!("[{:02}:{:02}] You: we ship part {i}\n", i / 60, i % 60))
            .collect();
        let mut parts = Vec::new();
        let mut merges = 0;
        let mut ask = |p: &MeetingPrompt| -> Result<String, SummaryError> {
            if p.system.contains(meeting::COMBINE) {
                merges += 1;
                assert!(!p.user.contains("Ship part"), "{}", p.user);
                assert!(!p.user.contains("gist"), "{}", p.user);
                assert!(p.user.contains("## Shipping"), "{}", p.user);
                let points: String = (1..=10).map(|n| format!("- Shipped {n}\n")).collect();
                return Ok(format!(
                    "HEADLINE:\nEvery part shipped\nTOPICS:\n## Shipping\n{points}DECISIONS:\n- none\nACTION ITEMS:\n- You: Invent\nGIST:\nShipping every part, merge {merges}"
                ));
            }
            if p.system.contains(meeting::SUMMARY) {
                let first = p.user.split("we ship part ").nth(1).unwrap_or_default();
                let n: String = first.chars().take_while(char::is_ascii_digit).collect();
                parts.push(n.clone());
                return Ok(format!(
                    "HEADLINE:\nPart {n} shipped\nTOPICS:\n## Shipping\n- Part {n} shipped\nACTION ITEMS:\n- You: Ship part {n}\n- You: Tell the team.\nGIST:\nPart {n} gist"
                ));
            }
            Ok("Shipping".into())
        };
        let (write_up, run) = write_up(
            WriteUpSource {
                text: &text,
                notes: None,
                note_lines: None,
                said: &[],
                turns: &[],
                title_may_be_written: false,
                vocabulary: &[],
                day: None,
            },
            &MeetingModel::pass_through(),
            Ok(()),
            &|_| true,
            CHUNK_LIMIT,
            &mut ask,
            &mut |_| {},
            &mut |_| {},
        );
        assert_eq!(run.outcome, Outcome::Ran, "{:?}", run.note);
        assert!(parts.len() > 5, "{parts:?}");
        assert!(merges >= 1);
        let summary = write_up.summary.unwrap();
        let ten: Vec<String> = (1..=10).map(|n| format!("Shipped {n}")).collect();
        assert_eq!(summary.headline.as_deref(), Some("Every part shipped"));
        assert_eq!(
            summary.topics,
            vec![SummaryTopic {
                title: "Shipping".into(),
                points: ten
            }]
        );
        assert!(summary.points.is_empty());
        // The whole meeting's gist is the last merge's, not a part's.
        assert_eq!(
            summary.gist,
            Some(format!("Shipping every part, merge {merges}"))
        );
        let mut tasks: Vec<String> = parts
            .iter()
            .map(|n| format!("You: Ship part {n}"))
            .collect();
        tasks.insert(1, "You: Tell the team.".into());
        assert_eq!(lines(&summary.action_items), tasks);
    }

    /// Parts too wordy to merge are kept one after the other, rather than lost.
    #[test]
    fn a_merge_that_does_not_shrink_keeps_the_parts() {
        let long_point = "a point that runs on ".repeat(CHUNK_LIMIT / 20);
        let (write_up, run) =
            long_write_up(&mut |_| Ok(format!("SUMMARY:\n- {long_point}\nACTION ITEMS:\n- none")));
        assert!(write_up.summary.unwrap().points.len() > 1);
        assert_eq!(run.outcome, Outcome::Ran);
        assert!(run.note.unwrap().contains(PARTS_APART));
    }

    /// A merge cut off once is asked again whole; cut off twice, the parts' topics, decisions and
    /// tasks are all kept.
    #[test]
    fn a_merge_cut_off_is_asked_again_and_then_the_parts_are_kept() {
        for cut_off in [1, 2] {
            let (mut merges, mut part) = (0, 0);
            let (write_up, run) = long_write_up(&mut |p| {
                if p.system.contains(meeting::COMBINE) {
                    merges += 1;
                    if merges <= cut_off {
                        return Err(SummaryError::CutOff);
                    }
                    return Ok("HEADLINE:\nAll\nTOPICS:\n## Merged\n- Done".into());
                }
                if p.system.contains(meeting::SUMMARY) {
                    part += 1;
                    return Ok(format!(
                        "HEADLINE:\nHead {part}\nTOPICS:\n## Topic {part}\n- Point\nDECISIONS:\n- Go\nACTION ITEMS:\n- You: Task {part}"
                    ));
                }
                Ok("Shipping".into())
            });
            assert_eq!(merges, 2);
            assert!(part >= 2);
            let summary = write_up.summary.unwrap();
            assert_eq!(summary.action_items.len(), part);
            if cut_off == 1 {
                assert_eq!(summary.topics.len(), 1);
                assert_eq!(run.note, None);
            } else {
                assert_eq!(summary.topics.len(), part);
                assert_eq!(summary.decisions, ["Go"]);
                assert!(summary.headline.unwrap().starts_with("Head 1. Head 2."));
                assert_eq!(run.note.as_deref(), Some(PARTS_APART));
            }
        }
    }

    /// A task given to the wrong person is given to the one who said it, by first name too.
    #[test]
    fn a_wrong_owner_named_by_first_name_is_corrected() {
        let speakers = ["Meera Nair".to_owned(), "Arjun Rao".to_owned()];
        let owner = |text: &str| {
            let said = [Line {
                at: 750,
                speaker: "Meera Nair".into(),
                text: text.into(),
            }];
            let part = SummaryReply {
                action_items: vec!["Arjun: Send the deck [12:30]".into()],
                ..SummaryReply::default()
            };
            let part = grounded(part, &said, &speakers);
            tasks::read_item(&part.action_items[0], &speakers, None).owner
        };
        assert_eq!(owner("I will send the deck").as_deref(), Some("Meera Nair"));
        assert_eq!(
            owner("Arjun will send the deck").as_deref(),
            Some("Arjun Rao")
        );
    }

    #[test]
    fn a_first_name_two_speakers_share_names_neither() {
        let speakers = ["Amit Shah".to_owned(), "Amit Rao".to_owned()];
        let (owner, text) = owner_and_task("Amit: Send the deck", &speakers);
        assert_eq!((owner, text.as_str()), (None, "Amit: Send the deck"));
        let speakers = ["Amit Shah".to_owned(), "Amit".to_owned()];
        let (owner, _) = owner_and_task("Amit: Send the deck", &speakers);
        assert_eq!(owner.as_deref(), Some("Amit"));
    }

    #[test]
    fn headings_written_a_little_differently_still_start_their_section() {
        for heading in [
            "ACTION ITEMS (2):",
            "## Action items for the team",
            "ACTIONS:",
        ] {
            let read = parse(&format!(
                "TOPICS:\n## Action plan for Pune\n- One\nKEY DECISIONS:\n- Go\n{heading}\n- You: Send it"
            ))
            .unwrap();
            assert_eq!(read.topics[0].title, "Action plan for Pune");
            assert_eq!(read.decisions, ["Go"], "{heading}");
            assert_eq!(read.action_items, ["You: Send it"], "{heading}");
        }
    }

    /// An error about the model, not the reply, still fails the summary at once.
    #[test]
    fn a_failed_request_still_fails_the_summary() {
        let mut asked = 0;
        let (write_up, run) = long_write_up(&mut |_| {
            asked += 1;
            Err(SummaryError::Failed("the server went away".into()))
        });
        assert_eq!(write_up.summary, None);
        assert_eq!(run.outcome, Outcome::Failed);
        assert_eq!(asked, 1);
    }

    /// Every part unusable: the summary fails with the reply's error.
    #[test]
    fn no_part_written_fails_the_summary() {
        let (write_up, run) = long_write_up(&mut |_| Ok("no points here".into()));
        assert_eq!(write_up.summary, None);
        assert_eq!(run.outcome, Outcome::Failed);
        assert_eq!(
            run.note.as_deref(),
            Some(SummaryError::Unreadable.to_string().as_str())
        );
    }

    /// An action item reads as who does it and the task: a first name as the whole name, and an
    /// item owned by no one in the call kept whole with no owner.
    #[test]
    fn action_items_read_as_owner_and_task() {
        let speakers = ["Elena Maria Costa".to_owned(), "Rohan".to_owned()];
        let read: Vec<(Option<String>, String)> = [
            "Elena Maria Costa: Do a code review",
            "You: Find the credentials",
            "Speaker: Send the gap list",
            "Elena: Upload the build",
            "Book the room",
            "You and Rohan: Test the login",
        ]
        .iter()
        .map(|item| owner_and_task(item, &speakers))
        .collect();
        let shown: Vec<(Option<&str>, &str)> = read
            .iter()
            .map(|(owner, task)| (owner.as_deref(), task.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                (Some("Elena Maria Costa"), "Do a code review"),
                (Some("You"), "Find the credentials"),
                (None, "Speaker: Send the gap list"),
                (Some("Elena Maria Costa"), "Upload the build"),
                (None, "Book the room"),
                (Some("You and Rohan"), "Test the login"),
            ]
        );
    }

    /// A long Hinglish meeting's merge has the rules too.
    #[test]
    fn a_hinglish_merge_has_the_rules() {
        let text = "[00:00] You: ठीक है, launch friday को करेंगे।\n".repeat(CHUNK_LIMIT / 20);
        let mut merges = Vec::new();
        let mut ask = |p: &MeetingPrompt| -> Result<String, SummaryError> {
            if p.system.contains(meeting::COMBINE) {
                merges.push(p.system.contains(meeting::HINGLISH));
            }
            Ok("SUMMARY:\n- Ship on Friday\nACTION ITEMS:\n- none".into())
        };
        let (write_up, _) = write_up(
            WriteUpSource {
                text: &text,
                notes: None,
                note_lines: None,
                said: &[],
                turns: &[],
                title_may_be_written: false,
                vocabulary: &[],
                day: None,
            },
            &MeetingModel::pass_through(),
            Ok(()),
            &|_| true,
            CHUNK_LIMIT,
            &mut ask,
            &mut |_| {},
            &mut |_| {},
        );
        assert!(write_up.summary.is_some());
        assert_eq!(merges, [true]);
    }

    #[test]
    fn the_stage_fills_timed_notes_only() {
        let lines = [
            note("launch fri", Some(12.0)),
            note("typed after", None),
            note("nothing near", Some(5_000.0)),
        ];
        let mut asked = Vec::new();
        let (write_up, run) = write_notes(&lines, &mut |p| {
            asked.push(p.user.clone());
            Ok("The launch moves to Friday.".into())
        });
        assert_eq!(run.outcome, Outcome::Ran);
        let filled: Vec<Option<&str>> = write_up
            .notes
            .iter()
            .flatten()
            .map(|line| line.filled.as_deref())
            .collect();
        assert_eq!(filled, [Some("The launch moves to Friday."), None, None]);
        assert_eq!(
            asked.len(),
            1,
            "only the timed note with something said near it"
        );
        assert!(
            asked[0].contains("Note: launch fri"),
            "the note leads its request"
        );
        assert!(
            asked[0].contains("[00:10] Priya:"),
            "what was said comes with times and names"
        );
    }

    #[test]
    fn a_note_whose_request_fails_keeps_none() {
        let lines = [note("launch fri", Some(12.0))];
        let (write_up, run) = write_notes(&lines, &mut |_| {
            Err(SummaryError::Failed("the server went away".into()))
        });
        assert_eq!(
            run.outcome,
            Outcome::Ran,
            "a note does not fail the summary"
        );
        assert!(write_up.summary.is_some(), "the summary is kept");
        assert_eq!(write_up.notes, Some(lines.to_vec()), "no note is filled in");
    }

    #[test]
    fn no_timed_note_sends_nothing() {
        let lines = [note("typed on the page", None)];
        let mut asked = 0;
        let (write_up, _) = write_notes(&lines, &mut |_| {
            asked += 1;
            Ok("x".into())
        });
        assert_eq!(write_up.notes, None);
        assert_eq!(asked, 0, "nothing is asked");
    }

    /// A 12,000-character part in Devanagari fits the helper's 16,384 tokens with the
    /// instructions and a 1,024-token reply.
    #[test]
    fn a_devanagari_part_fits_the_helpers_context() {
        let part = "क".repeat(CHUNK_LIMIT);
        assert!(fits_helper(&prompt(
            meeting::SUMMARY,
            &part,
            &[],
            SUMMARY_TOKENS
        )));
        let too_big = "क".repeat(32_000);
        assert!(!fits_helper(&prompt(
            meeting::SUMMARY,
            &too_big,
            &[],
            SUMMARY_TOKENS
        )));
    }

    /// Parts are cut by two thirds until each fits, and a model that cannot hold even the
    /// smallest fails with its name.
    #[test]
    fn parts_shrink_until_they_fit_the_model() {
        let text = "[00:00] You: we should ship the build on friday.\n".repeat(60);
        let sizes = std::cell::RefCell::new(Vec::new());
        let small = |p: &MeetingPrompt| character_count(&p.user) <= 1_500;
        let mut ask = |p: &MeetingPrompt| {
            if p.system.contains(meeting::SUMMARY) || p.system.contains(meeting::COMBINE) {
                sizes.borrow_mut().push(character_count(&p.user));
                return Ok("SUMMARY:\n- Ship on Friday\nACTION ITEMS:\n- none".into());
            }
            Ok("Title: Ship".into())
        };
        let source = WriteUpSource {
            text: &text,
            notes: None,
            note_lines: None,
            said: &[],
            turns: &[],
            title_may_be_written: false,
            vocabulary: &[],
            day: None,
        };
        let model = MeetingModel::new(
            "gemma-4-e4b",
            "Gemma 4 E4B on this Mac",
            super::super::stage::MeetingModelPlace::ThisMac,
        );
        let (written, _) = write_up(
            source,
            &model,
            Ok(()),
            &small,
            CHUNK_LIMIT,
            &mut ask,
            &mut |_| {},
            &mut |_| {},
        );
        assert!(written.summary.is_some());
        let sizes = sizes.borrow().clone();
        assert!(
            sizes.len() > 2 && sizes.iter().all(|&n| n <= 1_500),
            "{sizes:?}"
        );
        let (_, run) = write_up(
            source,
            &model,
            Ok(()),
            &|_| false,
            CHUNK_LIMIT,
            &mut ask,
            &mut |_| {},
            &mut |_| {},
        );
        assert_eq!(run.outcome, Outcome::Failed);
        assert!(
            run.note
                .unwrap()
                .contains("more than Gemma 4 E4B on this Mac can hold")
        );
    }

    #[test]
    fn a_later_part_is_told_the_topics_before_it_once_and_where_the_last_ended() {
        let topic = |title: &str| SummaryTopic {
            title: title.to_owned(),
            points: vec!["a point [00:10]".to_owned()],
        };
        let parts = vec![
            SummaryReply {
                topics: vec![topic("Store pilot"), topic("Invoice sync")],
                ..SummaryReply::default()
            },
            SummaryReply {
                topics: vec![topic("store pilot"), topic("Q&A")],
                ..SummaryReply::default()
            },
        ];
        assert_eq!(earlier(&[], 0, 3), None);
        let told = earlier(&parts, 2, 3).unwrap();
        assert!(told.contains("part 3 of 3"));
        assert!(told.contains("- Store pilot\n- Invoice sync\n- Q&A\n"));
        assert!(!told.contains("- store pilot"));
        assert!(told.contains("ended on \"Q&A\""));
    }

    #[test]
    fn a_split_keeps_every_point_once_in_the_order_they_came() {
        let reply = "## Certification levels\n1, 3, 4\n\n## Tool use\n2, 5.\n";
        assert_eq!(
            split_groups(reply, 5),
            Some(vec![
                ("Certification levels".to_owned(), vec![0, 2, 3]),
                ("Tool use".to_owned(), vec![1, 4]),
            ])
        );
        // A point left out, one given twice, one group, or words in place of numbers: no split.
        assert_eq!(split_groups("## A\n1, 2\n## B\n3", 4), None);
        assert_eq!(split_groups("## A\n1, 2\n## B\n2, 3", 3), None);
        assert_eq!(split_groups("## A\n1, 2, 3", 3), None);
        assert_eq!(split_groups("## A\nthe first\n## B\n2", 2), None);
    }
}
