//! Echo cancellation for a meeting's mic half: WebRTC AEC3 through the C shim in
//! native/webrtc-aec, at 16 kHz mono in 10 ms frames, with AEC and high-pass on and noise
//! suppression and gain control off. Until the far side has had 5 s of audio and then a 0.5 s
//! pause, a second AEC3 with its linear filter off cleans the mic, because the main one lets
//! bursts of echo through while it converges.

use std::ffi::c_int;
use std::ptr::NonNull;

/// The shim's canceller, opaque.
#[repr(C)]
struct UtterAec {
    _private: [u8; 0],
}

/// `UtterAECStats` in `native/webrtc-aec/utter_aec.h`.
#[repr(C)]
#[derive(Default)]
struct RawStats {
    has_delay_ms: i32,
    delay_ms: i32,
    has_delay_median_ms: i32,
    delay_median_ms: i32,
    has_erl: i32,
    erl: f64,
    has_erle: i32,
    erle: f64,
    has_divergent_filter_fraction: i32,
    divergent_filter_fraction: f64,
    has_handed_over_s: i32,
    handed_over_s: f64,
}

unsafe extern "C" {
    fn utter_aec_create(sample_rate: c_int) -> *mut UtterAec;
    fn utter_aec_destroy(aec: *mut UtterAec);
    fn utter_aec_frame_samples(aec: *const UtterAec) -> c_int;
    fn utter_aec_analyze_render(aec: *mut UtterAec, frame: *const i16) -> c_int;
    fn utter_aec_process_capture(aec: *mut UtterAec, frame: *mut i16) -> c_int;
    fn utter_aec_stats(aec: *mut UtterAec, out: *mut RawStats) -> c_int;
}

/// The rate the canceller runs at; the meeting halves' rate.
pub const SAMPLE_RATE: u32 = 16_000;

#[derive(Debug, thiserror::Error)]
pub enum AecError {
    #[error("WebRTC audio processing could not be created")]
    Create,
    #[error("AEC3 takes {expected}-sample frames, not {given}")]
    FrameSize { expected: usize, given: usize },
    #[error("AEC3 refused a frame: status {0}")]
    Status(i32),
}

/// What AEC3 says about the call so far: its delay estimate and how much echo it removes.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AecStats {
    /// The delay estimate now, in ms.
    pub delay_ms: Option<i32>,
    /// The median delay over the last stretch, in ms.
    pub delay_median_ms: Option<i32>,
    /// Echo return loss, dB.
    pub erl: Option<f64>,
    /// Echo return loss enhancement, dB: how far the echo was taken down.
    pub erle: Option<f64>,
    /// The share of time the linear filter diverged.
    pub divergent_filter_fraction: Option<f64>,
    /// Seconds of mic audio cleaned when the main AEC3 took over from the start-up one; `None`
    /// until it has.
    pub handed_over_s: Option<f64>,
}

/// One call's canceller. Owned by one worker thread.
#[derive(Debug)]
pub struct EchoCanceller {
    raw: NonNull<UtterAec>,
    frame: usize,
}

// SAFETY: the shim's canceller has no thread affinity; `&mut self` on every call keeps it to one
// thread at a time.
unsafe impl Send for EchoCanceller {}

impl EchoCanceller {
    /// A canceller at 16 kHz mono.
    pub fn new() -> Result<Self, AecError> {
        // SAFETY: plain call; the result is checked for null.
        let raw = unsafe { utter_aec_create(SAMPLE_RATE as c_int) };
        let raw = NonNull::new(raw).ok_or(AecError::Create)?;
        // SAFETY: `raw` is a live canceller.
        let frame = unsafe { utter_aec_frame_samples(raw.as_ptr()) };
        let canceller = Self {
            raw,
            frame: usize::try_from(frame).unwrap_or(0),
        };
        if canceller.frame == 0 {
            return Err(AecError::Create);
        }
        Ok(canceller)
    }

    /// Samples in one 10 ms frame: 160.
    pub fn frame_samples(&self) -> usize {
        self.frame
    }

    /// Hands AEC3 one frame of what the speakers played.
    pub fn analyze_render(&mut self, frame: &[i16]) -> Result<(), AecError> {
        self.check(frame.len())?;
        // SAFETY: `frame` holds exactly the frame size the shim reads.
        let status = unsafe { utter_aec_analyze_render(self.raw.as_ptr(), frame.as_ptr()) };
        status_result(status)
    }

    /// Takes the echo out of one frame of microphone audio, in place.
    pub fn process_capture(&mut self, frame: &mut [i16]) -> Result<(), AecError> {
        self.check(frame.len())?;
        // SAFETY: `frame` holds exactly the frame size the shim reads and writes.
        let status = unsafe { utter_aec_process_capture(self.raw.as_ptr(), frame.as_mut_ptr()) };
        status_result(status)
    }

    /// AEC3's statistics now.
    pub fn stats(&mut self) -> AecStats {
        let mut raw = RawStats::default();
        // SAFETY: `raw` is a live `UtterAECStats` the shim fills.
        unsafe { utter_aec_stats(self.raw.as_ptr(), &mut raw) };
        AecStats {
            delay_ms: (raw.has_delay_ms != 0).then_some(raw.delay_ms),
            delay_median_ms: (raw.has_delay_median_ms != 0).then_some(raw.delay_median_ms),
            erl: (raw.has_erl != 0).then_some(raw.erl),
            erle: (raw.has_erle != 0).then_some(raw.erle),
            divergent_filter_fraction: (raw.has_divergent_filter_fraction != 0)
                .then_some(raw.divergent_filter_fraction),
            handed_over_s: (raw.has_handed_over_s != 0).then_some(raw.handed_over_s),
        }
    }

    fn check(&self, given: usize) -> Result<(), AecError> {
        if given == self.frame {
            Ok(())
        } else {
            Err(AecError::FrameSize {
                expected: self.frame,
                given,
            })
        }
    }
}

impl Drop for EchoCanceller {
    fn drop(&mut self) {
        // SAFETY: `raw` came from `utter_aec_create` and is destroyed once, here.
        unsafe { utter_aec_destroy(self.raw.as_ptr()) };
    }
}

fn status_result(status: c_int) -> Result<(), AecError> {
    if status == 0 {
        Ok(())
    } else {
        Err(AecError::Status(status))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A repeatable noise source, -0.5..0.5.
    struct Noise(u64);
    impl Noise {
        fn next(&mut self) -> f32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            ((self.0 >> 40) as f32 / (1u64 << 24) as f32) - 0.5
        }
    }

    fn energy(x: &[i16]) -> f64 {
        x.iter().map(|&s| f64::from(s) * f64::from(s)).sum()
    }

    #[test]
    fn a_frame_is_ten_milliseconds() {
        let aec = EchoCanceller::new().unwrap();
        assert_eq!(aec.frame_samples(), 160);
    }

    #[test]
    fn a_wrong_frame_size_is_refused() {
        let mut aec = EchoCanceller::new().unwrap();
        assert!(matches!(
            aec.analyze_render(&[0; 100]),
            Err(AecError::FrameSize {
                expected: 160,
                given: 100
            })
        ));
    }

    /// The mic hears the speakers 40 ms late at half level and nothing else: after AEC3 settles
    /// the echo is mostly gone, and it reports a delay and ERLE.
    #[test]
    fn an_echo_is_taken_out() {
        let mut aec = EchoCanceller::new().unwrap();
        let mut noise = Noise(7);
        let delay = 640;
        let seconds = 8;
        let far: Vec<i16> = (0..16_000 * seconds + delay)
            .map(|_| (noise.next() * 12_000.0) as i16)
            .collect();
        let mut before = 0.0;
        let mut after = 0.0;
        for n in 0..(16_000 * seconds / 160) {
            let start = n * 160 + delay;
            let speaker = &far[start..start + 160];
            let mut mic: Vec<i16> = far[start - delay..start - delay + 160]
                .iter()
                .map(|&s| s / 2)
                .collect();
            let last_two_seconds = n >= (16_000 * (seconds - 2)) / 160;
            if last_two_seconds {
                before += energy(&mic);
            }
            aec.analyze_render(speaker).unwrap();
            aec.process_capture(&mut mic).unwrap();
            if last_two_seconds {
                after += energy(&mic);
            }
        }
        let cut_db = 10.0 * (before / after.max(1.0)).log10();
        let stats = aec.stats();
        eprintln!("echo cut {cut_db:.1} dB, {stats:?}");
        assert!(cut_db > 10.0, "echo cut only {cut_db:.1} dB, {stats:?}");
        assert!(stats.delay_ms.is_some(), "{stats:?}");
        assert!(stats.erle.is_some(), "{stats:?}");
    }

    fn to_i16(x: f32) -> i16 {
        (x.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16
    }

    /// Each 50 ms of `x`, dBFS.
    fn levels(x: &[i16]) -> Vec<f64> {
        x.as_chunks::<800>()
            .0
            .iter()
            .map(|c| 10.0 * (energy(c) / 800.0 / 32_768f64.powi(2) + 1e-12).log10())
            .collect()
    }

    /// A far side like speech: noise in syllables of 120–300 ms, 40–200 ms apart, from `from` to
    /// `to` (in samples) of `len`.
    fn syllables(noise: &mut Noise, len: usize, from: usize, to: usize) -> Vec<f32> {
        let mut far = vec![0.0f32; len];
        let mut t = from;
        while t < to {
            let syllable = 1_920 + ((noise.next() + 0.5) * 2_880.0) as usize;
            let gap = 640 + ((noise.next() + 0.5) * 2_560.0) as usize;
            let loudness = 0.3 + (noise.next() + 0.5) * 0.7;
            for i in 0..syllable.min(to - t) {
                let shape = (std::f32::consts::PI * i as f32 / syllable as f32)
                    .sin()
                    .sqrt();
                far[t + i] = noise.next() * shape * loudness;
            }
            t += syllable + gap;
        }
        far
    }

    /// `far` as a room returns it `delay` samples late: the direct sound and 60 reflections over
    /// the next 200 ms, decaying with a 50 ms time constant.
    fn room_echo(noise: &mut Noise, far: &[f32], delay: usize) -> Vec<f32> {
        let mut taps = vec![(delay, 1.0f32)];
        for _ in 0..60 {
            let after = (noise.next() + 0.5) * 3_200.0;
            taps.push((
                delay + 16 + after as usize,
                noise.next() * (-after / 800.0).exp(),
            ));
        }
        let mut echo = vec![0.0f32; far.len()];
        for (lag, gain) in taps {
            for n in lag..far.len() {
                echo[n] += far[n - lag] * gain;
            }
        }
        echo
    }

    /// A far side like speech, heard 28 ms late through a reverberant room at -20 dBFS over room
    /// noise at -45 dBFS, as laptop speakers beside the mic. AEC3 alone lets bursts of echo
    /// through in the far side's first seconds, which transcribe as words; with the start-up
    /// canceller the output stays under the room noise.
    #[test]
    fn the_far_sides_first_seconds_let_no_echo_through() {
        let mut noise = Noise(12);
        let len = 16_000 * 8;
        let far = syllables(&mut noise, len, 16_000, 16_000 * 7);
        let echo = room_echo(&mut noise, &far, 448);
        let speech = &echo[16_000..16_000 * 7];
        let rms = (speech.iter().map(|&e| e * e).sum::<f32>() / speech.len() as f32).sqrt();
        let mic: Vec<i16> = echo
            .iter()
            .map(|&e| to_i16(e * 0.1 / rms + noise.next() * 0.0195))
            .collect();
        let far: Vec<i16> = far.iter().map(|&f| to_i16(f)).collect();
        let mut aec = EchoCanceller::new().unwrap();
        let mut out = Vec::with_capacity(len);
        for (speaker, mic) in far
            .as_chunks::<160>()
            .0
            .iter()
            .zip(mic.as_chunks::<160>().0)
        {
            aec.analyze_render(speaker).unwrap();
            let mut frame = mic.to_vec();
            aec.process_capture(&mut frame).unwrap();
            out.extend_from_slice(&frame);
        }
        let levels = levels(&out);
        let mut before: Vec<f64> = levels[5..18].to_vec();
        before.sort_by(f64::total_cmp);
        let room = before[before.len() / 2];
        let (at, worst) = levels[20..120]
            .iter()
            .enumerate()
            .map(|(i, &l)| ((20 + i) as f64 * 0.05, l))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        assert!(
            worst < room + 3.0,
            "{:.1} dB over the room at {at:.2} s",
            worst - room
        );
    }

    /// The main AEC3 takes over at the first 0.5 s pause after 5 s of far-side audio, and goes on
    /// taking the echo out.
    #[test]
    fn the_main_canceller_takes_over_at_a_pause_after_five_seconds() {
        let mut noise = Noise(5);
        let delay = 640;
        let len = 16_000 * 11;
        // The far side plays 1-7 s and 8-11 s; the mic hears it 40 ms late at half level.
        let far: Vec<i16> = (0..len)
            .map(|n| {
                let s = (noise.next() * 12_000.0) as i16;
                let t = n / 16_000;
                if (1..7).contains(&t) || t >= 8 { s } else { 0 }
            })
            .collect();
        let mic: Vec<i16> = (0..len)
            .map(|n: usize| n.checked_sub(delay).map_or(0, |m| far[m] / 2))
            .collect();
        let mut aec = EchoCanceller::new().unwrap();
        let mut before = 0.0;
        let mut after = 0.0;
        for n in 0..len / 160 {
            if n == 740 {
                assert_eq!(aec.stats().handed_over_s, None, "handed over before 7.5 s");
            }
            let range = n * 160..(n + 1) * 160;
            let mut frame = mic[range.clone()].to_vec();
            let last = n >= 950;
            if last {
                before += energy(&frame);
            }
            aec.analyze_render(&far[range]).unwrap();
            aec.process_capture(&mut frame).unwrap();
            if last {
                after += energy(&frame);
            }
        }
        let stats = aec.stats();
        let handed = stats.handed_over_s.unwrap();
        assert!((handed - 7.5).abs() < 0.015, "handed over at {handed} s");
        let cut_db = 10.0 * (before / after.max(1.0)).log10();
        assert!(cut_db > 10.0, "echo cut only {cut_db:.1} dB, {stats:?}");
    }
}
