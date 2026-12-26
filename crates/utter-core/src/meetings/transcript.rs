//! A meeting's turns, from speech found to labelled lines: merging, labels by first appearance,
//! the two halves interleaved, and the `[mm:ss] Name: text` rendering.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::speech::SpeechRegion;
use super::stage::format_timestamp;
use crate::unicode_text::trim_whitespaces_and_newlines;

/// Which capture a turn came from, recorded rather than inferred.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TurnTrack {
    /// The microphone: one speaker by construction.
    You,
    /// The computer's own output: everyone else.
    Them,
    /// A single-track file, with nothing to tell the sides apart by.
    #[default]
    Mixed,
}

/// Where a finished turn's words came from, when not from the after-call meeting model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TurnSource {
    /// A live-window line put back into a gap; Utter writes none.
    Live,
    /// Your speech while you dictated during the meeting, not read and kept out of the summary.
    /// Only older meetings have it; dictation is now silenced in the recording itself.
    Dictated,
}

/// A stretch of the meeting you spent dictating, in seconds from its start. Only older
/// meetings keep these; dictation is now silenced in the recording itself.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DictatedSpan {
    pub start: f64,
    pub end: f64,
}

impl DictatedSpan {
    fn overlaps(&self, start: f64, end: f64) -> bool {
        start < self.end && end > self.start
    }
}

/// A stretch of one speaker's speech before it is read, in seconds from the start of its half.
#[derive(Debug, Clone, PartialEq)]
pub struct DiarizedTurn {
    pub speaker_id: String,
    pub start: f64,
    pub end: f64,
    pub track: TurnTrack,
}

impl DiarizedTurn {
    pub fn duration(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }
}

/// A turn once read; `text` is trimmed and may be empty.
#[derive(Debug, Clone, PartialEq)]
pub struct TranscribedTurn {
    pub speaker_id: String,
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub track: TurnTrack,
}

/// A finished turn: its display label by first appearance (0 is You), the speaker's raw id, the
/// span and the words, as the record keeps them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "RawTurn")]
pub struct LabeledTurn {
    pub label: u32,
    #[serde(rename = "speakerID")]
    pub speaker_id: String,
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub track: TurnTrack,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<TurnSource>,
}

/// A saved turn as read: a missing or unknown track is `mixed`, an unknown source none.
#[derive(Deserialize)]
struct RawTurn {
    label: u32,
    #[serde(rename = "speakerID")]
    speaker_id: String,
    start: f64,
    end: f64,
    text: String,
    #[serde(default)]
    track: Value,
    #[serde(default)]
    source: Value,
}

impl From<RawTurn> for LabeledTurn {
    fn from(raw: RawTurn) -> Self {
        Self {
            label: raw.label,
            speaker_id: raw.speaker_id,
            start: raw.start,
            end: raw.end,
            text: raw.text,
            track: serde_json::from_value(raw.track).unwrap_or_default(),
            source: serde_json::from_value(raw.source).ok(),
        }
    }
}

/// Two same-speaker turns this close (seconds) become one.
pub const DEFAULT_MERGE_GAP: f64 = 1.0;
/// The far side's turns must cover at least this share of its speech.
pub const MINIMUM_COVERAGE: f64 = 0.25;
/// The label the microphone's turns take, never given to anyone else.
pub const YOU_LABEL: u32 = 0;
/// The speaker id of your turns.
pub const YOU_ID: &str = "you";
/// The speaker id of the far side's turns while it is one speaker.
pub const THEM_ID: &str = "them";

/// Your turns: each stretch of speech found on your half.
pub fn your_turns(speech: &[SpeechRegion]) -> Vec<DiarizedTurn> {
    speech
        .iter()
        .map(|region| DiarizedTurn {
            speaker_id: YOU_ID.to_owned(),
            start: region.start,
            end: region.end,
            track: TurnTrack::You,
        })
        .collect()
}

/// Your speech with an older meeting's dictations taken out: the regions outside every dictated
/// span, cut at its edges.
pub fn without_dictation(speech: &[SpeechRegion], dictated: &[DictatedSpan]) -> Vec<SpeechRegion> {
    let mut kept = Vec::new();
    for region in speech {
        let mut pieces = vec![*region];
        for span in dictated {
            pieces = pieces
                .into_iter()
                .flat_map(|piece| {
                    if !span.overlaps(piece.start, piece.end) {
                        return vec![piece];
                    }
                    [
                        SpeechRegion {
                            start: piece.start,
                            end: span.start,
                        },
                        SpeechRegion {
                            start: span.end,
                            end: piece.end,
                        },
                    ]
                    .into_iter()
                    .filter(|part| part.end - part.start >= MINIMUM_PIECE)
                    .collect()
                })
                .collect();
        }
        kept.extend(pieces);
    }
    kept
}

/// Your speech left between a dictation's edge and a region's is read only when at least this
/// long (seconds); shorter is the dictation's own breath.
const MINIMUM_PIECE: f64 = 0.3;

/// The turns a summary is written from: every one but those marked dictated.
pub fn for_summary(turns: &[LabeledTurn]) -> Vec<LabeledTurn> {
    turns
        .iter()
        .filter(|turn| turn.source != Some(TurnSource::Dictated))
        .cloned()
        .collect()
}

/// The far side's turns as one speaker: each stretch of its speech, merged as the diarizer's
/// turns are. The app tells the far side's voices apart; the `after_call` example reads it this
/// way to time recognition alone.
pub fn their_turns(speech: &[SpeechRegion]) -> Vec<DiarizedTurn> {
    let turns: Vec<DiarizedTurn> = speech
        .iter()
        .map(|region| DiarizedTurn {
            speaker_id: THEM_ID.to_owned(),
            start: region.start,
            end: region.end,
            track: TurnTrack::Them,
        })
        .collect();
    merge_adjacent(&turns, DEFAULT_MERGE_GAP)
}

/// Consecutive turns of one speaker no more than `max_gap` seconds apart, merged; sorted by start.
pub fn merge_adjacent(turns: &[DiarizedTurn], max_gap: f64) -> Vec<DiarizedTurn> {
    let mut sorted = turns.to_vec();
    sorted.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut iter = sorted.into_iter();
    let Some(mut current) = iter.next() else {
        return Vec::new();
    };
    let mut result = Vec::new();
    for turn in iter {
        if turn.speaker_id == current.speaker_id && turn.start - current.end <= max_gap {
            current.end = current.end.max(turn.end);
        } else {
            result.push(std::mem::replace(&mut current, turn));
        }
    }
    result.push(current);
    result
}

/// The far side's turns' time over the speech found there, 0 to 1; `None` when none was found.
pub fn speech_coverage(turns: &[DiarizedTurn], speech: &[SpeechRegion]) -> Option<f64> {
    let spoken: f64 = speech.iter().map(|r| (r.end - r.start).max(0.0)).sum();
    if spoken <= 0.0 {
        return None;
    }
    let covered: f64 = turns.iter().map(DiarizedTurn::duration).sum();
    Some((covered / spoken).min(1.0))
}

/// Unclaimed speech shorter than this, in seconds, is not read as a turn of its own.
pub const UNCLAIMED_SHORTEST: f64 = 0.5;
/// The transcript's note when the far side's unclaimed speech is read as one speaker.
pub const UNCLAIMED_NOTE: &str = "Not all of the far side could be told apart by speaker; the \
                                  rest is read as one speaker.";

/// The far side's speech that no turn covers, as turns of one speaker ([`THEM_ID`]), when the
/// turns cover under [`MINIMUM_COVERAGE`] of it, so what the diarizer did not claim (music, one
/// quiet voice, a phone line) is still read; none when they cover enough.
pub fn unclaimed(turns: &[DiarizedTurn], speech: &[SpeechRegion]) -> Vec<DiarizedTurn> {
    if speech_coverage(turns, speech).is_none_or(|coverage| coverage >= MINIMUM_COVERAGE) {
        return Vec::new();
    }
    let mut claimed: Vec<(f64, f64)> = turns.iter().map(|t| (t.start, t.end)).collect();
    claimed.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut pieces = Vec::new();
    for region in speech {
        let mut from = region.start;
        for &(start, end) in &claimed {
            if end <= from || start >= region.end {
                continue;
            }
            if start > from {
                pieces.push((from, start));
            }
            from = from.max(end);
        }
        if region.end > from {
            pieces.push((from, region.end));
        }
    }
    pieces
        .into_iter()
        .filter(|(start, end)| end - start >= UNCLAIMED_SHORTEST)
        .map(|(start, end)| DiarizedTurn {
            speaker_id: THEM_ID.to_owned(),
            start,
            end,
            track: TurnTrack::Them,
        })
        .collect()
}

/// A note when the far side's speakers could not be told apart or the turns cover too little of
/// its speech; `yours` is whether your side has turns.
pub fn far_side_note(
    found: &[DiarizedTurn],
    speech: &[SpeechRegion],
    yours: bool,
) -> Option<String> {
    let coverage = speech_coverage(found, speech)?;
    if found.is_empty() {
        return Some(
            if yours {
                "Couldn't tell the speakers on the far side apart, so what they said is missing."
            } else {
                "Couldn't separate speakers in this call."
            }
            .to_owned(),
        );
    }
    (coverage < MINIMUM_COVERAGE).then(|| {
        "Only part of the far side could be told apart by speaker, so some of what they said is missing."
            .to_owned()
    })
}

/// Labels by first appearance, input order kept; the microphone's turns are always You.
pub fn assign_labels(turns: &[TranscribedTurn]) -> Vec<LabeledTurn> {
    let mut mapping: HashMap<&str, u32> = HashMap::new();
    let mut next = 1;
    turns
        .iter()
        .map(|turn| {
            let label = if turn.track == TurnTrack::You {
                YOU_LABEL
            } else {
                *mapping.entry(turn.speaker_id.as_str()).or_insert_with(|| {
                    next += 1;
                    next - 1
                })
            };
            LabeledTurn {
                label,
                speaker_id: turn.speaker_id.clone(),
                start: turn.start,
                end: turn.end,
                text: turn.text.clone(),
                track: turn.track,
                source: None,
            }
        })
        .collect()
}

/// The two halves' turns in one timeline by start; at the same start, yours first.
pub fn interleave(you: &[TranscribedTurn], them: &[TranscribedTurn]) -> Vec<TranscribedTurn> {
    let mut combined: Vec<TranscribedTurn> = you
        .iter()
        .map(|t| TranscribedTurn {
            track: TurnTrack::You,
            ..t.clone()
        })
        .chain(them.iter().map(|t| TranscribedTurn {
            track: TurnTrack::Them,
            ..t.clone()
        }))
        .collect();
    // A stable sort keeps yours ahead at the same start.
    combined.sort_by(|a, b| a.start.total_cmp(&b.start));
    combined
}

/// How many speakers the turns hold.
pub fn speaker_count(turns: &[LabeledTurn]) -> usize {
    let mut labels: Vec<u32> = turns.iter().map(|t| t.label).collect();
    labels.sort_unstable();
    labels.dedup();
    labels.len()
}

/// What a speaker is called: You, the name given, or "Speaker N".
pub fn speaker_name(label: u32, names: &HashMap<u32, String>) -> String {
    if label == YOU_LABEL {
        return "You".to_owned();
    }
    match names.get(&label).map(|n| trim_whitespaces_and_newlines(n)) {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => format!("Speaker {label}"),
    }
}

/// The turns as `[mm:ss] Name: text`, one line each.
pub fn render(turns: &[LabeledTurn], names: &HashMap<u32, String>) -> String {
    turns
        .iter()
        .map(|t| {
            format!(
                "[{}] {}: {}",
                format_timestamp(t.start),
                speaker_name(t.label, names),
                t.text
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Each speaker, you included, with everything they said, in order of first appearance.
pub fn lines_by_speaker(turns: &[LabeledTurn]) -> Vec<(u32, Vec<String>)> {
    let mut speakers: Vec<(u32, Vec<String>)> = Vec::new();
    for turn in turns {
        match speakers.iter_mut().find(|(label, _)| *label == turn.label) {
            Some((_, lines)) => lines.push(turn.text.clone()),
            None => speakers.push((turn.label, vec![turn.text.clone()])),
        }
    }
    speakers
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn region(start: f64, end: f64) -> SpeechRegion {
        SpeechRegion { start, end }
    }

    #[test]
    fn dictation_is_cut_out_of_your_speech() {
        let speech = [region(1.0, 4.0), region(10.0, 20.0), region(30.0, 32.0)];
        let dictated = [DictatedSpan {
            start: 12.0,
            end: 16.0,
        }];
        assert_eq!(
            without_dictation(&speech, &dictated),
            vec![
                region(1.0, 4.0),
                region(10.0, 12.0),
                region(16.0, 20.0),
                region(30.0, 32.0)
            ]
        );
    }

    #[test]
    fn crumbs_at_a_dictations_edges_are_dropped() {
        let speech = [region(5.0, 9.1)];
        let kept = without_dictation(
            &speech,
            &[DictatedSpan {
                start: 5.2,
                end: 9.0,
            }],
        );
        assert!(kept.is_empty(), "{kept:?}");
    }

    #[test]
    fn the_summary_leaves_turns_marked_dictated_out() {
        let you = |start: f64, text: &str| TranscribedTurn {
            speaker_id: YOU_ID.into(),
            start,
            end: start + 1.0,
            text: text.into(),
            track: TurnTrack::You,
        };
        let mut turns = assign_labels(&interleave(
            &[you(1.0, "Hello."), you(5.0, "(dictated)")],
            &[],
        ));
        turns[1].source = Some(TurnSource::Dictated);
        let kept = for_summary(&turns);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].text, "Hello.");
    }

    fn turn(id: &str, start: f64, end: f64) -> DiarizedTurn {
        DiarizedTurn {
            speaker_id: id.to_owned(),
            start,
            end,
            track: TurnTrack::Mixed,
        }
    }

    fn read(id: &str, start: f64, text: &str, track: TurnTrack) -> TranscribedTurn {
        TranscribedTurn {
            speaker_id: id.to_owned(),
            start,
            end: start + 1.0,
            text: text.to_owned(),
            track,
        }
    }

    /// The same speaker within the gap merges, a different one or a longer gap does not,
    /// unsorted input comes out sorted.
    #[test]
    fn same_speaker_turns_close_together_merge() {
        let merged = merge_adjacent(
            &[
                turn("S1", 5.0, 6.0),
                turn("S1", 0.0, 2.0),
                turn("S1", 2.5, 4.0),
                turn("S2", 4.2, 4.8),
            ],
            DEFAULT_MERGE_GAP,
        );
        assert_eq!(
            merged,
            vec![
                turn("S1", 0.0, 4.0),
                turn("S2", 4.2, 4.8),
                turn("S1", 5.0, 6.0)
            ]
        );
        assert!(merge_adjacent(&[], 1.0).is_empty());
        assert_eq!(
            merge_adjacent(&[turn("S1", 0.0, 1.0), turn("S1", 2.5, 3.0)], 1.0).len(),
            2
        );
    }

    #[test]
    fn labels_follow_first_appearance_and_you_are_zero() {
        let labeled = assign_labels(&[
            read("S2", 0.0, "a", TurnTrack::Them),
            read("you", 1.0, "b", TurnTrack::You),
            read("S1", 2.0, "c", TurnTrack::Them),
            read("S2", 3.0, "d", TurnTrack::Them),
        ]);
        let labels: Vec<u32> = labeled.iter().map(|t| t.label).collect();
        assert_eq!(labels, vec![1, 0, 2, 1]);
        assert_eq!(speaker_count(&labeled), 3);
    }

    #[test]
    fn the_halves_interleave_by_start_yours_first_at_a_tie() {
        let you = [read("you", 2.0, "mine", TurnTrack::Mixed)];
        let them = [
            read("them", 0.0, "first", TurnTrack::Mixed),
            read("them", 2.0, "theirs", TurnTrack::Mixed),
        ];
        let texts: Vec<(String, TurnTrack)> = interleave(&you, &them)
            .into_iter()
            .map(|t| (t.text, t.track))
            .collect();
        assert_eq!(
            texts,
            vec![
                ("first".to_owned(), TurnTrack::Them),
                ("mine".to_owned(), TurnTrack::You),
                ("theirs".to_owned(), TurnTrack::Them)
            ]
        );
    }

    #[test]
    fn lines_render_with_names_and_timestamps() {
        let turns = assign_labels(&[
            read("you", 3.0, "Hello there.", TurnTrack::You),
            read("them", 65.4, "Hi.", TurnTrack::Them),
        ]);
        assert_eq!(
            render(&turns, &HashMap::new()),
            "[00:03] You: Hello there.\n[01:05] Speaker 1: Hi."
        );
        let names = HashMap::from([(1, "  Asha ".to_owned()), (0, "Me".to_owned())]);
        assert_eq!(
            render(&turns, &names),
            "[00:03] You: Hello there.\n[01:05] Asha: Hi."
        );
        assert_eq!(
            speaker_name(2, &HashMap::from([(2, " ".to_owned())])),
            "Speaker 2"
        );
    }

    #[test]
    fn the_far_side_as_one_speaker_merges_its_stretches() {
        let speech = [
            SpeechRegion {
                start: 0.0,
                end: 2.0,
            },
            SpeechRegion {
                start: 2.8,
                end: 4.0,
            },
            SpeechRegion {
                start: 6.0,
                end: 7.0,
            },
        ];
        let turns = their_turns(&speech);
        assert_eq!(turns.len(), 2);
        assert_eq!((turns[0].start, turns[0].end), (0.0, 4.0));
        assert!(turns.iter().all(|t| t.track == TurnTrack::Them));
        assert_eq!(your_turns(&speech).len(), 3);
        assert_eq!(speech_coverage(&turns, &speech), Some(1.0));
        assert_eq!(speech_coverage(&turns, &[]), None);
    }

    #[test]
    fn saved_turns_read_leniently_and_write_their_keys() {
        let turn: LabeledTurn = serde_json::from_value(serde_json::json!({
            "label": 1, "speakerID": "S1", "start": 1.5, "end": 3.0, "text": "Hi",
            "track": "sideways", "source": "elsewhere"
        }))
        .unwrap();
        assert_eq!(turn.track, TurnTrack::Mixed);
        assert_eq!(turn.source, None);
        let missing: LabeledTurn = serde_json::from_value(serde_json::json!({
            "label": 0, "speakerID": "you", "start": 0, "end": 1, "text": "Yes"
        }))
        .unwrap();
        assert_eq!(missing.track, TurnTrack::Mixed);
        let written = serde_json::to_value(LabeledTurn {
            track: TurnTrack::You,
            ..missing
        })
        .unwrap();
        assert_eq!(
            written,
            serde_json::json!({
                "label": 0, "speakerID": "you", "start": 0.0, "end": 1.0, "text": "Yes",
                "track": "you"
            })
        );
    }

    #[test]
    fn speakers_lines_come_in_order_of_first_appearance() {
        let turns = assign_labels(&[
            read("them", 0.0, "a", TurnTrack::Them),
            read("you", 1.0, "b", TurnTrack::You),
            read("them", 2.0, "c", TurnTrack::Them),
        ]);
        assert_eq!(
            lines_by_speaker(&turns),
            vec![
                (1, vec!["a".to_owned(), "c".to_owned()]),
                (0, vec!["b".to_owned()])
            ]
        );
    }

    #[test]
    fn far_side_speech_no_voice_claimed_is_read_as_one_speaker() {
        let region = |start, end| SpeechRegion { start, end };
        let turn = |start, end| DiarizedTurn {
            speaker_id: "S1".into(),
            start,
            end,
            track: TurnTrack::Them,
        };
        let speech = [region(0.0, 10.0), region(20.0, 30.0), region(40.0, 40.3)];
        // About a second of twenty claimed: the rest, but a sliver, is read as them.
        let found = unclaimed(&[turn(2.0, 3.0), turn(9.9, 10.1)], &speech);
        let spans: Vec<(f64, f64)> = found.iter().map(|t| (t.start, t.end)).collect();
        assert_eq!(spans, [(0.0, 2.0), (3.0, 9.9), (20.0, 30.0)]);
        assert!(found.iter().all(|t| t.speaker_id == THEM_ID));
        // Nothing claimed at all: all of it.
        assert_eq!(unclaimed(&[], &speech).len(), 2);
        // Enough claimed: none.
        assert!(unclaimed(&[turn(0.0, 10.0)], &speech).is_empty());
    }
}
