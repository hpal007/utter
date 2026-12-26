//! The OS edges, one module per job, each with a `macos` and a `windows` implementation
//! behind `#[cfg(target_os)]` (reference/guides/rust.md). Nothing here knows about Tauri.

pub mod audio;
pub mod awake;
pub mod browser;
pub mod calendar;
pub mod clock;
pub mod context;
pub mod delivery;
pub mod hotkey;
pub mod machine;
pub mod media;
pub mod meeting;
pub mod permissions;
pub mod pointer;
pub mod power;
pub mod random;
pub mod secrets;
pub mod sounds;
pub mod spelling;
pub mod startup;
pub mod status_menu;
pub mod trash;
pub mod window;
