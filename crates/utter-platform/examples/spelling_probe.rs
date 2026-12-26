//! Asks this OS's spell checker about a few words and prints the local calendar's offset and
//! first weekday, the OS answers correction learning and Insights use.
//!
//! `cargo run -p utter-platform --example spelling_probe -- [word]...`

#![allow(clippy::print_stdout)]

use utter_platform::{clock, spelling};

fn main() {
    let mut words: Vec<String> = std::env::args().skip(1).collect();
    if words.is_empty() {
        words = [
            "line", "slide", "invoice", "velmora", "nemotron", "hi", "todo",
        ]
        .map(str::to_owned)
        .to_vec();
    }
    match spelling::everyday(&words) {
        Some(answers) => {
            for (word, everyday) in words.iter().zip(answers) {
                println!(
                    "{word}: {}",
                    if everyday {
                        "everyday"
                    } else {
                        "not in the dictionary"
                    }
                );
            }
        }
        None => println!("no spell checker answered"),
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default();
    println!(
        "offset now: {} s; in January: {} s",
        clock::offset_seconds(now),
        clock::offset_seconds(1_767_225_600_000)
    );
    println!("first weekday: {} (1 is Sunday)", clock::first_weekday());
}
