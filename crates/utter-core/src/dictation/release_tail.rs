//! How long to keep listening after the key is let go: only while the person is still talking.
//! People let go a moment before their last word ends; listening on until a
//! short quiet, never longer than [`LONGEST`], keeps that word without delaying a dictation that
//! already ended in silence.

use super::void_dictation::DEAD_MICROPHONE_RMS;

/// Quiet this long after the key is let go ends the dictation.
pub const QUIET_TO_STOP: f64 = 0.12;
/// Listening never goes on longer than this after the key is let go.
pub const LONGEST: f64 = 0.6;
/// A chunk quieter than this share of the dictation's loudest chunk counts as not talking.
pub const QUIET_SHARE: f32 = 0.2;

/// What has been heard since the key was let go.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct ReleaseTail {
    since_release: f64,
    quiet: f64,
    /// Set once `heard` has said stop; later chunks change nothing.
    stopped: bool,
}

impl ReleaseTail {
    /// Takes in a chunk of `seconds` heard after the key was let go, at RMS `level`, in a
    /// dictation whose loudest chunk was `peak`. True once listening should stop.
    pub fn heard(&mut self, seconds: f64, level: f32, peak: f32) -> bool {
        if self.stopped {
            return true;
        }
        self.since_release += seconds;
        let floor = (peak * QUIET_SHARE).max(DEAD_MICROPHONE_RMS * 2.0);
        if level < floor {
            self.quiet += seconds;
        } else {
            self.quiet = 0.0;
        }
        self.stopped = self.quiet >= QUIET_TO_STOP || self.since_release >= LONGEST;
        self.stopped
    }

    /// Seconds heard since the key was let go.
    pub fn seconds(&self) -> f64 {
        self.since_release
    }

    /// Whether the audio ends on talking: listening stopped at [`LONGEST`], not on a quiet.
    /// The recognizer then pads more silence so a cut-off last word is still read.
    pub fn ended_on_speech(&self) -> bool {
        self.quiet < QUIET_TO_STOP
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHUNK: f64 = 0.02;

    /// Chunks until `heard` says stop, for a run of levels.
    fn chunks_until_stop(levels: impl IntoIterator<Item = f32>, peak: f32) -> Option<usize> {
        let mut tail = ReleaseTail::default();
        levels
            .into_iter()
            .position(|level| tail.heard(CHUNK, level, peak))
            .map(|i| i + 1)
    }

    #[test]
    fn a_dictation_that_ended_in_silence_stops_after_the_short_quiet() {
        assert_eq!(chunks_until_stop([0.01; 40], 0.3), Some(6));
    }

    #[test]
    fn a_word_still_being_said_is_heard_to_its_end() {
        let levels = [0.2; 10].into_iter().chain([0.01; 40]);
        assert_eq!(chunks_until_stop(levels, 0.3), Some(16));
    }

    #[test]
    fn listening_never_runs_past_the_longest_tail() {
        assert_eq!(chunks_until_stop([0.25; 100], 0.3), Some(30));
    }

    #[test]
    fn only_a_tail_cut_off_by_the_longest_ends_on_speech() {
        let mut talking = ReleaseTail::default();
        while !talking.heard(CHUNK, 0.25, 0.3) {}
        assert!(talking.ended_on_speech());
        let mut quiet = ReleaseTail::default();
        while !quiet.heard(CHUNK, 0.01, 0.3) {}
        assert!(!quiet.ended_on_speech());
        // The capture's last chunks, read after the stop, change nothing.
        quiet.heard(CHUNK, 0.25, 0.3);
        assert!(!quiet.ended_on_speech());
        assert!((quiet.seconds() - 6.0 * CHUNK).abs() < 1e-9);
    }

    #[test]
    fn quiet_is_judged_against_the_dictation_and_a_floor() {
        // 0.05 is talking in a quiet dictation (peak 0.1)…
        assert_eq!(chunks_until_stop([0.05; 100], 0.1), Some(30));
        // …and quiet in a loud one (peak 0.6).
        assert_eq!(chunks_until_stop([0.05; 100], 0.6), Some(6));
        // A near-silent dictation still stops on real silence.
        assert_eq!(chunks_until_stop([0.0; 100], 0.004), Some(6));
    }
}
