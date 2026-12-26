//! Runs Nemotron 3 Diarization on a meeting's far side as stage 3 does and
//! prints how long it took against the audio, the voices it heard and each speaker's turns and
//! seconds (never any words); with a dump path, writes the frame probabilities as f32
//! `[frames, 8]`, the layout FluidAudio's `nemotron3-diarize --dump-preds` writes, so the two can be
//! compared:
//! `cargo run --release -p utter-engines --example diarize -- <models dir> <threads> <system wav> [<dump>]`

// A command-line tool: its results go to standard output.
#![allow(clippy::print_stdout)]

use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use utter_core::meetings::speaker_activity;
use utter_core::meetings::transcript::{self, DiarizedTurn};
use utter_engines::diarizer::{Diarizer, SLOTS};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [models, threads, wav, dump @ ..] = args.as_slice() else {
        eprintln!("usage: diarize <models dir> <threads> <system wav> [<dump>]");
        return ExitCode::FAILURE;
    };
    let Ok(threads) = threads.parse::<usize>() else {
        eprintln!("threads is a number");
        return ExitCode::FAILURE;
    };
    let samples = match read(Path::new(wav)) {
        Ok(samples) => samples,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let seconds = samples.len() as f64 / 16_000.0;
    let loaded = Instant::now();
    let mut diarizer = match Diarizer::load(Path::new(models), threads) {
        Ok(d) => d,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    println!("loaded in {:.2} s", loaded.elapsed().as_secs_f64());
    let started = Instant::now();
    let activity = match diarizer.activity(&samples) {
        Ok(a) => a,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let took = started.elapsed().as_secs_f64();
    println!(
        "{:.1} s of audio in {took:.1} s ({:.3} of real time), {} frames",
        seconds,
        took / seconds,
        activity.frames
    );
    if let Some(path) = dump.first() {
        let bytes: Vec<u8> = activity
            .probabilities
            .iter()
            .flat_map(|p| p.to_le_bytes())
            .collect();
        if let Err(error) = std::fs::write(path, bytes) {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    }
    let separated = speaker_activity::turns(&activity.probabilities, activity.frames, SLOTS, &[]);
    let heard = speaker_activity::voices(&activity.probabilities, activity.frames, SLOTS);
    let merged = transcript::merge_adjacent(&separated.turns, transcript::DEFAULT_MERGE_GAP);
    let mut ids: Vec<&str> = merged.iter().map(|t| t.speaker_id.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    println!(
        "{}",
        speaker_activity::voices_line(&heard, ids.len(), 0, separated.folded, seconds)
    );
    for id in ids {
        let own: Vec<&DiarizedTurn> = merged.iter().filter(|t| t.speaker_id == id).collect();
        let spoken: f64 = own.iter().map(|t| t.duration()).sum();
        println!(
            "{id}: {} turns, {spoken:.0} s, first at {:.1} s",
            own.len(),
            own[0].start
        );
    }
    ExitCode::SUCCESS
}

/// A half as 16 kHz mono samples.
fn read(path: &Path) -> Result<Vec<f32>, String> {
    let mut reader =
        hound::WavReader::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    reader
        .samples::<i16>()
        .map(|s| s.map(|s| f32::from(s) / 32_768.0))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{}: {e}", path.display()))
}
