//! A meeting as Markdown, written next to its record: the title, when and where, the summary
//! and action items, the person's notes, who spoke, and the transcript.

use super::notes;
use super::record::{InProgress, MeetingRecord, Status};
use super::stage::format_timestamp;
use super::tasks;
use super::transcript::{YOU_LABEL, lines_by_speaker, speaker_name};
use crate::unicode_text::canonically_equal;

/// The heading over action items no one in the call owns.
pub const UNASSIGNED: &str = "Unassigned";

/// The file name beside the record: the meeting's id and `.md`.
pub fn file_name(id: &str) -> String {
    format!("{id}.md")
}

/// `record` as Markdown; `when` is its start in the person's own time, written by the caller.
pub fn markdown(record: &MeetingRecord, when: &str) -> String {
    let mut out = format!("# {}\n\n", one_line(&record.title));
    let duration = record
        .duration_seconds
        .filter(|s| *s > 0.0)
        .map(format_timestamp);
    let details: Vec<&str> = [Some(when), record.app_name.as_deref(), duration.as_deref()]
        .into_iter()
        .flatten()
        .filter(|f| !f.is_empty())
        .collect();
    if !details.is_empty() {
        out.push_str(&details.join(" · "));
        out.push_str("\n\n");
    }
    if record.status == Status::Failed {
        let why = record.failure.as_deref().unwrap_or("it did not finish");
        out.push_str(&format!("> Not transcribed: {}\n\n", one_line(why)));
    }
    let writing = record.in_progress();
    if let Some(writing) = writing {
        out.push_str(&format!("> {}\n\n", writing.text()));
    }
    if let Some(notice) = record.notice.as_deref().filter(|n| !n.is_empty()) {
        out.push_str(&format!("> {}\n\n", one_line(notice)));
    }
    match (&record.summary, &record.summary_failure) {
        (Some(summary), _) => {
            out.push_str("## Summary\n\n");
            if let Some(headline) = &summary.headline {
                out.push_str(&format!("{}\n\n", one_line(headline)));
            }
            for topic in &summary.topics {
                out.push_str(&format!("### {}\n\n", one_line(&topic.title)));
                for point in &topic.points {
                    out.push_str(&format!("- {}\n", one_line(point)));
                }
                out.push('\n');
            }
            for point in &summary.points {
                out.push_str(&format!("- {}\n", one_line(point)));
            }
            if !summary.points.is_empty() {
                out.push('\n');
            }
            if !summary.decisions.is_empty() {
                out.push_str("## Decisions\n\n");
                for decision in &summary.decisions {
                    out.push_str(&format!("- {}\n", one_line(decision)));
                }
                out.push('\n');
            }
            out.push_str("## Action items\n\n");
            if summary.action_items.is_empty() {
                out.push_str("- none\n\n");
            }
            // Under each person who owns them, You first, those owned by no one last, and the
            // day each is due. Yours each a box, ticked when done; anyone else's a plain bullet.
            for (owner, items) in record.task_groups() {
                let yours = owner.as_deref() == Some("You");
                let owner = owner.as_deref().map_or(UNASSIGNED.into(), one_line);
                out.push_str(&format!("### {owner}\n\n"));
                for item in items {
                    let mark = match (yours, item.done) {
                        (false, _) => "",
                        (true, false) => "[ ] ",
                        (true, true) => "[x] ",
                    };
                    let due = item
                        .due
                        .as_deref()
                        .map(|due| format!(" (due {})", tasks::shown_due(due)))
                        .unwrap_or_default();
                    out.push_str(&format!("- {mark}{}{due}\n", one_line(&item.text)));
                }
                out.push('\n');
            }
        }
        // A failure from before is for the summary this transcript replaces.
        (None, _) if writing == Some(InProgress::Transcript) => {
            out.push_str("## Summary\n\nWritten once the transcript is made.\n\n");
        }
        (None, _) if writing == Some(InProgress::Summary) => {
            out.push_str("## Summary\n\nBeing written now.\n\n");
        }
        (None, Some(why)) => {
            out.push_str(&format!("## Summary\n\nNot written: {}\n\n", one_line(why)));
        }
        (None, None) => {}
    }
    let notes = my_notes(record);
    if !notes.is_empty() {
        out.push_str("## My notes\n\n");
        for note in notes {
            out.push_str(&format!("- {note}\n"));
        }
        out.push('\n');
    }
    let turns = record.speaker_turns.as_deref().unwrap_or_default();
    let names = record.names();
    let speakers = lines_by_speaker(turns);
    if speakers.iter().any(|(label, _)| *label != YOU_LABEL) {
        out.push_str("## Speakers\n\n");
        let mut ordered: Vec<u32> = speakers.iter().map(|(label, _)| *label).collect();
        // You first, then everyone in order of first appearance.
        ordered.sort_by_key(|label| *label != YOU_LABEL);
        for label in ordered {
            let name = speaker_name(label, &names);
            out.push_str(&format!("- {name}\n"));
        }
        out.push('\n');
    }
    out.push_str("## Transcript\n\n");
    if turns.is_empty() {
        let plain = record.transcript_text.as_deref().unwrap_or_default();
        out.push_str(match (plain.is_empty(), writing) {
            (true, Some(InProgress::Transcript)) => "Being transcribed.",
            (true, _) => "No words were heard.",
            (false, _) => plain,
        });
        out.push('\n');
    } else {
        for turn in turns {
            out.push_str(&format!(
                "[{}] **{}:** {}\n\n",
                format_timestamp(turn.start),
                speaker_name(turn.label, &names),
                one_line(&turn.text)
            ));
        }
        out.truncate(out.trim_end().len());
        out.push('\n');
    }
    out
}

/// The person's notes as list lines: a filled-in one as filled in, with the note as written
/// after it; the rest as typed.
fn my_notes(record: &MeetingRecord) -> Vec<String> {
    match &record.note_lines {
        Some(lines) => lines
            .iter()
            .map(|line| match &line.filled {
                Some(filled) if !canonically_equal(filled, &line.text) => format!(
                    "{} (as written: {})",
                    one_line(filled),
                    one_line(&line.text)
                ),
                _ => one_line(&line.text),
            })
            .collect(),
        None => notes::lines(record.notes.as_deref().unwrap_or_default())
            .iter()
            .map(|line| one_line(line))
            .collect(),
    }
}

/// `text` on one line, so a newline in it cannot start a heading or a list.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::meetings::summary::MeetingSummary;
    use crate::meetings::tasks::ActionItem;
    use crate::meetings::transcript::{LabeledTurn, TurnTrack};

    fn done() -> MeetingRecord {
        let mut record = MeetingRecord::new_call("2026-10-15T10-00-00Z-AB12".to_owned(), 0);
        record.status = Status::Done;
        record.title = "Release plan".to_owned();
        record.app_name = Some("Google Meet".to_owned());
        record.duration_seconds = Some(754.2);
        record
    }

    fn turn(label: u32, start: f64, text: &str, track: TurnTrack) -> LabeledTurn {
        LabeledTurn {
            label,
            speaker_id: if label == 0 { "you" } else { "them" }.to_owned(),
            start,
            end: start + 3.0,
            text: text.to_owned(),
            track,
            source: None,
        }
    }

    #[test]
    fn action_items_show_under_each_person_yours_as_boxes() {
        let mut record = done();
        record.speaker_turns = Some(vec![
            turn(1, 0.0, "Morning.", TurnTrack::Them),
            turn(0, 2.0, "Hi.", TurnTrack::You),
        ]);
        record.speaker_names = Some(BTreeMap::from([("1".to_owned(), "Asha".to_owned())]));
        record.summary = Some(MeetingSummary {
            points: vec!["Ship on Friday".into()],
            action_items: vec![
                ActionItem {
                    due: Some("2026-10-16".into()),
                    .."Asha: Send the deck".into()
                },
                "Book the room".into(),
                ActionItem {
                    done: true,
                    .."You: Review the deck".into()
                },
                "You: Send the notes".into(),
            ],
            gist: None,
            ..MeetingSummary::default()
        });
        let text = markdown(&record, "now");
        assert!(
            text.contains(
                "## Action items\n\n### You\n\n- [x] Review the deck\n- [ ] Send the notes\n\n\
                 ### Asha\n\n- Send the deck (due Fri 16 Oct)\n\n\
                 ### Unassigned\n\n- Book the room\n\n## Speakers"
            ),
            "{text}"
        );
    }

    #[test]
    fn a_finished_meeting_reads_as_markdown() {
        let mut record = done();
        record.speaker_turns = Some(vec![
            turn(1, 0.0, "Morning.", TurnTrack::Them),
            turn(0, 2.0, "Hi, shall\nwe start?", TurnTrack::You),
        ]);
        record.notice = Some(
            "Everyone on the far side is Speaker 1: telling them apart is not built yet.".into(),
        );
        record.summary = Some(MeetingSummary {
            points: vec!["Ship on Friday".into()],
            action_items: vec![],
            gist: None,
            ..MeetingSummary::default()
        });
        assert_eq!(
            markdown(&record, "Thu 15 Oct 2026, 3:30 PM"),
            "# Release plan\n\n\
             Thu 15 Oct 2026, 3:30 PM · Google Meet · 12:34\n\n\
             > Everyone on the far side is Speaker 1: telling them apart is not built yet.\n\n\
             ## Summary\n\n- Ship on Friday\n\n## Action items\n\n- none\n\n\
             ## Speakers\n\n- You\n- Speaker 1\n\n\
             ## Transcript\n\n\
             [00:00] **Speaker 1:** Morning.\n\n\
             [00:02] **You:** Hi, shall we start?\n"
        );
        assert_eq!(file_name(&record.id), "2026-10-15T10-00-00Z-AB12.md");
    }

    /// A summary with topics reads as its headline, each topic under a heading, and its
    /// decisions before the action items.
    #[test]
    fn topics_and_decisions_read_as_markdown() {
        let mut record = done();
        record.summary = Some(MeetingSummary {
            headline: Some("Ships on Friday.".into()),
            topics: vec![crate::meetings::summary::SummaryTopic {
                title: "Release".into(),
                points: vec!["QA signs off Thursday".into()],
            }],
            decisions: vec!["Ship on Friday".into()],
            ..MeetingSummary::default()
        });
        let text = markdown(&record, "now");
        assert!(
            text.contains(
                "## Summary\n\nShips on Friday.\n\n### Release\n\n- QA signs off Thursday\n\n\
                 ## Decisions\n\n- Ship on Friday\n\n## Action items\n\n- none\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn a_failed_or_silent_meeting_says_so() {
        let mut record = done();
        record.status = Status::Failed;
        record.failure = Some("No speech model chosen for meetings.".into());
        record.summary_failure = Some("the provider is down".into());
        let text = markdown(&record, "");
        assert!(text.starts_with("# Release plan\n\nGoogle Meet · 12:34\n\n"));
        assert!(text.contains("> Not transcribed: No speech model chosen for meetings.\n"));
        assert!(text.contains("## Summary\n\nNot written: the provider is down\n"));
        assert!(text.ends_with("## Transcript\n\nNo words were heard.\n"));
        assert!(!text.contains("## Speakers"));
    }

    /// While transcribed it says so, and nothing says the summary or the words are missing;
    /// once transcribed, the summary says it is being written.
    #[test]
    fn a_meeting_being_written_up_says_so() {
        use crate::meetings::record::SUMMARY_UNDER_WAY;
        let mut record = done();
        record.status = Status::Transcribing;
        record.summary_failure = Some("the provider was down".into());
        let text = markdown(&record, "");
        assert!(text.starts_with(
            "# Release plan\n\nGoogle Meet · 12:34\n\n> Being transcribed and written up.\n\n"
        ));
        assert!(text.contains("## Summary\n\nWritten once the transcript is made.\n"));
        assert!(text.ends_with("## Transcript\n\nBeing transcribed.\n"));
        assert!(!text.contains("No words were heard") && !text.contains("Not written"));

        record.status = Status::Done;
        record.summary_failure = Some(SUMMARY_UNDER_WAY.into());
        record.speaker_turns = Some(vec![turn(1, 0.0, "Morning.", TurnTrack::Them)]);
        let text = markdown(&record, "");
        assert!(
            text.contains("> The summary is being written.\n\n## Summary\n\nBeing written now.\n")
        );
        assert!(text.ends_with("[00:00] **Speaker 1:** Morning.\n"));
    }

    /// A filled-in note reads as filled in, with the note as written after it; a note the
    /// model gave back unchanged, or could not fill, reads as typed.
    #[test]
    fn notes_read_as_filled_in_with_the_note_as_written() {
        use crate::meetings::notes::NoteLine;
        let line = |text: &str, filled: Option<&str>| NoteLine {
            text: text.to_owned(),
            at: Some(1.0),
            filled: filled.map(str::to_owned),
        };
        let mut record = done();
        record.note_lines = Some(vec![
            line("launch fri", Some("The launch moves to Friday.")),
            line("Asha owns the deck.", Some("Asha owns the deck.")),
            line("nothing near", None),
        ]);
        let text = markdown(&record, "15 Oct");
        assert!(text.contains(
            "## My notes\n\n- The launch moves to Friday. (as written: launch fri)\n\
             - Asha owns the deck.\n- nothing near\n\n"
        ));
        record.note_lines = None;
        record.notes = Some("- typed before note lines\n".to_owned());
        assert!(markdown(&record, "15 Oct").contains("## My notes\n\n- typed before note lines\n"));
        record.notes = None;
        assert!(!markdown(&record, "15 Oct").contains("My notes"));
    }
}
