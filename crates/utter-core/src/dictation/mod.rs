//! Pure logic for one dictation, from key down to delivery: its pieces, timings, spoken commands
//! and where the words go.

pub mod added_content;
pub mod clean_ahead;
pub mod cleanup_timeout;
pub mod decode_threads;
pub mod delivery_readback;
pub mod delivery_target;
pub mod dictation_delivery;
pub mod dictation_pieces;
pub mod kept_content;
pub mod live_audio_level;
pub mod partial;
pub mod read_ahead;
pub mod recording_clock;
pub mod release_tail;
pub mod sounds;
pub mod spoken_send;
pub mod stand_in_notice;
pub mod transcript_commands;
pub mod void_dictation;
pub mod written_forms;
