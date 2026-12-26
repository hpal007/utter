//! Meeting logic with no platform code: capture rules, transcription stages, speakers,
//! the write-up and the saved meeting record.

pub mod call_apps;
pub mod call_mute;
pub mod call_window;
pub mod capture_clock;
pub mod capture_rules;
pub mod continued;
pub mod echo;
pub mod folders;
pub mod grounding;
pub mod held;
pub mod live;
pub mod live_ask;
pub mod live_names;
pub mod markdown;
pub mod media;
pub mod naming;
pub mod notes;
pub mod record;
pub mod roman;
pub mod screen_names;
pub mod script;
pub mod slicing;
pub mod speaker_activity;
pub mod speech;
pub mod stage;
pub mod stamp;
pub mod summary;
pub mod tasks;
pub mod transcript;
pub mod urls;

pub use capture_clock::{DeliveredRate, EchoPairing, Fill, FirstRate, HalfTimeline, Pair};
pub use capture_rules::{
    CallSide, CaptureEvent, CaptureGap, CaptureLog, CaptureRecovery, CaptureWriteFailure,
    ChosenMicReturn, DeviceFollow,
};
pub use record::{MeetingRecord, Source, Status};
pub use speech::{SegmentationConfig, SpeechRegion, noisy_or, segment_speech, silero};
pub use stage::{
    MeetingModel, MeetingModelPlace, MeetingStage, MeetingStageRun, Outcome, format_timestamp,
};
pub use stamp::{date_from_stamp, meeting_stamp};
