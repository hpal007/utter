//! `meeting.search`, for the window's ⌘K: the meetings in which every searched word is found, in
//! the title, summary, tasks, notes or transcript, each with a short quote around a match. A
//! plain read of every meeting file: there are tens of them, so no index is kept.

use std::path::Path;
use std::sync::Arc;

use tauri::{AppHandle, Manager};
use utter_common::protocol::MeetingHit;
use utter_core::meetings::MeetingRecord;

use crate::meeting::Meetings;
use crate::meeting_gists::ids;
use crate::meeting_transcript::read_record;

/// How many meetings a search answers when no limit is asked for.
const LIMIT: usize = 20;
/// About how many characters a quote shows before and after the match.
const BEFORE: usize = 40;
const AFTER: usize = 80;

/// The meetings in the meetings folder that `query` finds, newest first, at most `limit`.
pub fn search(app: &AppHandle, query: &str, limit: Option<u32>) -> Vec<MeetingHit> {
    let limit = limit.map_or(LIMIT, |limit| limit as usize);
    search_in(app.state::<Arc<Meetings>>().folder(), query, limit)
}

/// [`search`] on the meeting files in `dir`.
fn search_in(dir: &Path, query: &str, limit: usize) -> Vec<MeetingHit> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut records: Vec<MeetingRecord> = ids(dir)
        .iter()
        .filter_map(|id| read_record(dir, id).ok())
        .collect();
    records.sort_by_key(|record| std::cmp::Reverse(record.started_at));
    records
        .iter()
        .filter_map(|record| hit(record, &words))
        .take(limit)
        .collect()
}

/// `record` as a hit when every one of `words` (lowercase) is in it.
fn hit(record: &MeetingRecord, words: &[String]) -> Option<MeetingHit> {
    let parts = parts(record);
    let all = parts.join("\n").to_lowercase();
    if !words.iter().all(|word| all.contains(word.as_str())) {
        return None;
    }
    // The quote shows the first word the title lacks, where it is first found; a meeting whose
    // title has every word shows its gist.
    let title = record.title.to_lowercase();
    let quote = match words.iter().find(|word| !title.contains(word.as_str())) {
        Some(word) => parts[1..].iter().find_map(|part| quote(part, word)),
        None => gist(record),
    };
    Some(MeetingHit {
        id: record.id.clone(),
        title: record.title.clone(),
        started_ms: record.started_at * 1000,
        quote,
    })
}

/// What is searched, title first: gist, summary points, tasks, notes, then the transcript.
fn parts(record: &MeetingRecord) -> Vec<String> {
    let mut parts = vec![record.title.clone()];
    if let Some(summary) = &record.summary {
        parts.extend(summary.gist.clone());
        parts.extend(summary.headline.iter().cloned());
        for topic in &summary.topics {
            parts.push(topic.title.clone());
            parts.extend(topic.points.iter().cloned());
        }
        parts.extend(summary.points.iter().cloned());
        parts.extend(summary.decisions.iter().cloned());
        parts.extend(summary.action_items.iter().map(|item| item.text.clone()));
    }
    parts.extend(record.notes.clone());
    match &record.speaker_turns {
        Some(turns) => parts.extend(turns.iter().map(|turn| turn.text.clone())),
        None => parts.extend(record.transcript_text.clone()),
    }
    parts
}

fn gist(record: &MeetingRecord) -> Option<String> {
    record
        .summary
        .as_ref()
        .and_then(|summary| summary.gist.clone())
}

/// A few words of `text` around the first place `word` (lowercase) is, with "…" where it is cut.
fn quote(text: &str, word: &str) -> Option<String> {
    let at = find_ignoring_case(text, word)?;
    let start = cut_before(text, at.saturating_sub(BEFORE), at);
    let end = cut_after(text, (at + word.len() + AFTER).min(text.len()));
    let mut quote = text[start..end].trim().to_string();
    if start > 0 {
        quote.insert(0, '…');
    }
    if end < text.len() {
        quote.push('…');
    }
    Some(quote)
}

/// Where `word` (lowercase) first is in `text`, as a byte offset into `text`, whatever its case.
fn find_ignoring_case(text: &str, word: &str) -> Option<usize> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let wanted: Vec<char> = word.chars().collect();
    (0..chars.len()).find_map(|from| {
        let mut lowered = chars[from..].iter().flat_map(|(_, c)| c.to_lowercase());
        wanted
            .iter()
            .all(|w| lowered.next() == Some(*w))
            .then(|| chars[from].0)
    })
}

/// The start of the first word after byte `at` (the text's start when `at` is 0), or `at`'s
/// character when none starts by `matched`: the match is in a long word, such as a link.
fn cut_before(text: &str, at: usize, matched: usize) -> usize {
    if at == 0 {
        return 0;
    }
    let at = (at..=matched)
        .find(|i| text.is_char_boundary(*i))
        .unwrap_or(matched);
    text[at..matched]
        .char_indices()
        .find(|(_, c)| c.is_whitespace())
        .map_or(at, |(space, c)| at + space + c.len_utf8())
}

/// The end of the word that byte `at` is in.
fn cut_after(text: &str, at: usize) -> usize {
    let at = (at..=text.len())
        .find(|i| text.is_char_boundary(*i))
        .unwrap_or(text.len());
    text[at..]
        .find(char::is_whitespace)
        .map_or(text.len(), |space| at + space)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meeting_transcript::written;
    use utter_core::meetings::summary::MeetingSummary;

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("utter-search-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a temporary folder");
        dir
    }

    fn meeting(dir: &Path, id: &str, started: i64, title: &str, gist: &str, transcript: &str) {
        let mut record = MeetingRecord::new_call(id.into(), started);
        record.title = title.into();
        record.summary = Some(MeetingSummary {
            points: vec![],
            action_items: vec![],
            gist: Some(gist.into()),
            ..MeetingSummary::default()
        });
        record.transcript_text = Some(transcript.into());
        written(dir, &record);
    }

    /// Every word must be found, anywhere in the meeting; newest first; a word said only in the
    /// transcript is quoted from there, and a title match shows the gist.
    #[test]
    fn finds_meetings_by_what_was_said() {
        let dir = folder("said");
        meeting(
            &dir,
            "2026-12-01T10-00-00Z-AAAA",
            200,
            "Lake Boat Repair Plan",
            "Painting the boat",
            "We need the OAR and the rope from the shed before the boat floats, says the owner.",
        );
        meeting(
            &dir,
            "2026-11-17T10-00-00Z-BBBB",
            100,
            "Picnic Costs",
            "Pricing",
            "No boat here.",
        );

        let titles = |query: &str| -> Vec<String> {
            search_in(&dir, query, 20)
                .into_iter()
                .map(|hit| hit.title)
                .collect()
        };
        assert_eq!(titles("boat"), ["Lake Boat Repair Plan", "Picnic Costs"]);
        assert_eq!(titles("BOAT oar"), ["Lake Boat Repair Plan"]);
        assert!(titles("oar pricing").is_empty());
        assert!(titles("  ").is_empty());

        let hits = search_in(&dir, "oar", 20);
        assert_eq!(
            hits[0].quote.as_deref(),
            Some(
                "We need the OAR and the rope from the shed before the boat floats, says the owner."
            )
        );
        assert_eq!(hits[0].started_ms, 200_000);
        assert_eq!(
            search_in(&dir, "lake", 20)[0].quote.as_deref(),
            Some("Painting the boat")
        );
        assert_eq!(search_in(&dir, "boat", 1).len(), 1);
    }

    /// A long text is cut at whole words on both sides, with "…".
    #[test]
    fn a_quote_is_cut_at_words() {
        let text = format!(
            "{} the word OAR is here {}",
            "lead ".repeat(20),
            "tail ".repeat(30)
        );
        let quote = quote(&text, "oar").expect("a quote");
        assert!(
            quote.starts_with("…lead") && quote.ends_with("tail…"),
            "{quote}"
        );
        assert!(quote.contains("the word OAR is here"));
        assert_eq!(find_ignoring_case("Ünïcode OAR", "oar"), Some(10));
    }

    /// A match inside a long link, and one after a no-break space, are quoted too.
    #[test]
    fn a_quote_can_be_cut_inside_a_long_word() {
        let link = format!(
            "https://example.com/{}room{}",
            "a".repeat(90),
            "b".repeat(130)
        );
        let found = quote(&format!("Join {link} at four"), "room").expect("a quote");
        assert!(found.contains("aroomb"), "{found}");
        let text = format!("{}\u{A0}{} OAR", "a".repeat(30), "b".repeat(30));
        let found = quote(&text, "oar").expect("a quote");
        assert_eq!(found, format!("…{} OAR", "b".repeat(30)));
    }
}
