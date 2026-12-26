//! Names on a meeting's far-side speakers: what naming and taking a name off do to its record,
//! and how the names you gave move with their voices when the transcript is made again. A name
//! is given by you or by the call window ([`super::screen_names`]); nothing is remembered from one
//! meeting to the next.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::record::MeetingRecord;
use super::screen_names;
use super::transcript::{YOU_LABEL, speaker_name};
use crate::unicode_text::trim_whitespaces_and_newlines;

/// Two names alike in any case and spacing.
pub fn same_name(a: &str, b: &str) -> bool {
    let words = |s: &str| -> Vec<String> { s.split_whitespace().map(str::to_lowercase).collect() };
    let a = words(a);
    !a.is_empty() && a == words(b)
}

/// Someone invited to the calendar event a meeting was recorded in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invitee {
    /// Their name, or their address when the calendar has no name.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

/// The far-side ids of the speakers you named in `record`, which the transcript never folds into
/// another voice. A name the call window gave is not yours.
pub fn named_speakers(record: &MeetingRecord) -> Vec<&str> {
    let window = record.screen_names.clone().unwrap_or_default();
    record
        .speaker_names
        .iter()
        .flatten()
        .filter(|(label, name)| window.get(*label) != Some(*name))
        .filter_map(|(label, _)| speaker_id(record, label))
        .collect()
}

/// The far-side id of the voice the speaker `label` has in `record`'s transcript.
fn speaker_id<'a>(record: &'a MeetingRecord, label: &str) -> Option<&'a str> {
    let label: u32 = label.parse().ok().filter(|l| *l != YOU_LABEL)?;
    record
        .speaker_turns
        .iter()
        .flatten()
        .find(|turn| turn.label == label)
        .map(|turn| turn.speaker_id.as_str())
}

/// The names you gave `record`'s far-side speakers, moved to the number each voice has in a new
/// transcript, found by its far-side id through `label_of`, before the new transcript's turns
/// replace those the names were given on. A name whose voice has no turn now goes, so no name
/// lands on another voice.
pub fn carry_names(record: &mut MeetingRecord, label_of: impl Fn(&str) -> Option<u32>) {
    let given = record.speaker_names.take().unwrap_or_default();
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    for (label, name) in given {
        let to = speaker_id(record, &label)
            .and_then(&label_of)
            .filter(|l| *l != YOU_LABEL);
        if let Some(to) = to {
            names.entry(to.to_string()).or_insert(name);
        }
    }
    record.speaker_names = (!names.is_empty()).then_some(names);
}

/// Names the speaker `label` `name`: the transcript and the summary's points and action items
/// say it.
pub fn name(record: &mut MeetingRecord, label: u32, name: &str) {
    let name = trim_whitespaces_and_newlines(name).to_owned();
    let before = speaker_name(label, &record.names());
    let key = label.to_string();
    record
        .speaker_names
        .get_or_insert_with(BTreeMap::new)
        .insert(key.clone(), name.clone());
    forget_window_name(record, &key);
    rename_in_summary(record, &before, &name);
}

/// Takes the name off the speaker `label`, so they are "Speaker N" again.
pub fn unname(record: &mut MeetingRecord, label: u32) {
    let before = speaker_name(label, &record.names());
    let key = label.to_string();
    if let Some(names) = record.speaker_names.as_mut() {
        names.remove(&key);
        if names.is_empty() {
            record.speaker_names = None;
        }
    }
    forget_window_name(record, &key);
    rename_in_summary(record, &before, &speaker_name(label, &record.names()));
}

/// The call window's name for the speaker `key` gone: you named or unnamed them yourself.
fn forget_window_name(record: &mut MeetingRecord, key: &str) {
    if let Some(given) = record.screen_names.as_mut() {
        given.remove(key);
        if given.is_empty() {
            record.screen_names = None;
        }
    }
}

/// `old`, a speaker's name as the summary model read it, as `new` in what it wrote: the summary's
/// points and action items, and the notes it filled in.
fn rename_in_summary(record: &mut MeetingRecord, old: &str, new: &str) {
    if old == new {
        return;
    }
    if let Some(summary) = record.summary.as_mut() {
        for line in summary.lines_mut() {
            *line = replace_name(line, old, new);
        }
        for item in &mut summary.action_items {
            item.text = replace_name(&item.text, old, new);
            if let Some(owner) = item.owner.as_mut() {
                *owner = replace_name(owner, old, new);
            }
        }
    }
    for filled in record
        .note_lines
        .iter_mut()
        .flatten()
        .filter_map(|line| line.filled.as_mut())
    {
        *filled = replace_name(filled, old, new);
    }
}

/// `text` with each whole-word `old` as `new`; where `new` begins with `old` and is already
/// there, it is left. A name that is a role ("Wife", "Boss") is written in lower case after
/// "the" or "my" ("the wife"), so that form is replaced too; only after such a word, so "will"
/// stays when Will is renamed.
pub fn replace_name(text: &str, old: &str, new: &str) -> String {
    let text = replace_whole_word(text, old, new);
    let mut first = old.chars();
    let Some(head) = first.next().filter(|c| c.is_uppercase()) else {
        return text;
    };
    let lowered = head.to_lowercase().chain(first).collect::<String>();
    const BEFORE: [&str; 7] = ["the", "my", "your", "his", "her", "their", "our"];
    BEFORE.iter().fold(text, |text, word| {
        [*word, &capitalised(word)].iter().fold(text, |text, word| {
            replace_whole_word(
                &text,
                &format!("{word} {lowered}"),
                &format!("{word} {new}"),
            )
        })
    })
}

/// `word` with a capital first letter.
fn capitalised(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// `text` with each whole-word `old` as `new`; where `new` begins with `old` and is already
/// there, it is left.
fn replace_whole_word(text: &str, old: &str, new: &str) -> String {
    if old.is_empty() {
        return text.to_owned();
    }
    let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(old) {
        let before = if at > 0 {
            rest[..at].chars().last()
        } else {
            out.chars().last()
        };
        let after = rest[at + old.len()..].chars().next();
        let already = rest[at..].starts_with(new) && new.len() > old.len();
        out.push_str(&rest[..at]);
        if !word(before) && !word(after) && !already {
            out.push_str(new);
        } else {
            out.push_str(old);
        }
        rest = &rest[at + old.len()..];
    }
    out.push_str(rest);
    out
}

/// Takes off `record` the names voice memory gave, which Utter no longer keeps: each speaker in
/// `recognised` (label and the name its voice was matched to) still called that name is
/// "Speaker N" again, in the summary too, unless the call window names them, as it would have
/// had voice memory not outranked it then. Names you gave stay.
pub fn drop_recognised(record: &mut MeetingRecord, recognised: &[(String, String)]) {
    let mut dropped = false;
    for (label, name) in recognised {
        let still = record
            .speaker_names
            .as_ref()
            .and_then(|names| names.get(label))
            .is_some_and(|given| given == name);
        if let (true, Ok(label)) = (still, label.parse()) {
            unname(record, label);
            dropped = true;
        }
    }
    if dropped {
        let before = record.names();
        screen_names::forget(record);
        screen_names::give(record);
        for (label, name) in record.names() {
            if before.get(&label) != Some(&name) {
                rename_in_summary(record, &speaker_name(label, &before), &name);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::super::notes::NoteLine;
    use super::super::summary::MeetingSummary;
    use super::super::transcript::{LabeledTurn, TurnTrack};
    use super::*;

    fn record() -> MeetingRecord {
        let mut record = MeetingRecord::new_call("2026-10-18T10-00-00Z-AAAA".into(), 0);
        record.summary = Some(MeetingSummary {
            points: vec!["Speaker 2 will send the deck to Speaker 1.".into()],
            action_items: vec!["Speaker 2: the deck by Friday".into()],
            gist: None,
            ..MeetingSummary::default()
        });
        record
    }

    fn their_turn(label: u32, speaker: &str) -> LabeledTurn {
        LabeledTurn {
            label,
            speaker_id: speaker.into(),
            start: f64::from(label),
            end: f64::from(label) + 1.0,
            text: "Hello.".into(),
            track: TurnTrack::Them,
            source: None,
        }
    }

    // Naming says it in the transcript and the summary; taking it off gives "Speaker 2" back.
    #[test]
    fn naming_a_speaker_names_them_in_the_summary_too() {
        let mut record = record();
        record.note_lines = Some(vec![NoteLine {
            text: "Check that Asha sends the deck".into(),
            at: Some(12.0),
            filled: Some("Speaker 2 will send the deck today.".into()),
        }]);
        name(&mut record, 2, " Asha ");
        assert_eq!(record.names().get(&2).map(String::as_str), Some("Asha"));
        let summary = record.summary.clone().unwrap();
        assert_eq!(summary.points[0], "Asha will send the deck to Speaker 1.");
        assert_eq!(summary.action_items[0].line(), "Asha: the deck by Friday");
        let filled = |record: &MeetingRecord| record.note_lines.clone().unwrap()[0].filled.clone();
        assert_eq!(
            filled(&record).as_deref(),
            Some("Asha will send the deck today.")
        );
        unname(&mut record, 2);
        assert_eq!(
            filled(&record).as_deref(),
            Some("Speaker 2 will send the deck today.")
        );
        assert_eq!(
            record.summary.unwrap().points[0],
            "Speaker 2 will send the deck to Speaker 1."
        );
        assert!(record.speaker_names.is_none());
    }

    // The window's names are not yours, so only yours keep a voice from folding.
    #[test]
    fn the_speakers_named_are_those_you_named() {
        let mut record = record();
        record.speaker_turns = Some(vec![their_turn(1, "S1"), their_turn(2, "S4")]);
        assert!(named_speakers(&record).is_empty());
        name(&mut record, 2, "Asha");
        record
            .speaker_names
            .get_or_insert_default()
            .insert("1".into(), "Rahul".into());
        record.screen_names = Some(BTreeMap::from([("1".into(), "Rahul".into())]));
        assert_eq!(named_speakers(&record), ["S4"]);
    }

    // Numbered again, each name moves with the voice its number had; Asha's voice has no turn
    // now, so her name goes rather than land on another voice.
    #[test]
    fn a_new_transcript_moves_names_by_voice_or_drops_them() {
        let mut record = record();
        record.speaker_turns = Some(vec![
            their_turn(1, "S1"),
            their_turn(2, "S3"),
            their_turn(3, "S5"),
        ]);
        record.speaker_names = Some(BTreeMap::from([
            ("1".to_owned(), "Meera".to_owned()),
            ("2".to_owned(), "Rahul".to_owned()),
            ("3".to_owned(), "Asha".to_owned()),
        ]));
        let label_of = |speaker: &str| match speaker {
            "S3" => Some(1),
            "S1" => Some(2),
            _ => None,
        };
        carry_names(&mut record, label_of);
        let names = record.names();
        assert_eq!(names.get(&1).map(String::as_str), Some("Rahul"));
        assert_eq!(names.get(&2).map(String::as_str), Some("Meera"));
        assert_eq!(names.get(&3), None);
    }

    // A name voice memory gave goes, in the summary too; one you gave, or one changed since, stays.
    #[test]
    fn names_voice_memory_gave_are_taken_off() {
        let mut record = record();
        record.speaker_names = Some(BTreeMap::from([
            ("1".to_owned(), "Meera".to_owned()),
            ("2".to_owned(), "Asha".to_owned()),
            ("3".to_owned(), "Rahul Mehta".to_owned()),
        ]));
        record.summary.as_mut().unwrap().points = vec!["Asha will send the deck to Meera.".into()];
        let recognised = [
            ("2".to_owned(), "Asha".to_owned()),
            ("3".to_owned(), "Rahul".to_owned()),
        ];
        drop_recognised(&mut record, &recognised);
        let names = record.names();
        assert_eq!(names.get(&1).map(String::as_str), Some("Meera"));
        assert_eq!(names.get(&2), None);
        assert_eq!(names.get(&3).map(String::as_str), Some("Rahul Mehta"));
        assert_eq!(
            record.summary.unwrap().points[0],
            "Speaker 2 will send the deck to Meera."
        );
    }

    // Where the window showed who it was, its name takes the place of the one dropped.
    #[test]
    fn a_dropped_name_gives_way_to_the_window() {
        let mut record = record();
        record.speaker_turns = Some(vec![their_turn(2, "S2")]);
        record.screen_talk = Some(vec![super::super::screen_names::ScreenSpan {
            start: 0.0,
            end: 10.0,
            name: "Nikhil Joshi".into(),
        }]);
        record.speaker_names = Some(BTreeMap::from([("2".to_owned(), "Tarun".to_owned())]));
        record.summary.as_mut().unwrap().points = vec!["Tarun will send the deck.".into()];
        drop_recognised(&mut record, &[("2".to_owned(), "Tarun".to_owned())]);
        assert_eq!(
            record.names().get(&2).map(String::as_str),
            Some("Nikhil Joshi")
        );
        assert_eq!(
            record.screen_names,
            Some(BTreeMap::from([(
                "2".to_owned(),
                "Nikhil Joshi".to_owned()
            )]))
        );
        assert_eq!(
            record.summary.unwrap().points[0],
            "Nikhil Joshi will send the deck."
        );
    }

    #[test]
    fn a_name_is_replaced_as_a_whole_word() {
        assert_eq!(
            replace_name("Speaker 2 and Speaker 20, Speaker 2.", "Speaker 2", "Asha"),
            "Asha and Speaker 20, Asha."
        );
        assert_eq!(
            replace_name("Ashana met Asha", "Asha", "Asha Rao"),
            "Ashana met Asha Rao"
        );
        assert_eq!(
            replace_name("Asha Rao met Asha", "Asha", "Asha Rao"),
            "Asha Rao met Asha Rao"
        );
        assert_eq!(replace_name("आशा बोलीं", "आशा", "Asha"), "Asha बोलीं");
    }

    #[test]
    fn a_role_name_in_lower_case_is_replaced_after_the() {
        assert_eq!(
            replace_name("The wife said Wife would call.", "Wife", "Head Cook"),
            "The Head Cook said Head Cook would call."
        );
        assert_eq!(
            replace_name("Will said he will call.", "Will", "Asha"),
            "Asha said he will call."
        );
        assert_eq!(
            replace_name("Their wifely duty", "Wife", "Asha"),
            "Their wifely duty"
        );
    }
}
