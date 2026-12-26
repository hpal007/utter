//! The app's portable logic: pure Rust, no OS calls, no Tauri, no network.
//! `make check` enforces it.

#![forbid(unsafe_code)]

pub mod app;
pub mod audio_retention;
pub mod calendar;
pub mod context;
pub mod dictation;
pub mod dictionary;
pub mod diff;
pub mod export;
pub mod history;
pub mod meetings;
pub mod models;
pub mod notes;
pub mod numbers;
mod pretty_json;
pub mod prompts;
pub mod providers;
pub mod shortcuts;
pub mod style;
pub mod time;
mod unicode_text;
