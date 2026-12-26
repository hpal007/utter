//! Turns your side back up while the call has the microphone turned down. WhatsApp and FaceTime
//! process the built-in microphone for their call, and while they hold it every other app hears
//! it 20 to 45 dB quieter, the room's noise and your voice alike: a quiet room's -62 dB falls to
//! -77 to -88 dB. Speech that quiet goes mostly unrecognised. Since the noise falls as far as the
//! voice, the noise floor shows it: below `ENGAGE_DB` your side is raised until the floor is back
//! near `TARGET_DB`, by at most `MAX_BOOST_DB`, before echo cancelling.
//!
//! The boost holds steady. AEC3 learns the path from the speakers to the microphone, and a gain
//! that moves before it is a path that moves, so the far side's echo comes through. So the floor
//! is read only from frames with the far side silent (its echo through the speakers would raise
//! it), over 10 s (so a long sentence does not), and the boost stops only after the floor has
//! stayed up for 5 s. A microphone whose voice comes in loud (AirPods, whose own noise
//! suppression leaves a floor that looks turned down) is never turned up.

/// A noise floor below this, dB, means the call has the microphone turned down.
const ENGAGE_DB: f64 = -72.0;
/// The boost stops once the floor stays above this, dB.
const RELEASE_DB: f64 = -66.0;
/// Where the boost brings the noise floor, dB: a quiet room as an unprocessed mic hears it.
const TARGET_DB: f64 = -60.0;
/// The most the boost raises your side, dB.
const MAX_BOOST_DB: f64 = 30.0;
/// How fast the boost moves toward what the floor asks for, dB per 10 ms frame: 5 dB a second.
const BOOST_STEP_DB: f64 = 0.05;
/// Frames with the far side silent the floor is read over: 10 s of them.
const FLOOR_FRAMES: usize = 1000;
/// Frames needed before the floor says anything: 1 s.
const FLOOR_MIN_FRAMES: usize = 100;
/// The share of those frames at or below the floor.
const FLOOR_SHARE: f64 = 0.1;
/// The share of those frames below the voice's loud end.
const VOICE_SHARE: f64 = 0.95;
/// A voice's loud end above this, dB, is a microphone the call has not turned down: a turned-down
/// built-in mic's voice was -45 to -62 dB on the recorded calls, AirPods' -15 to -19 dB.
const LOUD_VOICE_DB: f64 = -30.0;
/// Frames in a row the floor must stay above `RELEASE_DB` before the boost stops: 5 s.
const RELEASE_FRAMES: u32 = 500;
/// A far-side frame above this is heard; the tap gives digital silence when nothing plays.
const FAR_HEARD_DB: f64 = -60.0;
/// Frames after the far side was last heard whose mic still holds its echo: 300 ms.
const ECHO_TAIL_FRAMES: u32 = 30;
/// The loudest a boosted sample may be, so the boost never clips your voice.
const PEAK_LIMIT: f64 = 30_000.0;
/// One bin per dB from -120 dB to 0 dB.
const BINS: usize = 121;

/// A frame's level, dB below full scale; -120 dB for silence.
fn frame_db(frame: &[i16]) -> f64 {
    let sum: f64 = frame.iter().map(|&s| f64::from(s).powi(2)).sum();
    let rms = (sum / frame.len().max(1) as f64).sqrt() / 32_768.0;
    if rms > 0.0 {
        (20.0 * rms.log10()).max(-120.0)
    } else {
        -120.0
    }
}

/// A change in whether your side is being turned up, for the log.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum BoostChange {
    Started {
        floor_db: f64,
    },
    Stopped {
        floor_db: f64,
    },
    /// Your voice came in loud, so this microphone is not turned down.
    Loud {
        voice_db: f64,
    },
}

/// The last `FLOOR_FRAMES` levels, counted in 1 dB bins.
#[derive(Debug)]
struct Window {
    bins: std::collections::VecDeque<u8>,
    counts: [u32; BINS],
}

impl Default for Window {
    fn default() -> Self {
        Self {
            bins: std::collections::VecDeque::with_capacity(FLOOR_FRAMES),
            counts: [0; BINS],
        }
    }
}

impl Window {
    fn add(&mut self, db: f64) {
        if self.bins.len() == FLOOR_FRAMES
            && let Some(old) = self.bins.pop_front()
        {
            self.counts[usize::from(old)] -= 1;
        }
        let bin = (db + 120.0).round().clamp(0.0, (BINS - 1) as f64) as u8;
        self.bins.push_back(bin);
        self.counts[usize::from(bin)] += 1;
    }

    /// The level `share` of the frames are at or below, dB; `None` until there are enough.
    fn percentile(&self, share: f64) -> Option<f64> {
        if self.bins.len() < FLOOR_MIN_FRAMES {
            return None;
        }
        let wanted = ((self.bins.len() as f64 * share).ceil() as u32).max(1);
        let mut seen = 0;
        for (bin, &count) in self.counts.iter().enumerate() {
            seen += count;
            if seen >= wanted {
                return Some(bin as f64 - 120.0);
            }
        }
        Some(0.0)
    }
}

/// Follows your side's noise floor and raises frames while it says the call turned the mic down.
#[derive(Debug, Default)]
pub(super) struct MicBoost {
    /// Your side's levels with the far side silent.
    window: Window,
    active: bool,
    /// This microphone's voice came in loud: it is never turned up.
    loud: bool,
    /// Frames in a row the floor has been above `RELEASE_DB` while active.
    above: u32,
    /// Frames since the far side was last heard, up to `ECHO_TAIL_FRAMES`.
    since_far: u32,
    boost_db: f64,
    boosted_frames: u64,
    most_db: f64,
}

impl MicBoost {
    /// Raises `frame` in place by the current boost, after counting it toward the floor. `far` is
    /// the far-side frame played at the same moment, if any.
    pub fn apply(&mut self, frame: &mut [i16], far: Option<&[i16]>) -> Option<BoostChange> {
        // Digital silence (a mic not started yet, or muted in hardware) says nothing of the room.
        if frame.iter().all(|&s| s == 0) {
            return None;
        }
        if far.is_some_and(|far| !far.is_empty() && frame_db(far) > FAR_HEARD_DB) {
            self.since_far = 0;
        } else {
            self.since_far = (self.since_far + 1).min(ECHO_TAIL_FRAMES);
        }
        // While the far side or its echo is in the mic, the boost holds where it is.
        let mut change = None;
        if self.since_far >= ECHO_TAIL_FRAMES {
            self.window.add(frame_db(frame));
            change = self.follow();
        }
        if self.boost_db > 0.0 {
            let peak = frame
                .iter()
                .map(|&s| f64::from(s).abs())
                .fold(0.0, f64::max);
            let mut gain = 10f64.powf(self.boost_db / 20.0);
            if peak * gain > PEAK_LIMIT {
                gain = (PEAK_LIMIT / peak).max(1.0);
            }
            for sample in frame.iter_mut() {
                *sample = (f64::from(*sample) * gain)
                    .round()
                    .clamp(-32_767.0, 32_767.0) as i16;
            }
            self.boosted_frames += 1;
            self.most_db = self.most_db.max(self.boost_db);
        }
        change
    }

    /// Decides from the window whether to boost and by how much, and moves the boost a step.
    fn follow(&mut self) -> Option<BoostChange> {
        let (Some(floor), Some(voice)) = (
            self.window.percentile(FLOOR_SHARE),
            self.window.percentile(VOICE_SHARE),
        ) else {
            return None;
        };
        let mut change = None;
        if !self.loud && voice > LOUD_VOICE_DB {
            self.loud = true;
            self.active = false;
            change = Some(BoostChange::Loud { voice_db: voice });
        } else if !self.loud && !self.active && floor < ENGAGE_DB {
            self.active = true;
            self.above = 0;
            change = Some(BoostChange::Started { floor_db: floor });
        } else if self.active {
            self.above = if floor > RELEASE_DB {
                self.above + 1
            } else {
                0
            };
            if self.above >= RELEASE_FRAMES {
                self.active = false;
                change = Some(BoostChange::Stopped { floor_db: floor });
            }
        }
        let wanted = if self.active {
            (TARGET_DB - floor).clamp(0.0, MAX_BOOST_DB)
        } else {
            0.0
        };
        self.boost_db += (wanted - self.boost_db).clamp(-BOOST_STEP_DB, BOOST_STEP_DB);
        change
    }

    /// Starts over for another microphone: what this one's levels said says nothing of it.
    /// `true` when your side was being turned up.
    pub fn restart(&mut self) -> bool {
        let was = self.boost_db > 0.0;
        let (boosted_frames, most_db) = (self.boosted_frames, self.most_db);
        *self = Self {
            boosted_frames,
            most_db,
            ..Self::default()
        };
        was
    }

    /// The boost now, dB.
    pub fn boost_db(&self) -> f64 {
        self.boost_db
    }

    /// Seconds of 10 ms frames raised so far, and the most they were raised, dB.
    pub fn boosted(&self, frame_seconds: f64) -> Option<(f64, f64)> {
        (self.boosted_frames > 0)
            .then_some((self.boosted_frames as f64 * frame_seconds, self.most_db))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn tone(amplitude: i16) -> Vec<i16> {
        (0..160)
            .map(|i| if i % 2 == 0 { amplitude } else { -amplitude })
            .collect()
    }

    /// Runs `seconds` of a call with the far side silent: a floor at `floor` with a word at
    /// `voice` every 0.5 s.
    fn run(boost: &mut MicBoost, seconds: usize, floor: i16, voice: i16) -> Vec<i16> {
        let mut last = Vec::new();
        for i in 0..seconds * 100 {
            let mut frame = tone(if i % 50 < 10 { voice } else { floor });
            boost.apply(&mut frame, None);
            last = frame;
        }
        last
    }

    #[test]
    fn a_turned_down_mic_is_raised_until_its_floor_is_back() {
        let mut boost = MicBoost::default();
        // A floor at -86 dB (2 / 32768 is -84 dB) and a voice at -60 dB, as on a FaceTime call.
        let last = run(&mut boost, 10, 2, 33);
        assert!(boost.active);
        assert!(
            (boost.boost_db() - 24.0).abs() < 2.0,
            "{}",
            boost.boost_db()
        );
        let out = frame_db(&last);
        assert!(
            (out - -60.0).abs() < 3.0,
            "the floor comes out at {out:.1} dB"
        );
        let (seconds, most) = boost.boosted(0.01).unwrap();
        assert!(seconds > 8.0 && most > 20.0, "{seconds} {most}");
    }

    #[test]
    fn a_mic_at_its_usual_level_is_left_alone() {
        let mut boost = MicBoost::default();
        // A floor at -54 dB and a voice at -20 dB.
        let last = run(&mut boost, 10, 66, 3277);
        assert_eq!(boost.boost_db(), 0.0);
        assert_eq!(last, tone(66));
        assert_eq!(boost.boosted(0.01), None);
    }

    #[test]
    fn the_boost_stops_when_the_call_lets_go_of_the_mic() {
        let mut boost = MicBoost::default();
        run(&mut boost, 10, 2, 33);
        assert!(boost.active);
        // A floor at -54 dB and a voice at -40 dB: the call has let go, you are not loud.
        run(&mut boost, 30, 66, 328);
        assert!(!boost.active);
        assert!(!boost.loud);
        assert_eq!(boost.boost_db(), 0.0);
    }

    #[test]
    fn a_long_sentence_does_not_stop_the_boost() {
        let mut boost = MicBoost::default();
        run(&mut boost, 10, 2, 33);
        let before = boost.boost_db();
        // 4 s of you talking without a pause, at -50 dB as the turned-down mic hears it.
        for _ in 0..400 {
            assert_eq!(boost.apply(&mut tone(104), None), None);
        }
        assert!(boost.active);
        assert!(
            (boost.boost_db() - before).abs() < 1.0,
            "{before} {}",
            boost.boost_db()
        );
    }

    #[test]
    fn the_far_side_neither_moves_nor_stops_the_boost() {
        let mut boost = MicBoost::default();
        run(&mut boost, 10, 2, 33);
        let before = boost.boost_db();
        // 20 s of the far side talking, its echo at -50 dB in the mic, as the Air's speakers gave.
        let far = tone(3277);
        for _ in 0..2000 {
            assert_eq!(boost.apply(&mut tone(104), Some(&far)), None);
        }
        assert!(boost.active);
        assert_eq!(boost.boost_db(), before);
    }

    #[test]
    fn a_loud_voice_is_never_turned_up() {
        let mut boost = MicBoost::default();
        // AirPods: a floor at -74 dB that looks turned down, a voice at -16 dB.
        let mut changes = Vec::new();
        for i in 0..3000 {
            let mut frame = tone(if i % 50 < 10 { 5193 } else { 7 });
            changes.extend(boost.apply(&mut frame, None));
        }
        assert!(
            matches!(changes.last(), Some(BoostChange::Loud { .. })),
            "{changes:?}"
        );
        assert!(boost.loud);
        assert_eq!(boost.boost_db(), 0.0);
    }

    #[test]
    fn another_microphone_starts_over() {
        let mut boost = MicBoost::default();
        run(&mut boost, 10, 2, 33);
        assert!(boost.restart());
        assert_eq!(boost.boost_db(), 0.0);
        assert!(!boost.active);
        assert!(
            boost.boosted(0.01).is_some(),
            "what was boosted still counts"
        );
        assert!(!boost.restart());
    }

    #[test]
    fn digital_silence_is_not_a_turned_down_mic() {
        let mut boost = MicBoost::default();
        for _ in 0..500 {
            assert_eq!(boost.apply(&mut [0; 160], None), None);
        }
        assert_eq!(boost.boost_db(), 0.0);
    }

    #[test]
    fn a_loud_frame_is_not_clipped() {
        let mut boost = MicBoost::default();
        run(&mut boost, 10, 2, 33);
        let mut shout = tone(3277);
        boost.apply(&mut shout, None);
        assert!(shout.iter().all(|&s| f64::from(s).abs() <= PEAK_LIMIT));
    }
}
