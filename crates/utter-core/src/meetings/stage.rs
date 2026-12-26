//! The stages a meeting's audio and text go through after capture, the model each runs, and
//! how each went, as saved in the meeting record.

use serde::{Deserialize, Serialize};

/// A step a meeting's audio or text went through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MeetingStage {
    /// During capture: echo cancelling on the mic half against the system half.
    Echo,
    /// 1. Noise removal before anything listens to the audio.
    Noise,
    /// 2. Where people are speaking (voice activity detection).
    Speech,
    /// 3. Who is speaking: You from the mic half, the far side told apart.
    Speakers,
    /// 4. Speech recognition: the words of each turn.
    Recognition,
    /// 5. Script: turns written in the wrong alphabet by the multilingual model's language
    ///    detection are read again as English.
    Script,
    /// 6. Turns in Devanagari rewritten in Roman letters by the summary model.
    Cleanup,
    /// 7. Title, summary, action items and what each speaker did.
    Summary,
}

impl MeetingStage {
    pub fn title(self) -> &'static str {
        match self {
            Self::Echo => "Echo cancelling",
            Self::Noise => "Noise removal",
            Self::Speech => "Speech detection",
            Self::Speakers => "Speakers",
            Self::Recognition => "Words",
            Self::Script => "Script",
            Self::Cleanup => "Roman letters",
            Self::Summary => "Summary",
        }
    }
}

/// Where a model ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MeetingModelPlace {
    ThisMac,
    LocalServer,
    Cloud,
}

/// A model a stage runs, named the way Settings names it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MeetingModel {
    /// Stable id, e.g. "nemotron:multilingual-2240", "silero-vad", "none".
    pub id: String,
    /// Display name, e.g. "Nemotron 3.5", "Silero VAD".
    pub label: String,
    pub place: MeetingModelPlace,
}

impl MeetingModel {
    pub fn new(id: &str, label: &str, place: MeetingModelPlace) -> Self {
        Self {
            id: id.to_owned(),
            label: label.to_owned(),
            place,
        }
    }

    /// The model named by a stage with nothing to run; it passes its input through unchanged.
    pub fn pass_through() -> Self {
        Self::new("none", "Not built yet", MeetingModelPlace::ThisMac)
    }

    /// WebRTC's echo canceller, named as WebRTC names it.
    pub fn webrtc_aec3() -> Self {
        Self::new("webrtc-aec3", "WebRTC AEC3", MeetingModelPlace::ThisMac)
    }

    /// Nemotron 3 Diarization from its ONNX export, run with the model card's offline settings.
    pub fn nemotron_diarization() -> Self {
        Self::new(
            "nemotron-3-diarization:offline-onnx-int8",
            "Nemotron 3 Diarization",
            MeetingModelPlace::ThisMac,
        )
    }

    /// Silero's voice activity detector, named as FluidAudio names it.
    pub fn silero_vad() -> Self {
        Self::new("silero-vad", "Silero VAD", MeetingModelPlace::ThisMac)
    }
}

/// How a stage went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    /// The model ran on this meeting.
    Ran,
    /// The stage has no model yet and handed its input on unchanged.
    PassThrough,
    /// The model could not run; `note` says why. Nothing ran in its place.
    Failed,
    /// The stage had nothing to do, e.g. no far side was recorded.
    Skipped,
}

/// What one stage did for one meeting: which model, where, and how it went.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingStageRun {
    pub stage: MeetingStage,
    pub model: MeetingModel,
    pub outcome: Outcome,
    /// Why it failed or was skipped, in plain words; on a stage that ran, anything worth
    /// knowing about how it went.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f64>,
    /// A qualifier on a stage that ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// On the Claude plan, why Claude could not be reached when Gemma wrote this in its place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stood_in: Option<StoodIn>,
}

/// Why Gemma wrote a stage in Claude's place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoodIn {
    /// What Claude Code said, in its words.
    pub why: String,
    /// Whether it was that Claude Code is signed out, or its sign-in expired: signing in again
    /// mends it.
    pub signed_out: bool,
}

/// A stretch of your side the echo canceller refused, so the echo is left in it.
#[derive(Debug, Clone, PartialEq)]
pub struct EchoRefusal {
    /// Seconds into your side where it starts.
    pub start: f64,
    /// Seconds into your side where the canceller took frames again; `None` while it has not.
    pub end: Option<f64>,
    /// What the canceller said.
    pub reason: String,
}

impl EchoRefusal {
    /// "the canceller failed from 10:00 (status -1), so the echo is left in your side from then".
    fn text(&self) -> String {
        let start = format_timestamp(self.start);
        match self.end {
            Some(end) => format!(
                "the canceller failed {start}\u{2013}{} ({}), so the echo is left in your side there",
                format_timestamp(end),
                self.reason
            ),
            None => format!(
                "the canceller failed from {start} ({}), so the echo is left in your side from then",
                self.reason
            ),
        }
    }
}

impl MeetingStageRun {
    /// A run with no note, time or detail.
    pub fn new(stage: MeetingStage, model: MeetingModel, outcome: Outcome) -> Self {
        Self {
            stage,
            model,
            outcome,
            note: None,
            seconds: None,
            detail: None,
            stood_in: None,
        }
    }

    /// `stage` handed its input on unchanged.
    pub fn pass_through(stage: MeetingStage) -> Self {
        Self::new(stage, MeetingModel::pass_through(), Outcome::PassThrough)
    }

    /// The echo stage's run. Fails when the canceller is off, refused your side to the end or
    /// there was no far-side reference; otherwise ran. Notes every `refused` stretch and any
    /// `missing` stretches (seconds) without a reference.
    pub fn echo(
        cancelled: bool,
        far_side: bool,
        missing: &[(f64, f64)],
        refused: &[EchoRefusal],
    ) -> Self {
        let run = |outcome, note: Option<String>| Self {
            note,
            ..Self::new(MeetingStage::Echo, MeetingModel::webrtc_aec3(), outcome)
        };
        if !cancelled {
            return run(
                Outcome::Failed,
                Some(
                    "off: the canceller could not start, so your side is the raw microphone"
                        .to_owned(),
                ),
            );
        }
        let mut notes: Vec<String> = refused.iter().map(EchoRefusal::text).collect();
        if !far_side {
            notes.push("no far-side reference".to_owned());
        } else if !missing.is_empty() {
            let stretches: Vec<String> = missing
                .iter()
                .map(|&(from, to)| {
                    format!("{}\u{2013}{}", format_timestamp(from), format_timestamp(to))
                })
                .collect();
            notes.push(format!("no far-side reference {}", stretches.join(", ")));
        }
        let failed = !far_side || refused.iter().any(|refusal| refusal.end.is_none());
        run(
            if failed {
                Outcome::Failed
            } else {
                Outcome::Ran
            },
            (!notes.is_empty()).then(|| notes.join("; ")),
        )
    }

    /// The echo stage of a call recorded in two parts: `earlier`'s run, then `later`'s, which
    /// begins `at` seconds into the joined meeting and has its times counted from the meeting's
    /// start. Failed when the later part is, since a failure that ends with the first part is a
    /// stretch like any other.
    pub fn echo_continued(earlier: Option<&Self>, later: Self, at: f64) -> Self {
        let after = format!("after the restart at {}", format_timestamp(at));
        let earlier_failed = earlier.is_some_and(|run| run.outcome == Outcome::Failed);
        let mut notes: Vec<String> = earlier
            .and_then(|run| run.note.clone())
            .into_iter()
            .collect();
        match &later.note {
            Some(note) => notes.push(format!("{after}: {note}")),
            None if earlier_failed => notes.push(format!("{after} the echo was cancelled")),
            None => {}
        }
        Self {
            note: (!notes.is_empty()).then(|| notes.join("; ")),
            ..later
        }
    }
}

/// `seconds` as "mm:ss", or "h:mm:ss" past an hour, rounded down, never negative.
pub fn format_timestamp(seconds: f64) -> String {
    let total = seconds.max(0.0).floor() as i64;
    let (hours, minutes, secs) = (total / 3600, total % 3600 / 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes:02}:{secs:02}")
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_echo_run_says_what_it_had() {
        assert_eq!(
            MeetingStageRun::echo(true, true, &[], &[]).outcome,
            Outcome::Ran
        );
        let none = MeetingStageRun::echo(true, false, &[], &[]);
        assert_eq!(none.outcome, Outcome::Failed);
        assert_eq!(none.note.as_deref(), Some("no far-side reference"));
        let off = MeetingStageRun::echo(false, true, &[], &[]);
        assert_eq!(off.outcome, Outcome::Failed);
        assert!(off.note.unwrap().starts_with("off:"), "off says so");
        let missing = MeetingStageRun::echo(true, true, &[(12.0, 15.0), (61.0, 62.5)], &[]);
        assert_eq!(missing.outcome, Outcome::Ran);
        assert_eq!(
            missing.note.as_deref(),
            Some("no far-side reference 00:12\u{2013}00:15, 01:01\u{2013}01:02")
        );
    }

    /// Refused to the end, the stage failed; refused for a while, it ran. Both say when and why.
    #[test]
    fn the_echo_run_says_where_the_canceller_failed() {
        let refusal = |start, end| EchoRefusal {
            start,
            end,
            reason: "status -1".to_owned(),
        };
        let to_the_end = MeetingStageRun::echo(true, true, &[], &[refusal(600.0, None)]);
        assert_eq!(to_the_end.outcome, Outcome::Failed);
        assert_eq!(
            to_the_end.note.as_deref(),
            Some(
                "the canceller failed from 10:00 (status -1), so the echo is left in your side from then"
            )
        );
        let a_while =
            MeetingStageRun::echo(true, true, &[(12.0, 15.0)], &[refusal(60.0, Some(65.0))]);
        assert_eq!(a_while.outcome, Outcome::Ran);
        assert_eq!(
            a_while.note.as_deref(),
            Some(
                "the canceller failed 01:00\u{2013}01:05 (status -1), so the echo is left in your side there; no far-side reference 00:12\u{2013}00:15"
            )
        );
    }

    /// Each part of a call recorded in two says how its echo went; the failure that counts is one
    /// the call ended with.
    #[test]
    fn a_continued_calls_echo_run_says_how_both_parts_went() {
        let ran = || MeetingStageRun::echo(true, true, &[], &[]);
        let failed = || MeetingStageRun::echo(true, false, &[], &[]);
        let joined = |earlier: Option<MeetingStageRun>, later| {
            let run = MeetingStageRun::echo_continued(earlier.as_ref(), later, 640.5);
            (run.outcome, run.note)
        };
        assert_eq!(joined(Some(ran()), ran()), (Outcome::Ran, None));
        assert_eq!(
            joined(Some(ran()), failed()),
            (
                Outcome::Failed,
                Some("after the restart at 10:40: no far-side reference".to_owned())
            )
        );
        assert_eq!(
            joined(Some(failed()), ran()),
            (
                Outcome::Ran,
                Some(
                    "no far-side reference; after the restart at 10:40 the echo was cancelled"
                        .to_owned()
                )
            )
        );
        assert_eq!(
            joined(Some(failed()), failed()).1.as_deref(),
            Some("no far-side reference; after the restart at 10:40: no far-side reference")
        );
        assert_eq!(joined(None, ran()), (Outcome::Ran, None));
    }

    #[test]
    fn timestamps_round_down_and_grow_hours() {
        assert_eq!(format_timestamp(-3.0), "00:00");
        assert_eq!(format_timestamp(12.9), "00:12");
        assert_eq!(format_timestamp(1_200.0), "20:00");
        assert_eq!(format_timestamp(3_599.99), "59:59");
        assert_eq!(format_timestamp(3_723.0), "1:02:03");
    }

    #[test]
    fn runs_write_camel_case_keys_and_leave_out_what_is_none() {
        let mut run = MeetingStageRun::pass_through(MeetingStage::Noise);
        let json = serde_json::to_value(&run).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "stage": "noise",
                "model": {"id": "none", "label": "Not built yet", "place": "thisMac"},
                "outcome": "passThrough"
            })
        );
        run.seconds = Some(1.5);
        run.detail = Some("at most 3".to_owned());
        let back: MeetingStageRun =
            serde_json::from_value(serde_json::to_value(&run).unwrap()).unwrap();
        assert_eq!(back, run);
        let place: MeetingModelPlace = serde_json::from_str("\"localServer\"").unwrap();
        assert_eq!(place, MeetingModelPlace::LocalServer);
        assert_eq!(MeetingStage::Recognition.title(), "Words");
    }
}
