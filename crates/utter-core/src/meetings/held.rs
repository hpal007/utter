//! Stretches when your side of a meeting is held out of the recording: while a dictation's
//! microphone is open, and while you are muted in the call app. Times are host-clock seconds;
//! the mic half is silenced over each stretch.

/// Why your side is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldReason {
    Dictating,
    CallMuted,
}

/// Seconds a dictation's stretch starts before its microphone opens and ends after it closes,
/// so its first and last words stay out of the meeting.
pub const DICTATION_BEFORE: f64 = 0.3;
pub const DICTATION_AFTER: f64 = 0.5;

/// Stretches that ended this long ago, in seconds, are forgotten.
const FORGET_AFTER: f64 = 600.0;

/// One stretch your side is held for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeldStretch {
    /// Counts up from 1 in the order stretches begin.
    pub id: u64,
    pub reason: HoldReason,
    pub start: f64,
    /// `None` while it lasts.
    pub end: Option<f64>,
}

impl HeldStretch {
    /// Whether it covers host time `at`.
    pub fn covers(&self, at: f64) -> bool {
        at >= self.start && self.end.is_none_or(|end| at < end)
    }
}

/// The stretches your side is held for, oldest first; at most one open stretch per reason.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Holds {
    stretches: Vec<HeldStretch>,
    last_id: u64,
}

impl Holds {
    /// Opens a stretch for `reason` at `start`, unless one is already open. Also forgets
    /// stretches that ended long ago.
    pub fn begin(&mut self, reason: HoldReason, start: f64) {
        if self.holding(reason) {
            return;
        }
        self.stretches
            .retain(|s| s.end.is_none_or(|end| end > start - FORGET_AFTER));
        self.last_id += 1;
        self.stretches.push(HeldStretch {
            id: self.last_id,
            reason,
            start,
            end: None,
        });
    }

    /// Closes the open stretch for `reason` at `end`, if there is one.
    pub fn end(&mut self, reason: HoldReason, end: f64) {
        if let Some(stretch) = self
            .stretches
            .iter_mut()
            .rev()
            .find(|s| s.reason == reason && s.end.is_none())
        {
            stretch.end = Some(end.max(stretch.start));
        }
    }

    /// Whether a stretch for `reason` is open.
    pub fn holding(&self, reason: HoldReason) -> bool {
        self.stretches
            .iter()
            .any(|s| s.reason == reason && s.end.is_none())
    }

    /// The stretches, oldest first.
    pub fn stretches(&self) -> &[HeldStretch] {
        &self.stretches
    }

    /// Zeroes the samples any stretch covers, where `samples[0]` is at host time `start` and
    /// `rate` is samples per second. Returns how many were zeroed.
    pub fn silence(&self, samples: &mut [i16], start: f64, rate: f64) -> usize {
        let end = start + samples.len() as f64 / rate;
        let over: Vec<&HeldStretch> = self
            .stretches
            .iter()
            .filter(|s| s.start < end && s.end.is_none_or(|to| to > start))
            .collect();
        if over.is_empty() {
            return 0;
        }
        let mut silenced = 0;
        for (index, sample) in samples.iter_mut().enumerate() {
            let at = start + index as f64 / rate;
            if over.iter().any(|s| s.covers(at)) {
                *sample = 0;
                silenced += 1;
            }
        }
        silenced
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stretch_silences_what_it_covers_and_no_more() {
        let mut holds = Holds::default();
        holds.begin(HoldReason::CallMuted, 10.5);
        holds.end(HoldReason::CallMuted, 10.75);
        let mut samples = vec![7i16; 100];
        // 100 samples at 100 a second, from 10.0 s: 10.5 to 10.75 is samples 50 to 74.
        assert_eq!(holds.silence(&mut samples, 10.0, 100.0), 25);
        assert!(samples[..50].iter().all(|&s| s == 7));
        assert!(samples[50..75].iter().all(|&s| s == 0));
        assert!(samples[75..].iter().all(|&s| s == 7));
    }

    #[test]
    fn an_open_stretch_silences_to_the_end() {
        let mut holds = Holds::default();
        holds.begin(HoldReason::Dictating, 1.0);
        let mut samples = vec![7i16; 100];
        holds.silence(&mut samples, 0.5, 100.0);
        assert!(samples[..50].iter().all(|&s| s == 7));
        assert!(samples[50..].iter().all(|&s| s == 0));
        assert!(holds.holding(HoldReason::Dictating));
        assert!(!holds.holding(HoldReason::CallMuted));
    }

    #[test]
    fn each_reason_holds_on_its_own() {
        let mut holds = Holds::default();
        holds.begin(HoldReason::CallMuted, 1.0);
        holds.begin(HoldReason::Dictating, 2.0);
        holds.begin(HoldReason::Dictating, 2.5);
        holds.end(HoldReason::CallMuted, 3.0);
        assert_eq!(holds.stretches().len(), 2);
        assert!(holds.holding(HoldReason::Dictating));
        holds.end(HoldReason::Dictating, 4.0);
        let mut samples = vec![7i16; 600];
        holds.silence(&mut samples, 0.0, 100.0);
        assert!(samples[..100].iter().all(|&s| s == 7));
        assert!(samples[100..400].iter().all(|&s| s == 0));
        assert!(samples[400..].iter().all(|&s| s == 7));
    }

    #[test]
    fn stretches_long_over_are_forgotten() {
        let mut holds = Holds::default();
        holds.begin(HoldReason::Dictating, 0.0);
        holds.end(HoldReason::Dictating, 1.0);
        holds.begin(HoldReason::Dictating, 1000.0);
        holds.end(HoldReason::Dictating, 1001.0);
        holds.begin(HoldReason::Dictating, 1002.0);
        assert_eq!(
            holds.stretches().iter().map(|s| s.id).collect::<Vec<_>>(),
            [2, 3]
        );
    }
}
