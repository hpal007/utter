//! The Utter app's executable: starts the app (`utter_app::run`) and logs why if it cannot.

// No console window behind the app in a Windows release build.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

fn main() {
    if let Err(error) = utter_app::run() {
        tracing::error!(%error, "Utter could not start");
        std::process::exit(1);
    }
}
