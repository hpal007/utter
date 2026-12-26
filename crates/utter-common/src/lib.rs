//! Code shared by the Utter app and the `utter` command: settings and their file, the speech
//! model to suggest, where the app keeps its files, the log file, the socket protocol between
//! the two, a meeting's write-up as both show it, terminal helpers, and the version. No Tauri,
//! audio or speech here.

pub mod agents;
pub mod console;
pub mod log;
pub mod paths;
pub mod protocol;
pub mod settings;
pub mod socket;
pub mod suggest;
pub mod version;
pub mod writeup;
