//! The two sounds of a dictation, made from sine waves: a soft tap that rises as the microphone
//! starts listening, and the same tap falling as it stops. Short and quiet, so they can be heard
//! without getting in the way of the first word.

use std::f64::consts::TAU;

/// When a sound is played.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    /// The microphone is listening.
    Start,
    /// The microphone has stopped.
    Stop,
}

/// How long each sound lasts, in seconds.
pub const LENGTH: f64 = 0.16;

/// The two notes, in Hz (G4 and D5): a fifth apart, so up and down are easy to tell.
const LOW: f64 = 392.0;
const HIGH: f64 = 587.33;
/// When the second note begins, in seconds.
const SECOND_NOTE: f64 = 0.055;
/// How long a note takes to reach full loudness; without it, it would click.
const ATTACK: f64 = 0.003;
/// How fast a note dies away: to about a third in this long.
const DECAY: f64 = 0.022;
/// The last part of the sound, faded to silence so that it does not end in a click.
const FADE: f64 = 0.02;
/// A note's loudness, where 1.0 is the loudest a sample can be.
const LOUDNESS: f64 = 0.16;

impl Sound {
    /// The sound as mono samples at `rate` samples a second.
    pub fn samples(self, rate: u32) -> Vec<f32> {
        let (first, second) = match self {
            Self::Start => (LOW, HIGH),
            Self::Stop => (HIGH, LOW),
        };
        let rate = f64::from(rate);
        let count = (LENGTH * rate).round() as usize;
        (0..count)
            .map(|i| {
                let at = i as f64 / rate;
                let fade = ((LENGTH - at) / FADE).min(1.0);
                (LOUDNESS * fade * (note(first, at) + note(second, at - SECOND_NOTE))) as f32
            })
            .collect()
    }
}

/// A note of `pitch` Hz, `at` seconds after it began: the tone with a little of its octave, which
/// dies away sooner, as a tapped bar's does. Silent before it begins.
fn note(pitch: f64, at: f64) -> f64 {
    if at < 0.0 {
        return 0.0;
    }
    let attack = (at / ATTACK).min(1.0);
    let tone = (TAU * pitch * at).sin() * (-at / DECAY).exp();
    let octave = (TAU * 2.0 * pitch * at).sin() * (-at / (DECAY / 3.0)).exp();
    attack * (tone + 0.2 * octave)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// How strong `pitch` is in `samples`.
    fn strength(samples: &[f32], pitch: f64) -> f64 {
        let (mut re, mut im) = (0.0, 0.0);
        for (i, sample) in samples.iter().enumerate() {
            let angle = TAU * pitch * i as f64 / f64::from(RATE);
            re += f64::from(*sample) * angle.cos();
            im += f64::from(*sample) * angle.sin();
        }
        re.hypot(im)
    }

    #[test]
    fn start_rises_and_stop_falls() {
        let second_note = (SECOND_NOTE * f64::from(RATE)) as usize;
        for (sound, rises) in [(Sound::Start, true), (Sound::Stop, false)] {
            let samples = sound.samples(RATE);
            let (first, second) = samples.split_at(second_note);
            assert_eq!(strength(first, HIGH) < strength(first, LOW), rises);
            assert_eq!(strength(second, HIGH) > strength(second, LOW), rises);
        }
    }

    #[test]
    fn a_sound_is_as_long_and_as_quiet_at_every_rate_and_ends_in_silence() {
        for rate in [16_000, 44_100, 48_000, 96_000] {
            for sound in [Sound::Start, Sound::Stop] {
                let samples = sound.samples(rate);
                let seconds = samples.len() as f64 / f64::from(rate);
                assert!((seconds - LENGTH).abs() < 0.001, "{seconds} s at {rate}");
                let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
                assert!((0.08..0.2).contains(&peak), "peak {peak} at {rate}");
                assert_eq!(samples.first(), Some(&0.0));
                assert!(samples.last().is_some_and(|s| s.abs() < 0.001));
            }
        }
    }
}
