//! A call that goes on after Utter restarts: the meeting recorded after the restart is joined
//! into the one the quit kept, so one call is one meeting. Its audio follows the first part's
//! after silence for the time Utter was off, marked as a gap; everything timed in it moves by
//! the same offset.

use super::capture_rules::{CallSide, CaptureGap};
use super::record::{MeetingRecord, Status};
use super::stage::{MeetingStage, MeetingStageRun};
use super::stamp;

/// The longest restart, in seconds, after which a new recording of the same call app still
/// continues the meeting the quit kept.
pub const MAX_RESTART_SECONDS: i64 = 600;

/// Why the joined halves hold silence between the two parts.
pub const RESTART_REASON: &str = "Utter was restarted";

/// Whether `earlier`, a meeting a quit kept (`kept_by_quit`), is the call a recording of
/// `app_name` starting at `now` (Unix seconds) continues: the same call app, ended at most
/// [`MAX_RESTART_SECONDS`] before, not transcribed since, its audio still there, and the same
/// calendar series when both were recorded in one.
pub fn continues(
    earlier: &MeetingRecord,
    kept_by_quit: bool,
    app_name: Option<&str>,
    series: Option<&str>,
    now: i64,
) -> bool {
    let same_app = app_name.is_some() && earlier.app_name.as_deref() == app_name;
    let recent = earlier
        .ended_at
        .is_some_and(|ended| (0..=MAX_RESTART_SECONDS).contains(&(now - ended)));
    let same_series = match (earlier.calendar_series.as_deref(), series) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    };
    kept_by_quit
        && earlier.status == Status::Failed
        && earlier.speaker_turns.is_none()
        && earlier.audio_deleted_at.is_none()
        && earlier.mic_file_name.is_some()
        && same_app
        && recent
        && same_series
}

/// Seconds into the joined halves where `later` begins: the first part's `length` (its longer
/// half), then the time between the two parts.
pub fn offset(earlier: &MeetingRecord, later: &MeetingRecord, length: f64) -> f64 {
    let off = earlier
        .ended_at
        .map_or(0, |ended| (later.started_at - ended).max(0));
    length + off as f64
}

/// `later` joined into `earlier`, its times moved by `offset` (see [`offset`]); the silence
/// from `length` to `offset` is a gap on both halves. `earlier` keeps its id, title and
/// calendar details unless it had none. `echo` is `later`'s echo stage with its times already
/// moved ([`CaptureLog::echo_run_from`](super::capture_rules::CaptureLog::echo_run_from)).
pub fn join(
    earlier: &mut MeetingRecord,
    later: MeetingRecord,
    echo: MeetingStageRun,
    length: f64,
    offset: f64,
) {
    let shift = |at: f64| at + offset;
    let next_id = earlier
        .live_turns
        .iter()
        .map(|t| t.id + 1)
        .max()
        .unwrap_or_default();
    earlier
        .live_turns
        .extend(later.live_turns.into_iter().map(|mut turn| {
            turn.id += next_id;
            turn.at = shift(turn.at);
            turn
        }));
    if let Some(lines) = later.note_lines {
        earlier
            .note_lines
            .get_or_insert_default()
            .extend(lines.into_iter().map(|mut line| {
                line.at = line.at.map(shift);
                line
            }));
    }
    earlier.notes = match (earlier.notes.take(), later.notes) {
        (Some(a), Some(b)) => Some(format!("{a}\n{b}")),
        (a, b) => a.or(b),
    };
    earlier
        .dictated
        .extend(later.dictated.into_iter().map(|mut span| {
            span.start = shift(span.start);
            span.end = shift(span.end);
            span
        }));
    if let Some(spans) = later.screen_talk {
        earlier
            .screen_talk
            .get_or_insert_default()
            .extend(spans.into_iter().map(|mut span| {
                span.start = shift(span.start);
                span.end = shift(span.end);
                span
            }));
    }
    if offset > length {
        for side in [CallSide::You, CallSide::Them] {
            earlier
                .capture_gaps
                .push(CaptureGap::new(side, length, offset, RESTART_REASON));
        }
    }
    earlier
        .capture_gaps
        .extend(later.capture_gaps.into_iter().map(|mut gap| {
            gap.start = shift(gap.start);
            gap.end = shift(gap.end);
            gap
        }));
    let before = earlier
        .stages
        .iter()
        .find(|run| run.stage == MeetingStage::Echo);
    let echo = MeetingStageRun::echo_continued(before, echo, offset);
    earlier.set_stage(echo);
    if earlier.system_file_name.is_none() && later.system_file_name.is_some() {
        earlier.system_file_name = Some(stamp::system_file_name(&earlier.id));
    }
    earlier.ended_at = later.ended_at.or(earlier.ended_at);
    earlier.duration_seconds = Some(offset + later.duration_seconds.unwrap_or_default());
    if earlier.title_is_placeholder && !later.title_is_placeholder {
        earlier.title = later.title;
        earlier.title_is_placeholder = false;
    }
    if earlier.invited.is_empty() {
        earlier.invited = later.invited;
    }
    earlier.calendar_series = earlier.calendar_series.take().or(later.calendar_series);
    earlier.folder = earlier.folder.take().or(later.folder);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::super::live::LiveCallTurn;
    use super::super::notes::NoteLine;
    use super::super::screen_names::ScreenSpan;
    use super::*;

    fn kept(id: &str, started: i64, seconds: f64) -> MeetingRecord {
        let mut record = MeetingRecord::new_call(id.into(), started);
        record.status = Status::Failed;
        record.app_name = Some("Microsoft Teams".into());
        record.ended_at = Some(started + seconds as i64);
        record.duration_seconds = Some(seconds);
        record.mic_file_name = Some(stamp::mic_file_name(id));
        record
    }

    fn line(id: u32, at: f64) -> LiveCallTurn {
        LiveCallTurn {
            id,
            side: CallSide::Them,
            text: "words".into(),
            at,
            name: None,
        }
    }

    #[test]
    fn only_a_recent_quit_of_the_same_app_is_continued() {
        let earlier = kept("a", 1_000, 600.0);
        let teams = Some("Microsoft Teams");
        assert!(continues(&earlier, true, teams, None, 1_700));
        assert!(
            !continues(&earlier, false, teams, None, 1_700),
            "ended by Stop"
        );
        assert!(!continues(&earlier, true, Some("Zoom"), None, 1_700));
        assert!(!continues(&earlier, true, None, None, 1_700));
        assert!(
            !continues(&earlier, true, teams, None, 1_600 + 601),
            "too late"
        );
        let mut series = earlier.clone();
        series.calendar_series = Some("standup".into());
        assert!(continues(&series, true, teams, Some("standup"), 1_700));
        assert!(!continues(&series, true, teams, Some("review"), 1_700));
        let mut transcribed = earlier.clone();
        transcribed.speaker_turns = Some(Vec::new());
        assert!(!continues(&transcribed, true, teams, None, 1_700));
    }

    // Part 1 ran 600 s; Utter was off 40 s; part 2 ran 300 s.
    #[test]
    fn the_second_part_follows_the_first_after_the_restart() {
        let mut earlier = kept("a", 1_000, 600.0);
        earlier.live_turns = vec![line(0, 10.0), line(1, 590.0)];
        earlier.note_lines = Some(vec![NoteLine {
            text: "first".into(),
            at: Some(30.0),
            filled: None,
        }]);
        let mut later = kept("b", 1_640, 300.0);
        later.title = "Nikhil / Dana".into();
        later.title_is_placeholder = false;
        later.live_turns = vec![line(0, 5.0)];
        later.note_lines = Some(vec![NoteLine {
            text: "second".into(),
            at: Some(20.0),
            filled: None,
        }]);
        later.screen_talk = Some(vec![ScreenSpan {
            start: 1.0,
            end: 4.0,
            name: "Nikhil Joshi".into(),
        }]);
        later.system_file_name = Some(stamp::system_file_name("b"));
        let at = offset(&earlier, &later, 600.5);
        assert_eq!(at, 640.5);
        earlier.stages = vec![MeetingStageRun::echo(true, true, &[], &[])];
        let echo = MeetingStageRun::echo(true, true, &[(650.5, 660.5)], &[]);
        join(&mut earlier, later, echo, 600.5, at);
        assert_eq!(earlier.stages.len(), 1);
        assert_eq!(
            earlier.stages[0].note.as_deref(),
            Some("after the restart at 10:40: no far-side reference 10:50\u{2013}11:00")
        );
        let lines: Vec<(u32, f64)> = earlier.live_turns.iter().map(|t| (t.id, t.at)).collect();
        assert_eq!(lines, [(0, 10.0), (1, 590.0), (2, 645.5)]);
        let notes: Vec<Option<f64>> = earlier.note_lines.unwrap().iter().map(|l| l.at).collect();
        assert_eq!(notes, [Some(30.0), Some(660.5)]);
        assert_eq!(earlier.screen_talk.unwrap()[0].start, 641.5);
        assert_eq!(earlier.capture_gaps.len(), 2);
        assert_eq!(
            (earlier.capture_gaps[0].start, earlier.capture_gaps[0].end),
            (600.5, 640.5)
        );
        assert_eq!(earlier.ended_at, Some(1_940));
        assert_eq!(earlier.duration_seconds, Some(940.5));
        assert_eq!(earlier.title, "Nikhil / Dana");
        assert_eq!(earlier.system_file_name, Some(stamp::system_file_name("a")));
        assert_eq!(earlier.id, "a");
    }
}
