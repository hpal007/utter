//! Whether a recording carries speech at all, judged from its duration, its levels and its words.

use crate::unicode_text::{is_punctuation_or_symbol, is_whitespace_or_newline};

/// Shortest recording, in seconds, treated as a dictation.
pub const MINIMUM_DURATION: f64 = 0.30;

/// Peak RMS below which the microphone delivered no signal at all.
pub const DEAD_MICROPHONE_RMS: f32 = 0.003;

/// A buffer's RMS at full scale, the most a microphone is made to deliver; capture clamps RMS
/// to it.
pub const FULL_SCALE_RMS: f32 = 1.0;

/// Share of a recording at full scale from which noise, not a voice, filled the microphone.
pub const DROWNED_SHARE: f64 = 0.2;

/// The headline when nothing was heard.
const NOTHING_HEARD: &str = "Nothing heard";

/// What a finished recording held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Words were heard.
    Speech,
    /// Too brief to hold a word.
    TooShort,
    /// Long enough, but the microphone delivered no signal at all.
    Silent,
    /// The microphone sat at full scale for much of it: noise drowned out the voice.
    Drowned,
    /// The microphone had a signal, and the recogniser made no words of it.
    NoWords,
}

impl Verdict {
    /// Whether the microphone is to blame, silent or drowned in noise, so the notice says
    /// something to fix every time; otherwise nothing was said, which a person soon knows.
    pub fn microphone_at_fault(self) -> bool {
        matches!(self, Verdict::Silent | Verdict::Drowned)
    }

    /// The logged name.
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Speech => "speech",
            Verdict::TooShort => "tooShort",
            Verdict::Silent => "silent",
            Verdict::Drowned => "drowned",
            Verdict::NoWords => "noWords",
        }
    }
}

/// A recording's buffers as the verdict weighs them: the loudest, and how long the microphone
/// sat at full scale.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Levels {
    peak_rms: f32,
    seconds: f64,
    full_scale_seconds: f64,
}

impl Levels {
    /// Takes in a buffer of `seconds` whose RMS was `rms`.
    pub fn heard(&mut self, seconds: f64, rms: f32) {
        self.peak_rms = self.peak_rms.max(rms);
        self.seconds += seconds;
        if rms >= FULL_SCALE_RMS {
            self.full_scale_seconds += seconds;
        }
    }

    /// The loudest buffer's RMS.
    pub fn peak_rms(&self) -> f32 {
        self.peak_rms
    }

    /// The share of the audio at full scale, 0..=1.
    pub fn full_scale_share(&self) -> f64 {
        if self.seconds > 0.0 {
            self.full_scale_seconds / self.seconds
        } else {
            0.0
        }
    }
}

/// The verdict for a finished recording held `duration` seconds, whose buffers measured
/// `levels` and in which the recogniser heard `transcript`.
pub fn verdict(duration: f64, levels: &Levels, transcript: &str) -> Verdict {
    if duration < MINIMUM_DURATION {
        Verdict::TooShort
    } else if levels.peak_rms < DEAD_MICROPHONE_RMS {
        Verdict::Silent
    } else if levels.full_scale_share() >= DROWNED_SHARE {
        Verdict::Drowned
    } else if is_wordless(transcript) {
        Verdict::NoWords
    } else {
        Verdict::Speech
    }
}

/// True when a transcript is empty or holds only punctuation, symbols and whitespace.
fn is_wordless(transcript: &str) -> bool {
    transcript
        .chars()
        .all(|c| is_whitespace_or_newline(c) || is_punctuation_or_symbol(c))
}

/// A notice's two lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub detail: String,
}

/// The notice for a recording that was not speech, naming `microphone` when it is to blame.
/// Nothing said (too short, or no words made of it) is the headline alone; a detail is kept for
/// what the microphone is to blame for, since a click there opens its fix.
pub fn notice(verdict: Verdict, microphone: &str) -> Option<Notice> {
    let nothing_heard = |detail: &str| Notice {
        title: NOTHING_HEARD.into(),
        detail: detail.into(),
    };
    match verdict {
        Verdict::Speech => None,
        Verdict::TooShort | Verdict::NoWords => Some(nothing_heard("")),
        Verdict::Silent => Some(nothing_heard("The microphone sent no sound.")),
        Verdict::Drowned => Some(Notice {
            title: match microphone.trim() {
                "" => "Noise on the microphone".into(),
                name => format!("Noise on {name}"),
            },
            detail: "Try another one.".into(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One buffer of `seconds` at `rms`.
    fn level(seconds: f64, rms: f32) -> Levels {
        let mut levels = Levels::default();
        levels.heard(seconds, rms);
        levels
    }

    /// A very short clip is too short, however loud.
    #[test]
    fn an_instant_tap_is_not_a_dictation() {
        assert_eq!(
            verdict(0.17, &level(0.17, 0.0265), "and"),
            Verdict::TooShort
        );
        assert_eq!(verdict(0.26, &level(0.26, 0.0255), "."), Verdict::TooShort);
        assert_eq!(
            verdict(0.13, &level(0.13, 0.0014), "Parkway."),
            Verdict::TooShort
        );
        assert_eq!(verdict(0.2, &level(0.2, 1.0), ""), Verdict::TooShort);
        assert!(notice(Verdict::TooShort, "").is_some());
    }

    #[test]
    fn a_dead_microphone_is_not_a_dictation() {
        assert_eq!(verdict(2.04, &level(2.04, 0.0), ""), Verdict::Silent);
        // A signal the recogniser made nothing of is its own reason, never blamed on the
        // microphone.
        assert_ne!(
            notice(Verdict::NoWords, "MacBook Pro Microphone"),
            notice(Verdict::Silent, "MacBook Pro Microphone")
        );
    }

    #[test]
    fn quiet_and_brief_speech_still_passes() {
        assert_eq!(
            verdict(0.34, &level(0.34, 0.0082), "Yeah."),
            Verdict::Speech
        );
        assert_eq!(
            verdict(0.47, &level(0.47, 0.0836), "I hate it."),
            Verdict::Speech
        );
        assert_eq!(
            verdict(3.49, &level(3.49, 0.0097), "twelve words"),
            Verdict::Speech
        );
        assert_eq!(notice(Verdict::Speech, "MacBook Pro Microphone"), None);
    }

    #[test]
    fn a_signal_without_words_is_no_words() {
        assert_eq!(verdict(2.0, &level(2.0, 0.05), " . "), Verdict::NoWords);
    }

    #[test]
    fn full_scale_from_a_fifth_of_the_audio_is_drowned() {
        let mut levels = level(4.0, 0.01);
        levels.heard(1.0, 1.0);
        assert_eq!(levels.full_scale_share(), 0.2);
        assert_eq!(verdict(5.0, &levels, "words"), Verdict::Drowned);

        let mut levels = level(4.02, 0.01);
        levels.heard(0.98, 1.0);
        assert_eq!(verdict(5.0, &levels, "words"), Verdict::Speech);
    }

    #[test]
    fn no_audio_is_never_at_full_scale() {
        assert_eq!(Levels::default().full_scale_share(), 0.0);
    }

    #[test]
    fn punctuation_only_is_wordless() {
        assert!(is_wordless(""));
        assert!(is_wordless("."));
        assert!(is_wordless("  \n "));
        assert!(is_wordless("..., ?!"));
    }

    #[test]
    fn real_words_are_not_wordless() {
        assert!(!is_wordless("Yeah."));
        assert!(!is_wordless("and"));
        assert!(!is_wordless("नमस्ते"));
    }

    #[test]
    fn only_a_silent_or_drowned_microphone_is_at_fault() {
        assert!(Verdict::Silent.microphone_at_fault());
        assert!(Verdict::Drowned.microphone_at_fault());
        assert!(!Verdict::TooShort.microphone_at_fault());
        assert!(!Verdict::NoWords.microphone_at_fault());
    }

    #[test]
    fn logged_names_are_camel_case() {
        assert_eq!(Verdict::TooShort.as_str(), "tooShort");
        assert_eq!(Verdict::NoWords.as_str(), "noWords");
        assert_eq!(Verdict::Drowned.as_str(), "drowned");
    }
}
