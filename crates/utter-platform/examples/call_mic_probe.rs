//! Reads a call app's mute control as a recording meeting does, every 250 ms for
//! `<seconds>`, and prints each change, and the words on the controls seen when none reads:
//! `cargo run -p utter-platform --example call_mic_probe -- <bundle id> <seconds>`
//! Run it during a call, from a terminal allowed to control the computer (Accessibility).

// A command-line tool: its results go to standard output.
#![allow(clippy::print_stdout)]

use std::process::ExitCode;
use std::time::{Duration, Instant};

use utter_platform::context::CallMicReader;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(id), Some(seconds)) = (args.first(), args.get(1).and_then(|s| s.parse().ok())) else {
        println!("usage: call_mic_probe <bundle id> <seconds>");
        return ExitCode::FAILURE;
    };
    let mut reader = CallMicReader::new(id);
    let began = Instant::now();
    let mut last = None;
    while began.elapsed() < Duration::from_secs_f64(seconds) {
        let asked = Instant::now();
        let read = reader.read();
        let at = began.elapsed().as_secs_f64();
        if let Some((elements, took)) = read.searched {
            println!(
                "{at:6.2} s  searched {elements} elements in {} ms; seen {:?}",
                took.as_millis(),
                read.seen
            );
        }
        if read.mic != last {
            println!(
                "{at:6.2} s  {:?} (read in {} ms)",
                read.mic,
                asked.elapsed().as_millis()
            );
            last = read.mic;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    ExitCode::SUCCESS
}
