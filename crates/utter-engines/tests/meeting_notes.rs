//! English notes from Hinglish calls (testing.md, "Meeting write-up golden set"): writes up each
//! meeting in `tests/fixtures/hinglish-meetings.json` with a summary model, the way stage 7 does,
//! and checks what it wrote: no Devanagari, each expected fact there, nothing it should leave out.
//! `UTTER_SUMMARY_URL=http://127.0.0.1:<port>/v1/chat/completions cargo test -p utter-engines
//! --features golden --test meeting_notes -- --nocapture`; `UTTER_SUMMARY_MODEL` names the model
//! (default `gemma-4-e4b`), `UTTER_SUMMARY_KEY` is a cloud provider's key, `UTTER_NOTES_OUT` a
//! file that gets every write-up and its checks as JSON, `UTTER_NOTES_CASE` runs the cases whose
//! name contains it, and `UTTER_NOTES_FIXTURE` reads the cases from another file of the same
//! shape (your own calls, kept outside the repo).

#![cfg(feature = "golden")]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::json;
use utter_core::meetings::notes::NoteLine;
use utter_core::meetings::record::MeetingRecord;
use utter_core::meetings::stage::{MeetingModel, MeetingModelPlace};
use utter_core::meetings::summary::{self, MeetingPrompt, MeetingWriteUp, SummaryError};
use utter_core::meetings::transcript::{self, LabeledTurn, TurnTrack};
use utter_core::style::ScriptPolicy;
use utter_engines::cleanup;

/// The share of expected facts the write-ups must hold, over every case.
const LEAST_FOUND: f64 = 0.9;
/// Room a cloud model gets to think on top of the reply, as stage 7 gives it.
const CLOUD_REASONING_ROOM: u32 = 4_096;
const TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Deserialize)]
struct Fixture {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    #[serde(default)]
    speakers: BTreeMap<String, String>,
    turns: Vec<(u32, f64, String)>,
    #[serde(default)]
    notes: Vec<(Option<f64>, String)>,
    #[serde(default)]
    facts: Vec<Vec<String>>,
    #[serde(default)]
    actions: Vec<Vec<String>>,
    #[serde(default)]
    filled: Vec<Vec<Vec<String>>>,
    #[serde(default)]
    avoid: Vec<String>,
}

impl Case {
    /// The meeting as a record holds it after stages 2 to 6.
    fn record(&self) -> MeetingRecord {
        let mut record = MeetingRecord::new_call(self.name.clone(), 0);
        let turns = self
            .turns
            .iter()
            .enumerate()
            .map(|(i, (label, start, text))| LabeledTurn {
                label: *label,
                speaker_id: if *label == 0 {
                    transcript::YOU_ID.to_owned()
                } else {
                    format!("S{label}")
                },
                start: *start,
                end: self.turns.get(i + 1).map_or(start + 8.0, |next| next.1),
                text: text.clone(),
                track: if *label == 0 {
                    TurnTrack::You
                } else {
                    TurnTrack::Them
                },
                source: None,
            })
            .collect();
        record.speaker_turns = Some(turns);
        record.speaker_names = (!self.speakers.is_empty()).then(|| self.speakers.clone());
        if !self.notes.is_empty() {
            let lines: Vec<NoteLine> = self
                .notes
                .iter()
                .map(|(at, text)| NoteLine {
                    text: text.clone(),
                    at: *at,
                    filled: None,
                })
                .collect();
            record.notes = Some(
                lines
                    .iter()
                    .map(|line| line.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            record.note_lines = Some(lines);
        }
        record
    }
}

/// Where the summary model is and how to ask it.
struct Model {
    client: reqwest::blocking::Client,
    url: String,
    id: String,
    key: String,
}

impl Model {
    fn ask(&self, prompt: &MeetingPrompt) -> Result<String, SummaryError> {
        let room = if self.key.is_empty() {
            0
        } else {
            CLOUD_REASONING_ROOM
        };
        cleanup::chat_within(
            &self.client,
            &self.url,
            &self.key,
            &self.id,
            &prompt.system,
            &prompt.user,
            0.0,
            TIMEOUT,
            Some(prompt.response_tokens + room),
        )
        .map_err(|error| SummaryError::Failed(error.to_string()))
    }

    /// Stage 7 on `record`, as `meeting_transcript::write_up` runs it.
    fn write_up(&self, record: &MeetingRecord) -> (MeetingWriteUp, Option<String>) {
        let text = record.summary_text();
        let turns = transcript::for_summary(record.speaker_turns.as_deref().unwrap_or_default());
        let said = record.said_lines();
        let source = summary::WriteUpSource {
            text: &text,
            notes: record.notes.as_deref(),
            note_lines: record.note_lines.as_deref(),
            said: &said,
            turns: &turns,
            title_may_be_written: record.title_may_be_written(),
            vocabulary: &[],
            day: None,
        };
        let local = self.key.is_empty();
        let place = if local {
            MeetingModelPlace::ThisMac
        } else {
            MeetingModelPlace::Cloud
        };
        let model = MeetingModel::new(&self.id, &self.id, place);
        let fits = |prompt: &MeetingPrompt| !local || summary::fits_helper(prompt);
        let mut ask = |prompt: &MeetingPrompt| self.ask(prompt);
        let (write_up, run) = summary::write_up(
            source,
            &model,
            Ok(()),
            &fits,
            summary::CHUNK_LIMIT,
            &mut ask,
            &mut |seconds| std::thread::sleep(Duration::from_secs_f64(seconds)),
            &mut |_| {},
        );
        (write_up, run.note)
    }
}

/// Whether `haystack`, lowercased, holds one of `alternatives`, each a `+`-joined set of words.
fn holds(haystack: &str, alternatives: &[String]) -> bool {
    alternatives.iter().any(|alternative| {
        alternative
            .split('+')
            .all(|word| haystack.contains(&word.to_lowercase()))
    })
}

/// The first alternative of each fact `haystack` does not hold.
fn missing(haystack: &str, facts: &[Vec<String>]) -> Vec<String> {
    facts
        .iter()
        .filter(|fact| !holds(haystack, fact))
        .map(|fact| fact.join(" | "))
        .collect()
}

#[test]
fn hinglish_meetings_are_written_up_in_english() {
    let Ok(url) = std::env::var("UTTER_SUMMARY_URL") else {
        eprintln!("meeting notes: skipped, UTTER_SUMMARY_URL is not set");
        return;
    };
    let model = Model {
        client: cleanup::client(),
        url,
        id: std::env::var("UTTER_SUMMARY_MODEL").unwrap_or_else(|_| "gemma-4-e4b".to_owned()),
        key: std::env::var("UTTER_SUMMARY_KEY").unwrap_or_default(),
    };
    let only = std::env::var("UTTER_NOTES_CASE").unwrap_or_default();
    let path = std::env::var("UTTER_NOTES_FIXTURE").unwrap_or_else(|_| {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/hinglish-meetings.json"
        )
        .to_owned()
    });
    let fixture: Fixture = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();

    let (mut expected, mut found) = (0usize, 0usize);
    let mut problems = Vec::new();
    let mut report = Vec::new();
    for case in fixture.cases.iter().filter(|c| c.name.contains(&only)) {
        let record = case.record();
        let started = Instant::now();
        let (write_up, note) = model.write_up(&record);
        let seconds = started.elapsed().as_secs_f64();

        let title = write_up.title.clone().unwrap_or_default();
        let (points, actions) = write_up
            .summary
            .as_ref()
            .map(|s| {
                let actions: Vec<String> = s.action_items.iter().map(|a| a.line()).collect();
                (s.points.clone(), actions)
            })
            .unwrap_or_default();
        let filled: Vec<Option<String>> = write_up
            .notes
            .iter()
            .flatten()
            .map(|line| line.filled.clone())
            .collect();
        let everything = [title.clone()]
            .into_iter()
            .chain(points.iter().cloned())
            .chain(actions.iter().cloned())
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();
        let action_text = actions.join("\n").to_lowercase();

        let mut missed = missing(&everything, &case.facts);
        missed.extend(
            missing(&action_text, &case.actions)
                .into_iter()
                .map(|fact| format!("action: {fact}")),
        );
        for (i, facts) in case.filled.iter().enumerate() {
            let text = filled
                .get(i)
                .cloned()
                .flatten()
                .unwrap_or_default()
                .to_lowercase();
            missed.extend(
                missing(&text, facts)
                    .into_iter()
                    .map(|fact| format!("note {}: {fact}", i + 1)),
            );
        }
        let total =
            case.facts.len() + case.actions.len() + case.filled.iter().map(Vec::len).sum::<usize>();
        expected += total;
        found += total - missed.len();

        let written = [title.clone()]
            .into_iter()
            .chain(points.iter().cloned())
            .chain(actions.iter().cloned())
            .chain(filled.iter().flatten().cloned());
        let leaks: Vec<String> = written.filter(|t| ScriptPolicy::applies(t)).collect();
        let avoided: Vec<&String> = case
            .avoid
            .iter()
            .filter(|word| everything.contains(&word.to_lowercase()))
            .collect();
        if write_up.summary.is_none() {
            problems.push(format!("{}: no summary ({note:?})", case.name));
        }
        if !leaks.is_empty() {
            problems.push(format!("{}: Devanagari in {leaks:?}", case.name));
        }
        if !avoided.is_empty() {
            problems.push(format!("{}: says {avoided:?}", case.name));
        }

        eprintln!(
            "meeting notes: {:<26} {:>2}/{:<2} found  {} leaks  {} avoided  {seconds:>5.1} s  {title}",
            case.name,
            total - missed.len(),
            total,
            leaks.len(),
            avoided.len()
        );
        for fact in &missed {
            eprintln!("    missing {fact}");
        }
        let notes: Vec<_> = write_up
            .notes
            .iter()
            .flatten()
            .map(|line| json!({"text": line.text, "filled": line.filled}))
            .collect();
        report.push(json!({
            "name": case.name,
            "seconds": seconds,
            "note": note,
            "title": title,
            "points": points,
            "actions": actions,
            "notes": notes,
            "found": total - missed.len(),
            "expected": total,
            "missing": missed,
            "leaks": leaks,
            "avoided": avoided,
        }));
    }

    let share = found as f64 / expected.max(1) as f64;
    eprintln!(
        "meeting notes: {} on {}: {found}/{expected} facts ({:.0}%)",
        model.id,
        model.url,
        share * 100.0
    );
    if let Ok(out) = std::env::var("UTTER_NOTES_OUT") {
        let body =
            json!({"model": model.id, "found": found, "expected": expected, "cases": report});
        std::fs::write(&out, serde_json::to_string_pretty(&body).unwrap()).unwrap();
        eprintln!("meeting notes: written to {out}");
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert!(
        share >= LEAST_FOUND,
        "{found} of {expected} facts, under {LEAST_FOUND}"
    );
}
