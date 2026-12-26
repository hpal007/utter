//! Meeting audio capture. Records two halves, the far side (everything this computer plays,
//! except Utter) and the microphone, on one clock, resampled to 16 kHz mono, with the far side's
//! echo cancelled from the mic, written as 16-bit WAV. The far side is a Core Audio process tap
//! on macOS and per-process loopback on Windows.

mod blocks;
mod mic;
mod mic_boost;
mod mic_holds;
mod mic_level;
mod recorder;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as os;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as os;

pub use mic_holds::MicHolds;
pub use mic_level::MicLevel;
pub use recorder::{
    EchoCancel, EchoStats, Levels, LiveAudio, MeetingRecorder, RecorderOptions, RecordingSummary,
};

/// Host seconds now, on the clock both halves' timestamps use: Core Audio host time on macOS,
/// the performance counter on Windows.
pub fn host_now() -> f64 {
    os::host_now()
}

/// The apps taking microphone input now, by bundle id on macOS and by lower-cased executable
/// name on Windows.
pub fn microphone_holders() -> Vec<String> {
    os::microphone_holders()
}

/// The Core Audio UIDs of the computer's built-in devices.
#[cfg(target_os = "macos")]
pub(crate) fn built_in_uids() -> Vec<String> {
    os::built_in_uids()
}

/// An output device's measured sample rate, when it differs from the rate it reported; the next
/// capture on that device uses the measured rate.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MeasuredRate {
    pub(crate) device_key: String,
    pub(crate) reported: f64,
    pub(crate) actual: f64,
}

/// Other OSes: no far-side capture.
#[cfg(not(any(target_os = "macos", windows)))]
mod os {
    use super::MeasuredRate;
    use super::blocks::Block;
    use crate::audio::AudioError;

    pub(crate) const STALLS_WHEN_SILENT: bool = false;

    pub(crate) fn microphone_holders() -> Vec<String> {
        Vec::new()
    }

    pub(crate) fn host_now() -> f64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0)
    }

    #[derive(Debug)]
    pub(crate) struct FarSide;

    impl FarSide {
        pub(crate) fn start(_: Option<&MeasuredRate>) -> Result<Self, AudioError> {
            Err(AudioError::Stream("no far-side capture on this OS".into()))
        }
        pub(crate) fn rate(&self) -> f64 {
            0.0
        }
        pub(crate) fn device(&self) -> &str {
            ""
        }
        pub(crate) fn device_key(&self) -> &str {
            ""
        }
        pub(crate) fn drain(&mut self, _: &mut dyn FnMut(Block<'_>)) {}
        pub(crate) fn take_dropped(&self) -> u64 {
            0
        }
        pub(crate) fn change(&mut self) -> Option<String> {
            None
        }
        pub(crate) fn stop(&mut self) {}
    }
}
