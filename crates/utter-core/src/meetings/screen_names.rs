//! Names for far-side voices from who the call window showed talking ([`super::call_window`]).
//! While a meeting records, each reading of the window gives who on the far side talks then;
//! runs of the same person become [`ScreenSpan`]s, kept on the record. After the transcript, each
//! far-side voice is given the name it overlaps most, when that name clearly holds it.
//!
//! A name you gave outranks the window's: the window names only the voices you did not.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::naming::same_name;
use super::record::MeetingRecord;
use super::transcript::{DiarizedTurn, LabeledTurn, TurnTrack, YOU_LABEL};

/// How far the window's talking mark runs behind the sound, in seconds.
pub const APP_LAG: f64 = 0.75;
/// A reading stands until the next one, but never longer than this, in seconds: a window
/// stuck on one person never names them for long.
pub const HOLD: f64 = 2.0;
/// A voice is named only when the window named someone over at least this share of its speech.
pub const MIN_COVERED: f64 = 0.25;
/// ... and that one name holds more than this share of what the window named over it.
pub const MIN_SHARE: f64 = 0.5;

/// A stretch of the meeting, in seconds from Record, over which the window showed `name` alone
/// talking on the far side.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScreenSpan {
    pub start: f64,
    pub end: f64,
    pub name: String,
}

/// The readings of one meeting so far, made into spans.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScreenTalk {
    spans: Vec<ScreenSpan>,
    /// The span still open, and when it was last read.
    open: Option<(ScreenSpan, f64)>,
}

impl ScreenTalk {
    /// A reading taken `at` seconds after Record: who on the far side talks, or `None` when the
    /// window showed nobody clearly (or could not be read).
    pub fn push(&mut self, at: f64, who: Option<&str>) {
        let at = (at - APP_LAG).max(0.0);
        if let Some((span, last)) = self.open.as_mut()
            && who.is_some_and(|w| w == span.name)
            && at - *last <= HOLD
        {
            *last = at;
            span.end = at;
            return;
        }
        self.close(at);
        if let Some(who) = who {
            let span = ScreenSpan {
                start: at,
                end: at,
                name: who.to_owned(),
            };
            self.open = Some((span, at));
        }
    }

    /// Ends the open span at `at`, held at most [`HOLD`] past its last reading.
    fn close(&mut self, at: f64) {
        if let Some((mut span, last)) = self.open.take() {
            span.end = at.min(last + HOLD).max(span.start);
            if span.end > span.start {
                self.spans.push(span);
            }
        }
    }

    /// The spans, the open one ended [`HOLD`] after its last reading.
    pub fn finish(mut self) -> Vec<ScreenSpan> {
        self.close(f64::INFINITY);
        self.spans
    }
}

fn overlap(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.1.min(b.1) - a.0.max(b.0)).max(0.0)
}

/// What the window says about the far-side voices: the name each gets, by its key (a label, or
/// a speaker id before labels are given), and the names that clearly held more than one voice,
/// an account several people speak on.
#[derive(Debug, PartialEq)]
pub struct WindowNames<K = u32> {
    pub names: BTreeMap<K, String>,
    pub shared: Vec<String>,
}

impl<K> Default for WindowNames<K> {
    fn default() -> Self {
        Self {
            names: BTreeMap::new(),
            shared: Vec::new(),
        }
    }
}

/// The name each far-side voice of `turns` gets from `spans`, by label (see [`names_over`]).
pub fn name_voices(turns: &[LabeledTurn], spans: &[ScreenSpan]) -> WindowNames {
    let speech = turns
        .iter()
        .filter(|t| t.label != YOU_LABEL && t.track == TurnTrack::Them)
        .map(|t| (t.label, t.start, t.end));
    names_over(speech, spans)
}

/// The far-side voices of `turns`, by speaker id, that the window gives a name of their own (see
/// [`names_over`]): a voice with too little speech to count is still someone in the call when
/// the window shows a person talking over it whom no other voice is.
pub fn voices_named(turns: &[DiarizedTurn], spans: &[ScreenSpan]) -> Vec<String> {
    let speech = turns
        .iter()
        .filter(|t| t.track == TurnTrack::Them)
        .map(|t| (t.speaker_id.clone(), t.start, t.end));
    names_over(speech, spans).names.into_keys().collect()
}

/// The name each voice of `speech` (its key, then each stretch's start and end) gets from
/// `spans`: the name over most of what the window named during its speech, when the window
/// named someone over at least [`MIN_COVERED`] of it and that name holds more than
/// [`MIN_SHARE`]. A name goes to one voice at most, the one it overlaps longest; another voice
/// with it stays unnamed, and the name is counted as shared.
fn names_over<K: Ord + Clone>(
    speech: impl Iterator<Item = (K, f64, f64)>,
    spans: &[ScreenSpan],
) -> WindowNames<K> {
    let mut spoke: BTreeMap<K, f64> = BTreeMap::new();
    let mut by_name: BTreeMap<K, Vec<(String, f64)>> = BTreeMap::new();
    for (key, start, end) in speech {
        *spoke.entry(key.clone()).or_default() += (end - start).max(0.0);
        let names = by_name.entry(key).or_default();
        for span in spans {
            let seconds = overlap((start, end), (span.start, span.end));
            if seconds <= 0.0 {
                continue;
            }
            match names.iter_mut().find(|(n, _)| same_name(n, &span.name)) {
                Some((_, total)) => *total += seconds,
                None => names.push((span.name.clone(), seconds)),
            }
        }
    }
    let mut won: Vec<(K, String, f64)> = Vec::new();
    for (key, names) in by_name {
        let covered: f64 = names.iter().map(|(_, s)| s).sum();
        let Some((name, seconds)) = names.into_iter().max_by(|a, b| a.1.total_cmp(&b.1)) else {
            continue;
        };
        let spoke = spoke.get(&key).copied().unwrap_or_default();
        if spoke > 0.0 && covered >= MIN_COVERED * spoke && seconds > MIN_SHARE * covered {
            won.push((key, name, seconds));
        }
    }
    won.sort_by(|a, b| b.2.total_cmp(&a.2));
    let mut out = WindowNames::default();
    for (key, name, _) in won {
        if !out.names.values().any(|n| same_name(n, &name)) {
            out.names.insert(key, name);
        } else if !out.shared.iter().any(|n| same_name(n, &name)) {
            out.shared.push(name);
        }
    }
    out
}

/// Takes the names the window gave off `record`, before its speakers are matched again, so
/// they are not kept as names you gave.
pub fn forget(record: &mut MeetingRecord) {
    let Some(given) = record.screen_names.take() else {
        return;
    };
    if let Some(names) = record.speaker_names.as_mut() {
        for (label, name) in given {
            if names.get(&label) == Some(&name) {
                names.remove(&label);
            }
        }
        if names.is_empty() {
            record.speaker_names = None;
        }
    }
}

/// Names `record`'s far-side voices from its window spans: a voice you named keeps its name, and
/// a name some speaker already has is not given again.
pub fn give(record: &mut MeetingRecord) {
    let (Some(spans), Some(turns)) = (&record.screen_talk, &record.speaker_turns) else {
        return;
    };
    let found = name_voices(turns, spans);
    let mut given: BTreeMap<String, String> = BTreeMap::new();
    let names = record.speaker_names.get_or_insert_with(BTreeMap::new);
    for (label, name) in found.names {
        let key = label.to_string();
        if names.contains_key(&key) || names.values().any(|n| same_name(n, &name)) {
            continue;
        }
        names.insert(key.clone(), name.clone());
        given.insert(key, name);
    }
    if names.is_empty() {
        record.speaker_names = None;
    }
    record.screen_names = (!given.is_empty()).then_some(given);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(label: u32, start: f64, end: f64) -> LabeledTurn {
        LabeledTurn {
            label,
            speaker_id: format!("S{label}"),
            start,
            end,
            text: "words".into(),
            track: if label == YOU_LABEL {
                TurnTrack::You
            } else {
                TurnTrack::Them
            },
            source: None,
        }
    }

    fn span(start: f64, end: f64, name: &str) -> ScreenSpan {
        ScreenSpan {
            start,
            end,
            name: name.into(),
        }
    }

    #[test]
    fn readings_of_one_person_run_into_a_span_held_past_the_last() {
        let mut talk = ScreenTalk::default();
        for at in [10.0, 10.5, 11.0, 11.5] {
            talk.push(at + APP_LAG, Some("Dana"));
        }
        talk.push(12.0 + APP_LAG, None);
        // A reading again after a long gap starts a new span.
        talk.push(20.0 + APP_LAG, Some("Dana"));
        talk.push(30.0 + APP_LAG, Some("Ravi"));
        let spans = talk.finish();
        assert_eq!(
            spans,
            vec![
                span(10.0, 12.0, "Dana"),
                span(20.0, 22.0, "Dana"),
                span(30.0, 32.0, "Ravi")
            ]
        );
    }

    #[test]
    fn each_voice_gets_the_name_over_most_of_its_speech() {
        let turns = [
            turn(0, 0.0, 5.0),
            turn(1, 5.0, 20.0),
            turn(2, 20.0, 40.0),
            turn(1, 40.0, 50.0),
        ];
        let spans = [
            span(5.0, 19.0, "Dana"),
            span(20.0, 30.0, "Ravi"),
            span(30.0, 32.0, "Dana"),
            span(41.0, 50.0, "Dana"),
        ];
        let names = name_voices(&turns, &spans).names;
        assert_eq!(names.get(&1).map(String::as_str), Some("Dana"));
        assert_eq!(names.get(&2).map(String::as_str), Some("Ravi"));
        assert!(!names.contains_key(&0));
    }

    #[test]
    fn a_voice_the_window_rarely_named_or_split_between_two_stays_unnamed() {
        let turns = [turn(1, 0.0, 100.0), turn(2, 100.0, 120.0)];
        // Voice 1: 10 s named of 100. Voice 2: half Dana, half Ravi.
        let spans = [
            span(0.0, 10.0, "Asha"),
            span(100.0, 110.0, "Dana"),
            span(110.0, 120.0, "Ravi"),
        ];
        assert_eq!(name_voices(&turns, &spans), WindowNames::default());
    }

    #[test]
    fn a_name_goes_to_one_voice_the_one_it_overlaps_longest() {
        let turns = [turn(1, 0.0, 30.0), turn(2, 30.0, 40.0)];
        let spans = [span(0.0, 40.0, "Dana")];
        let found = name_voices(&turns, &spans);
        assert_eq!(found.names, BTreeMap::from([(1, "Dana".to_owned())]));
        assert_eq!(found.shared, ["Dana"]);
    }

    fn names_of(record: &MeetingRecord) -> BTreeMap<String, String> {
        record.speaker_names.clone().unwrap_or_default()
    }

    #[test]
    fn the_window_names_the_voices_nobody_named() {
        let mut record = MeetingRecord::new_call("2026-12-11-1010".into(), 0);
        record.speaker_turns = Some(vec![turn(1, 0.0, 30.0), turn(2, 30.0, 40.0)]);
        record.screen_talk = Some(vec![
            span(0.0, 30.0, "Nikhil Joshi"),
            span(30.0, 40.0, "Dana Smith"),
        ]);
        give(&mut record);
        assert_eq!(names_of(&record)["1"], "Nikhil Joshi");
        assert_eq!(names_of(&record)["2"], "Dana Smith");
        assert_eq!(record.screen_names, record.speaker_names);
        // Matched again: the window's names come off first.
        forget(&mut record);
        assert_eq!(record.speaker_names, None);
        assert_eq!(record.screen_names, None);
    }

    #[test]
    fn a_voice_you_named_keeps_its_name() {
        let mut record = MeetingRecord::new_call("2026-12-11-1010".into(), 0);
        record.speaker_turns = Some(vec![turn(1, 0.0, 30.0)]);
        record.screen_talk = Some(vec![span(0.0, 30.0, "Nikhil Joshi")]);
        record.speaker_names = Some(BTreeMap::from([("1".into(), "Kiran Desai".into())]));
        give(&mut record);
        assert_eq!(names_of(&record)["1"], "Kiran Desai");
        assert_eq!(record.screen_names, None);
    }

    fn diarized(speaker: &str, start: f64, end: f64) -> DiarizedTurn {
        DiarizedTurn {
            speaker_id: speaker.into(),
            start,
            end,
            track: TurnTrack::Them,
        }
    }

    /// People who speak for a few seconds in a call one person leads keep their own voices when
    /// the window shows each of them talking.
    #[test]
    fn a_short_voice_the_window_shows_as_its_own_person_is_named() {
        let turns = [
            diarized("S1", 0.0, 60.0),
            diarized("S2", 60.0, 65.0),
            diarized("S1", 65.0, 120.0),
            // A piece of the main voice the model heard apart.
            diarized("S3", 120.0, 123.0),
            // A short voice the window never named.
            diarized("S4", 130.0, 132.0),
        ];
        let spans = [
            span(0.0, 60.0, "Nikhil Joshi"),
            span(60.5, 65.0, "Meera Nair"),
            span(65.0, 123.0, "Nikhil Joshi"),
        ];
        assert_eq!(voices_named(&turns, &spans), ["S1", "S2"]);
    }
}
