//! Your side's level as the microphone gave it, before echo cancelling, and after it. The
//! written half is the cleaned one, so without this a quiet recording cannot tell a quiet
//! microphone from echo cancelling taking your voice down.

/// One bin per dB from -120 dB to 0 dB.
const BINS: usize = 121;
/// Below this a frame is digital silence and counts as -120 dB.
const FLOOR_DB: f64 = -120.0;

/// A frame's level, dB below full scale.
fn frame_db(frame: &[i16]) -> f64 {
    let sum: f64 = frame
        .iter()
        .map(|&s| (f64::from(s) / 32_768.0).powi(2))
        .sum();
    let rms = (sum / frame.len() as f64).sqrt();
    if rms > 0.0 {
        (20.0 * rms.log10()).max(FLOOR_DB)
    } else {
        FLOOR_DB
    }
}

/// Frame levels counted in 1 dB bins.
#[derive(Debug, Clone)]
struct Histogram {
    counts: [u32; BINS],
    total: u64,
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            counts: [0; BINS],
            total: 0,
        }
    }
}

impl Histogram {
    fn add(&mut self, db: f64) {
        let bin = (db - FLOOR_DB).round().clamp(0.0, (BINS - 1) as f64) as usize;
        self.counts[bin] = self.counts[bin].saturating_add(1);
        self.total += 1;
    }

    /// The level that `share` of the frames are at or below, dB.
    fn percentile(&self, share: f64) -> Option<f64> {
        if self.total == 0 {
            return None;
        }
        let wanted = ((self.total as f64 * share).ceil() as u64).max(1);
        let mut seen = 0u64;
        for (bin, &count) in self.counts.iter().enumerate() {
            seen += u64::from(count);
            if seen >= wanted {
                return Some(FLOOR_DB + bin as f64);
            }
        }
        Some(0.0)
    }

    fn clear(&mut self) {
        *self = Self::default();
    }
}

/// A far-side frame above this is heard; the tap gives digital silence when nothing plays.
const FAR_HEARD_DB: f64 = -60.0;

/// The share of frames read as the noise floor (the quiet between words).
const NOISE: f64 = 0.10;
/// The share of frames below the voice level (the loud end of speech).
const VOICE: f64 = 0.95;

/// Your side's level over the whole recording, before echo cancelling.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MicLevel {
    /// The quiet between words, dB: the 10th percentile of 10 ms frames.
    pub noise_db: f64,
    /// The loud end of your voice, dB: the 95th percentile of the 10 ms frames with no far side
    /// heard, so the far side's echo through the speakers does not count as you. `None` when
    /// the far side was heard throughout.
    pub voice_db: Option<f64>,
}

/// One stretch's levels, as logged every few seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct WindowLevel {
    pub raw_noise_db: f64,
    /// The loud end of every frame, the far side's echo included.
    pub raw_loud_db: f64,
    /// The loud end of the frames with no far side heard: your voice.
    pub raw_voice_db: Option<f64>,
    pub cleaned_loud_db: Option<f64>,
    /// How much of the stretch the far side was heard, 0..=1.
    pub far_share: f64,
}

/// Counts your side's frames before and after echo cancelling.
#[derive(Debug, Default)]
pub(super) struct MicLevels {
    raw: Histogram,
    /// The raw frames with no far side heard.
    alone: Histogram,
    cleaned: Histogram,
    far_frames: u64,
    whole: Histogram,
    whole_alone: Histogram,
}

impl MicLevels {
    /// A mic frame as it came, before echo cancelling, with the far-side frame played at the
    /// same moment, if any.
    pub fn raw(&mut self, frame: &[i16], far: Option<&[i16]>) {
        if frame.is_empty() {
            return;
        }
        let db = frame_db(frame);
        self.raw.add(db);
        self.whole.add(db);
        let heard = far.is_some_and(|far| !far.is_empty() && frame_db(far) > FAR_HEARD_DB);
        if heard {
            self.far_frames += 1;
        } else {
            self.alone.add(db);
            self.whole_alone.add(db);
        }
    }

    /// The same frame after echo cancelling.
    pub fn cleaned(&mut self, frame: &[i16]) {
        if !frame.is_empty() {
            self.cleaned.add(frame_db(frame));
        }
    }

    /// The stretch since the last call, and starts the next; `None` when no frame came.
    pub fn take_window(&mut self) -> Option<WindowLevel> {
        let level = WindowLevel {
            raw_noise_db: self.raw.percentile(NOISE)?,
            raw_loud_db: self.raw.percentile(VOICE)?,
            raw_voice_db: self.alone.percentile(VOICE),
            cleaned_loud_db: self.cleaned.percentile(VOICE),
            far_share: self.far_frames as f64 / self.raw.total as f64,
        };
        self.raw.clear();
        self.alone.clear();
        self.cleaned.clear();
        self.far_frames = 0;
        Some(level)
    }

    /// The whole recording so far; `None` when no frame came.
    pub fn whole(&self) -> Option<MicLevel> {
        Some(MicLevel {
            noise_db: self.whole.percentile(NOISE)?,
            voice_db: self.whole_alone.percentile(VOICE),
        })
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

    #[test]
    fn a_square_wave_reads_its_level() {
        // 3277 is a tenth of full scale: -20 dB.
        assert!((frame_db(&tone(3277)) + 20.0).abs() < 0.01);
        assert_eq!(frame_db(&[0; 160]), FLOOR_DB);
    }

    #[test]
    fn noise_and_voice_come_from_the_quiet_and_loud_frames() {
        let mut levels = MicLevels::default();
        let speaker = tone(3277);
        let silent = vec![0i16; 160];
        for i in 0..100 {
            // 60 quiet frames at -60 dB; 10 of you at -30 dB with the far side silent; 30 of
            // the far side's echo at -20 dB, which echo cancelling takes to -40 dB.
            let (mic, far, cleaned) = match i % 10 {
                0..6 => (33, &silent, 33),
                6 => (1036, &silent, 1036),
                _ => (3277, &speaker, 328),
            };
            levels.raw(&tone(mic), Some(far));
            levels.cleaned(&tone(cleaned));
        }
        let window = levels.take_window().unwrap();
        assert_eq!(window.raw_noise_db, -60.0);
        assert_eq!(window.raw_loud_db, -20.0);
        assert_eq!(window.raw_voice_db, Some(-30.0));
        // With the echo taken down to -40 dB, your -30 dB is the cleaned side's loud end.
        assert_eq!(window.cleaned_loud_db, Some(-30.0));
        assert!((window.far_share - 0.3).abs() < 1e-9);

        // The window starts again; the whole recording keeps counting.
        assert_eq!(levels.take_window(), None);
        levels.raw(&tone(33), None);
        assert_eq!(levels.take_window().unwrap().raw_voice_db, Some(-60.0));
        let whole = levels.whole().unwrap();
        assert_eq!(whole.noise_db, -60.0);
        assert_eq!(whole.voice_db, Some(-30.0));
    }

    #[test]
    fn with_the_far_side_heard_throughout_there_is_no_voice_level() {
        let mut levels = MicLevels::default();
        levels.raw(&tone(3277), Some(&tone(3277)));
        let window = levels.take_window().unwrap();
        assert_eq!(window.raw_voice_db, None);
        assert_eq!(window.far_share, 1.0);
        assert_eq!(levels.whole().unwrap().voice_db, None);
    }

    #[test]
    fn no_frames_reads_as_none() {
        let mut levels = MicLevels::default();
        levels.raw(&[], None);
        assert_eq!(levels.take_window(), None);
        assert_eq!(levels.whole(), None);
    }
}
