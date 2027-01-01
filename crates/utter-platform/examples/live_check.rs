//! The whole live path on this computer: plays each WAV through the speakers with `afplay` while
//! the app's own `MicCapture` records the default microphone and feeds the recognizer as the app
//! does, then prints what came out (macOS only):
//! `cargo run --release -p utter-platform --example live_check -- <model dir> <chunk ms|whole> <wav>...`
//! Compare with `utter-engines`' `replay`, which reads the same files directly.

// A command-line tool: its results go to standard output.
#![allow(clippy::print_stdout)]

use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::Duration;
use utter_engines::asr::Recognizer;
use utter_platform::audio::{MicCapture, Microphone};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [model, chunk, files @ ..] = args.as_slice() else {
        eprintln!("usage: live_check <model dir> <chunk ms|whole> <wav>...");
        return ExitCode::FAILURE;
    };
    let Ok(chunk) = chunk.parse::<utter_engines::asr::Read>() else {
        eprintln!("chunk is a number of ms or \"whole\"");
        return ExitCode::FAILURE;
    };
    let recognizer = match Recognizer::load(Path::new(model), 2, chunk) {
        Ok(r) => r,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    for file in files {
        let (capture, chunks) = match MicCapture::start(Microphone::SystemDefault) {
            Ok(started) => started,
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::FAILURE;
            }
        };
        let mut audio: Vec<f32> = Vec::new();
        let mut stream = recognizer.start(
            "auto",
            utter_engines::asr::scripts_for("auto"),
            &utter_engines::asr::Hotwords::none(),
        );
        let player = Command::new("afplay").arg(file).spawn();
        let Ok(mut player) = player else {
            eprintln!("afplay did not start");
            return ExitCode::FAILURE;
        };
        // Feed while playing, as the app does while the key is held.
        loop {
            while let Ok(c) = chunks.try_recv() {
                recognizer.accept(&mut stream, &c.samples);
                audio.extend_from_slice(&c.samples);
            }
            if matches!(player.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        // A person lets go a moment after the last word.
        std::thread::sleep(Duration::from_millis(300));
        let stopping = std::thread::spawn(move || capture.stop());
        while let Ok(c) = chunks.recv() {
            recognizer.accept(&mut stream, &c.samples);
            audio.extend_from_slice(&c.samples);
        }
        let _ = stopping.join();
        let text = recognizer.finish(stream, &audio, false).text;
        let name = Path::new(file)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("?");
        println!("{name}\n  got: {text}");
        std::thread::sleep(Duration::from_millis(400));
    }
    ExitCode::SUCCESS
}
