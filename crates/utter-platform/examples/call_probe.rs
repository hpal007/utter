//! Prints what call detection sees now: each app holding the microphone, the app it
//! stands for, whether it is a call, and for a browser each window's address or title and the
//! meeting room it shows.
//!
//! `cargo run -p utter-platform --example call_probe`

#![allow(clippy::print_stdout)]

use utter_core::meetings::call_apps;
use utter_core::meetings::urls::meeting_in_window;
use utter_platform::{context, meeting};

fn main() {
    let holders = meeting::microphone_holders();
    if holders.is_empty() {
        println!("Nothing holds the microphone.");
    }
    for holder in holders {
        let id = call_apps::canonical_id(&holder);
        let kind = if call_apps::is_ignored(&id) {
            "never a call"
        } else if call_apps::always_a_call(&id) {
            "a call"
        } else if call_apps::is_browser(&id) {
            "a browser: a call only in a meeting room"
        } else {
            "not offered"
        };
        println!("{holder} -> {id}: {kind}");
        if call_apps::is_browser(&id) {
            for window in context::browser_windows(&id) {
                let room = meeting_in_window(window.address.as_deref(), window.title.as_deref());
                println!(
                    "  {} | {} -> {}",
                    window.address.as_deref().unwrap_or("(no address)"),
                    window.title.as_deref().unwrap_or("(no title)"),
                    room.map_or("no meeting".to_owned(), |m| format!(
                        "{} {}",
                        m.service, m.room
                    ))
                );
            }
        }
    }
}
