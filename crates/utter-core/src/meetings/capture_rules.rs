//! Rules for a meeting's capture, free of I/O: what happened to each half and how that is
//! reported, when a lost stream is retried, and when a device change is followed.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use super::stage::{EchoRefusal, MeetingStageRun, format_timestamp};

/// A side of a call: you on the mic half, them on the system half.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CallSide {
    You,
    Them,
}

impl CallSide {
    pub fn label(self) -> &'static str {
        match self {
            Self::You => "You",
            Self::Them => "Them",
        }
    }
}

/// A stretch of one half that holds silence for audio that never arrived.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaptureGap {
    pub side: CallSide,
    /// Seconds into the half where the silence starts.
    pub start: f64,
    /// Seconds into the half where the audio resumes.
    pub end: f64,
    /// Why, in plain words: "the output changed to AirPods Pro".
    pub reason: String,
}

impl CaptureGap {
    pub fn new(side: CallSide, start: f64, end: f64, reason: &str) -> Self {
        Self {
            side,
            start,
            end,
            reason: reason.to_owned(),
        }
    }

    /// Whether it lasts long enough to be named.
    pub fn is_named(&self) -> bool {
        self.end - self.start >= CaptureLog::NAMED_GAP
    }

    /// "Far side missing 00:12–00:15: the output changed to AirPods Pro".
    pub fn text(&self) -> String {
        let who = match self.side {
            CallSide::Them => "Far side",
            CallSide::You => "Your side",
        };
        format!(
            "{who} missing {}\u{2013}{}: {}",
            format_timestamp(self.start),
            format_timestamp(self.end),
            self.reason
        )
    }
}

/// What happened to a call's capture, as its streams report it.
#[derive(Debug, Clone, PartialEq)]
pub enum CaptureEvent {
    /// A half is delivering, on this device. `at` is seconds into the recording.
    Started {
        side: CallSide,
        device: String,
        at: f64,
    },
    /// Nothing is coming from a half.
    Lost {
        side: CallSide,
        reason: String,
        at: f64,
    },
    /// Silence written at the start of a half, before its capture began.
    Padded {
        side: CallSide,
        seconds: f64,
        reason: String,
    },
    /// Silence written into a half for audio that never arrived.
    Filled {
        side: CallSide,
        at: f64,
        seconds: f64,
        reason: String,
    },
    /// Host seconds of a half's first sample.
    FirstSample { side: CallSide, host: f64 },
    /// A half's file took nothing from `at` seconds on, so the rest of that half is missing.
    WriteFailed {
        side: CallSide,
        reason: String,
        at: f64,
    },
    /// The half's file is written again, silence in it from `at` for the `seconds` it missed.
    WriteResumed {
        side: CallSide,
        at: f64,
        seconds: f64,
    },
    /// The echo canceller refused your side's frame `at` seconds in, so its echo is left in.
    EchoRefused { reason: String, at: f64 },
    /// The canceller took a frame again, `at` seconds into your side.
    EchoResumed { at: f64 },
}

/// What a failed write of a half is called: "the disk is full" for a full disk, else the
/// error's own words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureWriteFailure;

impl CaptureWriteFailure {
    /// Free space under this on the file's volume reads as a full disk.
    pub const FULL_BELOW_BYTES: u64 = 16 * 1_024 * 1_024;

    /// The words for a failed write whose OS error code is `os_error_code` and whose own words
    /// are `message`, given the free space left on the file's volume when known.
    pub fn reason_for(
        os_error_code: Option<i32>,
        message: &str,
        free_bytes: Option<u64>,
    ) -> String {
        if free_bytes.is_some_and(|free| free < Self::FULL_BELOW_BYTES)
            || os_error_code.is_some_and(Self::is_disk_full)
        {
            return "the disk is full".to_owned();
        }
        format!("the file could not be written ({message})")
    }

    /// ENOSPC (28), and Windows' `ERROR_DISK_FULL` (112) and `ERROR_HANDLE_DISK_FULL` (39).
    fn is_disk_full(code: i32) -> bool {
        matches!(code, 28 | 112 | 39)
    }
}

/// The capture of one call, from its events: what is missing now, the gaps written, and how
/// far apart the halves started.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptureLog {
    /// False when the echo canceller could not start and the raw mic is the half.
    pub echo_cancelling: bool,
    /// Where the canceller refused your side, oldest first; only the last can still be going on.
    echo_refused: Vec<EchoRefusal>,
    far_side_missing_since: Option<f64>,
    far_side_missing_reason: Option<String>,
    far_side_recorded: bool,
    mic_missing_since: Option<f64>,
    mic_missing_reason: Option<String>,
    /// Every gap from `COUNTED_FILL` up, merged, named or not.
    stretches: Vec<CaptureGap>,
    short_fills: usize,
    short_fill_seconds: f64,
    /// Where each half's file stopped taking audio, at most one per side, as gaps not yet
    /// closed; a restart does not end them.
    unwritten: Vec<CaptureGap>,
    start_offset: Option<f64>,
    first_host_you: Option<f64>,
    first_host_them: Option<f64>,
}

impl Default for CaptureLog {
    fn default() -> Self {
        Self::new()
    }
}

impl CaptureLog {
    /// Filled stretches shorter than this are only counted, never merged into a gap.
    pub const COUNTED_FILL: f64 = 0.1;
    /// A gap, once merged, is named only when it lasts this long.
    pub const NAMED_GAP: f64 = 1.0;
    /// A half that began this late is named as a gap.
    pub const LATE_START: f64 = 1.0;
    /// Gaps on one side this close together are one.
    pub const MERGE_WITHIN: f64 = 1.0;

    pub fn new() -> Self {
        Self {
            echo_cancelling: true,
            echo_refused: Vec::new(),
            far_side_missing_since: None,
            far_side_missing_reason: None,
            far_side_recorded: false,
            mic_missing_since: None,
            mic_missing_reason: None,
            stretches: Vec::new(),
            short_fills: 0,
            short_fill_seconds: 0.0,
            unwritten: Vec::new(),
            start_offset: None,
            first_host_you: None,
            first_host_them: None,
        }
    }

    pub fn record(&mut self, event: CaptureEvent) {
        match event {
            CaptureEvent::Started { side, .. } => match side {
                CallSide::Them => {
                    self.far_side_missing_since = None;
                    self.far_side_missing_reason = None;
                    self.far_side_recorded = true;
                }
                CallSide::You => {
                    self.mic_missing_since = None;
                    self.mic_missing_reason = None;
                }
            },
            CaptureEvent::Lost { side, reason, at } => {
                let (since, why) = match side {
                    CallSide::Them => (
                        &mut self.far_side_missing_since,
                        &mut self.far_side_missing_reason,
                    ),
                    CallSide::You => (&mut self.mic_missing_since, &mut self.mic_missing_reason),
                };
                if since.is_none() {
                    *since = Some(at);
                    *why = Some(reason);
                }
            }
            CaptureEvent::Padded {
                side,
                seconds,
                reason,
            } => {
                if seconds >= Self::LATE_START {
                    self.add(CaptureGap::new(side, 0.0, seconds, &reason));
                }
            }
            CaptureEvent::Filled {
                side,
                at,
                seconds,
                reason,
            } => self.fill(side, at, seconds, &reason),
            CaptureEvent::FirstSample { side, host } => {
                let first = match side {
                    CallSide::You => &mut self.first_host_you,
                    CallSide::Them => &mut self.first_host_them,
                };
                if first.is_some() {
                    return;
                }
                *first = Some(host);
                if let (Some(them), Some(you)) = (self.first_host_them, self.first_host_you) {
                    self.start_offset = Some(them - you);
                }
            }
            CaptureEvent::WriteFailed { side, reason, at } => {
                if !self.unwritten.iter().any(|gap| gap.side == side) {
                    self.unwritten.push(CaptureGap::new(side, at, at, &reason));
                }
            }
            CaptureEvent::WriteResumed { side, at, seconds } => {
                if let Some(open) = self.unwritten.iter().position(|gap| gap.side == side) {
                    let gap = self.unwritten.remove(open);
                    self.add(CaptureGap::new(side, at, at + seconds, &gap.reason));
                }
            }
            CaptureEvent::EchoRefused { reason, at } => match self.echo_refused.last_mut() {
                Some(last) if last.end.is_none_or(|end| at - end <= Self::MERGE_WITHIN) => {
                    last.end = None;
                }
                _ => self.echo_refused.push(EchoRefusal {
                    start: at,
                    end: None,
                    reason,
                }),
            },
            CaptureEvent::EchoResumed { at } => {
                if let Some(last) = self.echo_refused.last_mut() {
                    last.end.get_or_insert(at);
                }
            }
        }
    }

    /// Silence written into a half: a gap when long enough, else counted; past a write failure
    /// the file holds none of it.
    fn fill(&mut self, side: CallSide, at: f64, seconds: f64, reason: &str) {
        if self
            .unwritten
            .iter()
            .any(|gap| gap.side == side && gap.start <= at)
        {
            return;
        }
        if seconds < Self::COUNTED_FILL {
            self.short_fills += 1;
            self.short_fill_seconds += seconds;
            return;
        }
        self.add(CaptureGap::new(side, at, at + seconds, reason));
    }

    /// The call ended at `at` seconds: a half still missing is a gap to the end.
    pub fn close(&mut self, at: f64) {
        let mut open = std::mem::take(&mut self.unwritten);
        if let Some(since) = self.far_side_missing_since.take() {
            let reason = self.far_side_missing_reason.as_deref().unwrap_or("lost");
            open.push(CaptureGap::new(CallSide::Them, since, since, reason));
        }
        if let Some(since) = self.mic_missing_since.take() {
            let reason = self.mic_missing_reason.as_deref().unwrap_or("lost");
            open.push(CaptureGap::new(CallSide::You, since, since, reason));
        }
        // Oldest first, so a later stretch on the same side joins the one already open.
        open.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(Ordering::Equal));
        for gap in open {
            if at > gap.start {
                let reason = format!("{}, to the end", gap.reason);
                self.add(CaptureGap::new(gap.side, gap.start, at, &reason));
            }
        }
    }

    fn add(&mut self, gap: CaptureGap) {
        if let Some(last) = self.stretches.iter_mut().rev().find(|s| s.side == gap.side)
            && gap.start - last.end <= Self::MERGE_WITHIN
            && gap.start >= last.start
        {
            last.end = last.end.max(gap.end);
            return;
        }
        self.stretches.push(gap);
        let side_key = |side: CallSide| u8::from(side != CallSide::You);
        self.stretches.sort_by(|a, b| {
            a.start
                .partial_cmp(&b.start)
                .unwrap_or(Ordering::Equal)
                .then(side_key(a.side).cmp(&side_key(b.side)))
        });
    }

    /// The gaps long enough to name, oldest first: what the live window lists and the record
    /// keeps.
    pub fn gaps(&self) -> Vec<CaptureGap> {
        self.stretches
            .iter()
            .filter(|g| g.is_named())
            .cloned()
            .collect()
    }

    /// Where the far side gave no reference to cancel against.
    pub fn far_side_gaps(&self) -> Vec<CaptureGap> {
        self.gaps()
            .into_iter()
            .filter(|g| g.side == CallSide::Them)
            .collect()
    }

    /// Echo cancelling as it went for this call, for the meeting's record.
    pub fn echo_run(&self) -> MeetingStageRun {
        self.echo_run_from(0.0)
    }

    /// [`Self::echo_run`] for a recording that begins `at` seconds into its meeting, its times
    /// counted from the meeting's start.
    pub fn echo_run_from(&self, at: f64) -> MeetingStageRun {
        let missing: Vec<(f64, f64)> = self
            .far_side_gaps()
            .iter()
            .map(|g| (at + g.start, at + g.end))
            .collect();
        let refused: Vec<EchoRefusal> = self
            .echo_refused
            .iter()
            .map(|refusal| EchoRefusal {
                start: at + refusal.start,
                end: refusal.end.map(|end| at + end),
                reason: refusal.reason.clone(),
            })
            .collect();
        MeetingStageRun::echo(
            self.echo_cancelling,
            self.far_side_recorded,
            &missing,
            &refused,
        )
    }

    /// Seconds the far side's first sample came after yours; negative when before.
    pub fn start_offset(&self) -> Option<f64> {
        self.start_offset
    }

    /// How many filled stretches were too short to merge into a gap.
    pub fn short_fills(&self) -> usize {
        self.short_fills
    }

    /// Their seconds, all told.
    pub fn short_fill_seconds(&self) -> f64 {
        self.short_fill_seconds
    }

    /// Whether the far side ever delivered.
    pub fn far_side_recorded(&self) -> bool {
        self.far_side_recorded
    }

    /// Since when, in seconds into the recording, nothing has come from the far side.
    pub fn far_side_missing_since(&self) -> Option<f64> {
        self.far_side_missing_since
    }

    pub fn far_side_missing_reason(&self) -> Option<&str> {
        self.far_side_missing_reason.as_deref()
    }

    /// Since when, in seconds into the recording, nothing has come from the mic.
    pub fn mic_missing_since(&self) -> Option<f64> {
        self.mic_missing_since
    }

    pub fn mic_missing_reason(&self) -> Option<&str> {
        self.mic_missing_reason.as_deref()
    }

    /// Where a side's file stopped taking audio, while the call goes on.
    pub fn unwritten(&self, side: CallSide) -> Option<&CaptureGap> {
        self.unwritten.iter().find(|g| g.side == side)
    }

    /// The live view's warning while the far side is not recorded.
    pub fn far_side_warning(&self) -> Option<String> {
        if let Some(gap) = self.unwritten(CallSide::Them) {
            return Some(format!(
                "This computer's sound has not been saved since {} ({}), so the other people on the call are missing from then.",
                format_timestamp(gap.start),
                gap.reason
            ));
        }
        let since = self.far_side_missing_since?;
        let reason = self
            .far_side_missing_reason
            .as_deref()
            .map(|r| format!(" ({r})"))
            .unwrap_or_default();
        Some(format!(
            "Nothing has come from this computer's sound since {}{reason}, so the other people on the call are missing from then, and their echo is not taken out of your side. Utter keeps trying, and follows the output device when it changes.",
            format_timestamp(since)
        ))
    }

    /// The live view's warning while your microphone is missing.
    pub fn mic_warning(&self) -> Option<String> {
        if let Some(gap) = self.unwritten(CallSide::You) {
            return Some(format!(
                "Your microphone has not been saved since {} ({}), so you are missing from then.",
                format_timestamp(gap.start),
                gap.reason
            ));
        }
        let since = self.mic_missing_since?;
        let reason = self
            .mic_missing_reason
            .as_deref()
            .map(|r| format!(" ({r})"))
            .unwrap_or_default();
        Some(format!(
            "Nothing has come from your microphone since {}{reason}. Utter keeps trying the default input.",
            format_timestamp(since)
        ))
    }

    /// Every warning the live view shows now, each with its title.
    pub fn warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if let Some(text) = self.far_side_warning() {
            warnings.push(format!("The other side is not being recorded. {text}"));
        }
        if let Some(text) = self.mic_warning() {
            let title = if self.unwritten(CallSide::You).is_some() {
                "Your side is not being saved."
            } else {
                "Utter lost your microphone."
            };
            warnings.push(format!("{title} {text}"));
        }
        if !self.echo_cancelling {
            warnings.push(
                "Echo is not being cancelled. The echo canceller could not start, so your microphone is recorded as it is. On speakers, the other side is heard on your track too."
                    .to_owned(),
            );
        }
        warnings
    }
}

/// When a lost stream is tried again: at once, then after 2, 5, 10 and 30 s, then every 30 s,
/// one attempt at a time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CaptureRecovery {
    lost: bool,
    attempts: usize,
    attempting: bool,
    last_attempt: Option<f64>,
}

impl CaptureRecovery {
    /// A running stream with no buffer for this many seconds has stopped.
    pub const STALL_AFTER: f64 = 2.0;
    /// A stream that has not delivered its first buffer yet has this long: a Bluetooth
    /// microphone switching to its call profile can take seconds to start.
    pub const FIRST_BUFFER_WITHIN: f64 = 8.0;
    /// Seconds to wait before each attempt after the first; the last repeats.
    pub const WAITS: [f64; 5] = [0.0, 2.0, 5.0, 10.0, 30.0];

    pub fn new() -> Self {
        Self::default()
    }

    pub fn stalled(last_buffer: f64, now: f64) -> bool {
        now - last_buffer >= Self::STALL_AFTER
    }

    /// [`stalled`](Self::stalled) for a stream started at `started` that has not delivered a
    /// buffer yet: it has [`FIRST_BUFFER_WITHIN`](Self::FIRST_BUFFER_WITHIN), so a slow start
    /// is not stopped and started again for good.
    pub fn not_started(started: f64, now: f64) -> bool {
        now - started >= Self::FIRST_BUFFER_WITHIN
    }

    pub fn lost(&self) -> bool {
        self.lost
    }

    pub fn attempts(&self) -> usize {
        self.attempts
    }

    pub fn attempting(&self) -> bool {
        self.attempting
    }

    /// Marks the stream lost; true the first time.
    pub fn lose(&mut self) -> bool {
        if self.lost {
            return false;
        }
        self.lost = true;
        self.attempts = 0;
        self.last_attempt = None;
        true
    }

    pub fn should_attempt(&self, now: f64) -> bool {
        if !self.lost || self.attempting {
            return false;
        }
        let Some(last) = self.last_attempt else {
            return true;
        };
        let wait = Self::WAITS[self.attempts.min(Self::WAITS.len() - 1)];
        now - last >= wait
    }

    pub fn attempt(&mut self, now: f64) {
        self.attempting = true;
        self.attempts += 1;
        self.last_attempt = Some(now);
    }

    /// An attempt ended; a stream that came back is no longer lost.
    pub fn finished(&mut self, recovered: bool) {
        self.attempting = false;
        if recovered {
            self.lost = false;
            self.attempts = 0;
            self.last_attempt = None;
        }
    }
}

/// When a meeting tries to go back to the chosen microphone while the built-in one stands in for
/// it: once it is listed, one try at a time, each [`RETRY_AFTER`](Self::RETRY_AFTER)
/// after the last ended or after the chosen one was lost. A try opens it beside the built-in
/// one, and it takes over once it delivers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChosenMicReturn {
    trying: bool,
    /// When the last try ended, or the chosen one was lost.
    waited_from: Option<f64>,
}

impl ChosenMicReturn {
    /// Seconds between tries.
    pub const RETRY_AFTER: f64 = 5.0;

    pub fn new() -> Self {
        Self::default()
    }

    /// The chosen one stopped at `now`: one still listed as it goes is not opened again at once.
    pub fn lost(&mut self, now: f64) {
        self.trying = false;
        self.waited_from = Some(now);
    }

    /// Whether a try may begin now, the chosen one being listed: none is running, and the wait
    /// since the last is over.
    pub fn due(&self, now: f64) -> bool {
        !self.trying
            && self
                .waited_from
                .is_none_or(|from| now - from >= Self::RETRY_AFTER)
    }

    pub fn attempt(&mut self) {
        self.trying = true;
    }

    pub fn trying(&self) -> bool {
        self.trying
    }

    /// A try ended at `now`: `back` when the chosen one delivered and took over.
    pub fn finished(&mut self, back: bool, now: f64) {
        self.trying = false;
        self.waited_from = (!back).then_some(now);
    }
}

/// Whether a device change moves a capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceFollow;

impl DeviceFollow {
    /// Follows a new default device, never to nothing and never to the one in use.
    pub fn follows(current: Option<&str>, new: Option<&str>) -> bool {
        match new {
            Some(new) if !new.is_empty() => Some(new) != current,
            _ => false,
        }
    }

    /// Whether a meeting's microphone moves from `current` to `new`, the default input now: one
    /// opened as the default follows it; one `held` to a device (the one chosen, or the
    /// computer's own) stays: when lost, the computer's own is opened again, and the chosen one
    /// has the built-in one stand in until it is back.
    pub fn moves_mic(held: bool, current: Option<&str>, new: Option<&str>) -> bool {
        !held && Self::follows(current, new)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::super::stage::{MeetingModel, MeetingStage, Outcome};
    use super::*;

    fn started(side: CallSide, device: &str, at: f64) -> CaptureEvent {
        CaptureEvent::Started {
            side,
            device: device.to_owned(),
            at,
        }
    }

    fn lost(side: CallSide, reason: &str, at: f64) -> CaptureEvent {
        CaptureEvent::Lost {
            side,
            reason: reason.to_owned(),
            at,
        }
    }

    fn filled(side: CallSide, at: f64, seconds: f64, reason: &str) -> CaptureEvent {
        CaptureEvent::Filled {
            side,
            at,
            seconds,
            reason: reason.to_owned(),
        }
    }

    fn padded(side: CallSide, seconds: f64, reason: &str) -> CaptureEvent {
        CaptureEvent::Padded {
            side,
            seconds,
            reason: reason.to_owned(),
        }
    }

    fn write_failed(side: CallSide, reason: &str, at: f64) -> CaptureEvent {
        CaptureEvent::WriteFailed {
            side,
            reason: reason.to_owned(),
            at,
        }
    }

    use CallSide::{Them, You};

    #[test]
    fn a_half_written_again_has_one_gap_and_no_warning() {
        let mut log = CaptureLog::new();
        log.record(write_failed(You, "the disk is full", 60.0));
        assert!(!log.warnings().is_empty());
        log.record(CaptureEvent::WriteResumed {
            side: You,
            at: 60.0,
            seconds: 30.0,
        });
        assert!(log.warnings().is_empty());
        log.close(200.0);
        let gaps = log.gaps();
        assert_eq!(gaps.len(), 1);
        assert_eq!((gaps[0].start, gaps[0].end), (60.0, 90.0));
    }

    #[test]
    fn the_live_view_warns_while_a_side_is_missing() {
        let mut log = CaptureLog::new();
        log.record(started(You, "MacBook Pro Microphone", 0.0));
        log.record(started(Them, "MacBook Pro Speakers", 0.0));
        assert!(log.warnings().is_empty());
        log.record(lost(Them, "the output changed to AirPods Pro", 12.0));
        assert!(
            log.far_side_warning()
                .unwrap()
                .contains("00:12 (the output changed to AirPods Pro)")
        );
        assert!(log.warnings()[0].starts_with("The other side is not being recorded."));
        log.record(started(Them, "AirPods Pro", 15.0));
        assert_eq!(log.far_side_warning(), None);
        log.record(lost(You, "the microphone stopped", 1_200.0));
        assert!(
            log.mic_warning()
                .unwrap()
                .contains("20:00 (the microphone stopped)")
        );
        assert!(log.warnings()[0].starts_with("Utter lost your microphone."));

        let mut log = CaptureLog::new();
        log.record(started(You, "MacBook Pro Microphone", 0.0));
        log.record(write_failed(You, "the disk is full", 600.0));
        log.record(write_failed(Them, "the disk is full", 1_200.0));
        assert!(
            log.mic_warning()
                .unwrap()
                .contains("10:00 (the disk is full)")
        );
        assert!(
            log.far_side_warning()
                .unwrap()
                .starts_with("This computer's sound has not been saved since 20:00")
        );
        assert!(log.warnings()[1].starts_with("Your side is not being saved."));
        log.close(1_500.0);
        assert_eq!(log.mic_warning(), None);
        assert_eq!(log.far_side_warning(), None);
        log.echo_cancelling = false;
        assert_eq!(log.warnings().len(), 1);
    }

    #[test]
    fn the_log_names_gaps_and_merges_close_ones() {
        let mut log = CaptureLog::new();
        log.record(started(You, "MacBook Pro Microphone", 0.0));
        log.record(started(Them, "MacBook Pro Speakers", 0.0));
        log.record(CaptureEvent::FirstSample {
            side: You,
            host: 10.0,
        });
        log.record(CaptureEvent::FirstSample {
            side: Them,
            host: 10.25,
        });
        assert!((log.start_offset().unwrap() - 0.25).abs() < 1e-9);
        // One dropped cycle is counted, not named.
        log.record(filled(Them, 30.0, 0.02, "audio dropped"));
        assert_eq!(log.gaps(), vec![]);
        assert_eq!(log.short_fills(), 1);
        log.record(lost(Them, "the output changed to AirPods Pro", 12.0));
        // The far-side warning reads "00:12 (the output changed to AirPods Pro)" from this.
        assert_eq!(log.far_side_missing_since(), Some(12.0));
        assert_eq!(
            log.far_side_missing_reason(),
            Some("the output changed to AirPods Pro")
        );
        log.record(started(Them, "AirPods Pro", 15.0));
        assert_eq!(log.far_side_missing_since(), None);
        log.record(filled(Them, 12.0, 3.0, "the output changed to AirPods Pro"));
        // A second gap under a second after the first is the same one.
        log.record(filled(Them, 15.5, 0.5, "the tap stopped"));
        assert_eq!(
            log.gaps(),
            vec![CaptureGap::new(
                Them,
                12.0,
                16.0,
                "the output changed to AirPods Pro"
            )]
        );
        let notes: Vec<String> = log.gaps().iter().map(CaptureGap::text).collect();
        assert_eq!(
            notes,
            vec!["Far side missing 00:12\u{2013}00:16: the output changed to AirPods Pro"]
        );
        assert_eq!(
            log.echo_run(),
            MeetingStageRun {
                note: Some("no far-side reference 00:12\u{2013}00:16".to_owned()),
                ..MeetingStageRun::new(
                    MeetingStage::Echo,
                    MeetingModel::webrtc_aec3(),
                    Outcome::Ran
                )
            }
        );
    }

    /// A gap under a second is counted, not named, unless close ones add up to a second.
    #[test]
    fn a_gap_under_a_second_is_not_named() {
        let mut log = CaptureLog::new();
        log.record(started(You, "MacBook Pro Microphone", 0.0));
        log.record(started(Them, "MacBook Pro Speakers", 0.0));
        // Both halves drop out a few seconds before the call ends.
        log.record(filled(You, 225.19, 0.26, "your microphone dropped out"));
        log.record(filled(Them, 225.45, 0.28, "this Mac's sound dropped out"));
        assert_eq!(log.gaps(), vec![]);
        assert_eq!(
            log.echo_run(),
            MeetingStageRun::new(
                MeetingStage::Echo,
                MeetingModel::webrtc_aec3(),
                Outcome::Ran
            )
        );
        assert_eq!(log.stretches.iter().filter(|g| !g.is_named()).count(), 2);
        // Two under a second apart are one gap, named once it lasts a second.
        log.record(filled(Them, 300.0, 0.6, "this Mac's sound dropped out"));
        log.record(filled(Them, 301.2, 0.3, "the tap stopped"));
        assert_eq!(
            log.gaps(),
            vec![CaptureGap::new(
                Them,
                300.0,
                301.5,
                "this Mac's sound dropped out"
            )]
        );
        assert_eq!(log.stretches.iter().filter(|g| !g.is_named()).count(), 2);
    }

    #[test]
    fn a_late_start_and_an_open_loss_are_gaps() {
        let mut log = CaptureLog::new();
        log.record(padded(You, 0.2, "started late"));
        log.record(padded(
            Them,
            600.0,
            "this Mac's sound could not be recorded",
        ));
        log.record(started(Them, "AirPods Pro", 600.0));
        log.record(lost(You, "the microphone stopped", 1_200.0));
        // The mic warning reads "20:00" from this.
        assert_eq!(log.mic_missing_since(), Some(1_200.0));
        log.close(1_500.0);
        assert_eq!(
            log.gaps(),
            vec![
                CaptureGap::new(Them, 0.0, 600.0, "this Mac's sound could not be recorded"),
                CaptureGap::new(You, 1_200.0, 1_500.0, "the microphone stopped, to the end"),
            ]
        );
        assert_eq!(log.mic_missing_since(), None);
    }

    /// The log's part of the echo run; the rest is tested in `stage.rs`.
    #[test]
    fn the_echo_run_says_what_it_had() {
        let mut log = CaptureLog::new();
        log.echo_cancelling = false;
        assert_eq!(log.echo_run().outcome, Outcome::Failed);
    }

    /// Refusals under a second apart are one stretch, and one still going on at Stop runs to the
    /// end.
    #[test]
    fn the_log_keeps_where_the_canceller_refused() {
        let refused = |at| CaptureEvent::EchoRefused {
            reason: "status -1".to_owned(),
            at,
        };
        let mut log = CaptureLog::new();
        log.record(started(Them, "MacBook Pro Speakers", 0.0));
        log.record(refused(60.0));
        log.record(CaptureEvent::EchoResumed { at: 62.0 });
        log.record(refused(62.5));
        log.record(CaptureEvent::EchoResumed { at: 65.0 });
        assert_eq!(log.echo_run().outcome, Outcome::Ran);
        log.record(refused(600.0));
        log.close(900.0);
        let run = log.echo_run();
        assert_eq!(run.outcome, Outcome::Failed);
        let note = run.note.unwrap();
        assert!(note.contains("01:00\u{2013}01:05"), "{note}");
        assert!(note.contains("from 10:00"), "{note}");
        let note = log.echo_run_from(660.0).note.unwrap();
        assert!(note.contains("12:00\u{2013}12:05"), "{note}");
        assert!(note.contains("from 21:00"), "{note}");
        assert_eq!(log.gaps(), vec![], "nothing is missing from your side");
    }

    #[test]
    fn the_page_names_the_gaps() {
        assert_eq!(
            CaptureGap::new(Them, 12.0, 15.0, "the output changed to AirPods Pro").text(),
            "Far side missing 00:12\u{2013}00:15: the output changed to AirPods Pro"
        );
        assert_eq!(
            CaptureGap::new(You, 61.0, 62.5, "the input changed to AirPods Pro").text(),
            "Your side missing 01:01\u{2013}01:02: the input changed to AirPods Pro"
        );
    }

    /// A half whose file stops taking audio is missing from there to the end, whatever
    /// restarts after.
    #[test]
    fn a_write_failure_is_missing_to_the_end() {
        let mut log = CaptureLog::new();
        log.record(started(You, "MacBook Pro Microphone", 0.0));
        log.record(write_failed(You, "the disk is full", 600.0));
        // The mic warning reads "10:00 (the disk is full)" from this.
        assert_eq!(
            log.unwritten(You),
            Some(&CaptureGap::new(You, 600.0, 600.0, "the disk is full"))
        );
        // A restart, a second failure and a fill past it change nothing.
        log.record(started(You, "AirPods Pro", 700.0));
        log.record(write_failed(You, "another reason", 800.0));
        log.record(filled(You, 900.0, 2.0, "your microphone dropped out"));
        assert_eq!(
            log.unwritten(You),
            Some(&CaptureGap::new(You, 600.0, 600.0, "the disk is full"))
        );
        assert_eq!(log.gaps(), vec![]);
        // A loss after it joins it; the far side's failure is its own.
        log.record(lost(You, "the microphone stopped", 1_000.0));
        log.record(write_failed(Them, "the disk is full", 1_200.0));
        // The far-side warning reads "...not been saved since 20:00" from this.
        assert_eq!(log.unwritten(Them).map(|g| g.start), Some(1_200.0));
        log.close(1_500.0);
        assert_eq!(
            log.gaps(),
            vec![
                CaptureGap::new(You, 600.0, 1_500.0, "the disk is full, to the end"),
                CaptureGap::new(Them, 1_200.0, 1_500.0, "the disk is full, to the end"),
            ]
        );
        assert_eq!(log.unwritten(You), None);
        assert_eq!(log.unwritten(Them), None);
        assert_eq!(log.mic_missing_since(), None);
    }

    /// A full disk is named as one, from the error code or the free space; anything else keeps
    /// its own words.
    #[test]
    fn a_full_disk_is_named() {
        assert_eq!(
            CaptureWriteFailure::reason_for(Some(28), "No space left on device", None),
            "the disk is full"
        );
        assert_eq!(
            CaptureWriteFailure::reason_for(Some(112), "There is not enough space", None),
            "the disk is full"
        );
        assert_eq!(
            CaptureWriteFailure::reason_for(Some(39), "The disk is full", None),
            "the disk is full"
        );
        assert_eq!(
            CaptureWriteFailure::reason_for(Some(-50), "Bad parameter.", Some(50_000_000_000)),
            "the file could not be written (Bad parameter.)"
        );
        assert_eq!(
            CaptureWriteFailure::reason_for(None, "Bad parameter.", Some(1_000)),
            "the disk is full"
        );
    }

    #[test]
    fn a_lost_stream_is_tried_again_with_backoff() {
        assert!(!CaptureRecovery::stalled(10.0, 11.9));
        assert!(CaptureRecovery::stalled(10.0, 12.0));
        // A stream yet to deliver its first buffer is given longer.
        assert!(!CaptureRecovery::not_started(10.0, 17.9));
        assert!(CaptureRecovery::not_started(10.0, 18.0));
        let mut recovery = CaptureRecovery::new();
        assert!(!recovery.should_attempt(0.0));
        assert!(recovery.lose());
        assert!(!recovery.lose());
        assert!(recovery.should_attempt(0.0));
        recovery.attempt(0.0);
        assert!(!recovery.should_attempt(5.0));
        recovery.finished(false);
        assert!(!recovery.should_attempt(1.9));
        assert!(recovery.should_attempt(2.0));
        recovery.attempt(2.0);
        recovery.finished(false);
        assert!(!recovery.should_attempt(6.9));
        assert!(recovery.should_attempt(7.0));
        for time in [7.0, 17.0, 47.0, 77.0, 107.0] {
            assert!(recovery.should_attempt(time));
            recovery.attempt(time);
            recovery.finished(false);
        }
        assert!(!recovery.should_attempt(136.0));
        assert!(recovery.should_attempt(137.0));
        recovery.attempt(137.0);
        recovery.finished(true);
        assert!(!recovery.lost());
        assert!(!recovery.should_attempt(500.0));
    }

    #[test]
    fn devices_are_followed_only_to_a_new_one() {
        let current = Some("BuiltInSpeakerDevice");
        assert!(DeviceFollow::follows(current, Some("CC-68:output")));
        assert!(!DeviceFollow::follows(
            current,
            Some("BuiltInSpeakerDevice")
        ));
        assert!(!DeviceFollow::follows(current, None));
        assert!(!DeviceFollow::follows(current, Some("")));
        assert!(DeviceFollow::follows(None, Some("BuiltInSpeakerDevice")));
    }

    #[test]
    fn a_meeting_microphone_follows_the_default_only_when_opened_as_it() {
        let built_in = Some("coreaudio:BuiltInMicrophoneDevice");
        let speaker = Some("coreaudio:AC-EF-00:input");
        // `microphone = "system"`, or unset on a computer with no microphone of its own.
        let as_default = false;
        assert!(DeviceFollow::moves_mic(as_default, built_in, speaker));
        assert!(!DeviceFollow::moves_mic(as_default, built_in, built_in));
        assert!(!DeviceFollow::moves_mic(as_default, built_in, None));
        // Unset on a computer with its own, or a chosen device: a Bluetooth speaker that becomes
        // the default does not take it over.
        let held = true;
        assert!(!DeviceFollow::moves_mic(held, built_in, speaker));
        assert!(!DeviceFollow::moves_mic(
            held,
            Some("coreaudio:usb"),
            built_in
        ));
    }

    /// Going back to the chosen microphone mid-call: not while it is unlisted, which
    /// the caller asks first; one try at a time; 5 s after the loss or a failed try; at once
    /// once it came back and went again.
    #[test]
    fn the_chosen_microphone_is_tried_again_paced() {
        let mut back = ChosenMicReturn::new();
        // Not connected at Record: tried as soon as it is listed.
        assert!(back.due(0.0));
        back.attempt();
        assert!(back.trying());
        assert!(!back.due(1.0), "one try at a time");
        back.finished(false, 2.0);
        assert!(!back.due(6.9));
        assert!(back.due(7.0));
        back.attempt();
        back.finished(true, 8.0);
        assert!(!back.trying());
        // Lost mid-call: not opened again at once, while it may still be listed as it goes.
        back.lost(100.0);
        assert!(!back.due(100.0));
        assert!(!back.due(104.9));
        assert!(back.due(105.0));
        // Lost while a try ran: the try is over, and the wait starts again.
        back.attempt();
        back.lost(200.0);
        assert!(!back.trying());
        assert!(back.due(205.0));
    }

    #[test]
    fn sides_write_lowercase_names() {
        let gap = CaptureGap::new(Them, 1.0, 2.0, "the tap stopped");
        assert_eq!(
            serde_json::to_value(&gap).unwrap(),
            serde_json::json!({"side": "them", "start": 1.0, "end": 2.0, "reason": "the tap stopped"})
        );
        assert_eq!(You.label(), "You");
        assert_eq!(Them.label(), "Them");
    }
}
