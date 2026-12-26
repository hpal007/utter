//! Reads a recorded meeting's halves as the after-call transcript does: Silero VAD on
//! each half, your stretches and the far side's merged turns, each read a piece at a time with
//! `read_meeting_piece`; prints how long each step took against the audio, the turns and words,
//! and a hash of the text (never the text), so runs at different thread counts can be compared:
//! `cargo run --release -p utter-engines --example after_call -- <models dir> <model dir> <chunk ms|whole> <threads> <mic wav> [<system wav>]`

// A command-line tool: its results go to standard output.
#![allow(clippy::print_stdout)]

use std::hash::{Hash, Hasher};
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;
use utter_core::meetings::slicing::{self, NEMOTRON_LIMIT};
use utter_core::meetings::transcript::{self, DiarizedTurn};
use utter_engines::asr::Recognizer;
use utter_engines::vad::SileroVad;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [models, model, chunk, threads, halves @ ..] = args.as_slice() else {
        eprintln!(
            "usage: after_call <models dir> <model dir> <chunk ms|whole> <threads> <mic wav> [<system wav>]"
        );
        return ExitCode::FAILURE;
    };
    let (Ok(chunk), Ok(threads)) = (
        chunk.parse::<utter_engines::asr::Read>(),
        threads.parse::<u32>(),
    ) else {
        eprintln!("chunk is a number of ms or \"whole\"; threads a number");
        return ExitCode::FAILURE;
    };
    if halves.is_empty() || halves.len() > 2 {
        eprintln!("one or two halves: <mic wav> [<system wav>]");
        return ExitCode::FAILURE;
    }
    let sides: Vec<Vec<f32>> = match halves.iter().map(|h| read(Path::new(h))).collect() {
        Ok(sides) => sides,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let audio = sides.iter().map(Vec::len).max().unwrap_or(0) as f64 / slicing::SAMPLE_RATE;

    // 2. Where people spoke.
    let started = Instant::now();
    let mut vad = match SileroVad::load(Path::new(models)) {
        Ok(vad) => vad,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let turns: Vec<Vec<DiarizedTurn>> = sides
        .iter()
        .enumerate()
        .map(|(i, side)| {
            let speech = vad.speech(side);
            if i == 0 {
                transcript::your_turns(&speech)
            } else {
                transcript::their_turns(&speech)
            }
        })
        .collect();
    let vad_s = started.elapsed().as_secs_f64();

    // 4. Their words, a turn at a time.
    let loading = Instant::now();
    let recognizer = match Recognizer::load(Path::new(model), threads, chunk) {
        Ok(r) => r,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let load_s = loading.elapsed().as_secs_f64();
    let reading = Instant::now();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let (mut count, mut words, mut spoken) = (0usize, 0usize, 0.0f64);
    for (side, turns) in sides.iter().zip(&turns) {
        for turn in turns {
            let range = slicing::turn_range(turn.start, turn.end, side.len());
            spoken += range.len() as f64 / slicing::SAMPLE_RATE;
            let text = slicing::text(range, side, NEMOTRON_LIMIT, |piece| {
                Ok::<_, std::convert::Infallible>(
                    recognizer.read_meeting_piece(piece, &utter_engines::asr::Hotwords::none()),
                )
            })
            .unwrap_or_else(|never| match never {});
            if !text.is_empty() {
                count += 1;
                words += text.split_whitespace().count();
                text.hash(&mut hasher);
            }
        }
    }
    let read_s = reading.elapsed().as_secs_f64();
    println!(
        "threads {threads}: {audio:.0} s of call, {spoken:.0} s of turns; speech found in {vad_s:.1} s; \
         model loaded in {load_s:.2} s; turns read in {read_s:.1} s ({:.3} of the call, {:.3} of the \
         turns); {count} turns, {words} words, text {:016x}",
        read_s / audio.max(f64::EPSILON),
        read_s / spoken.max(f64::EPSILON),
        hasher.finish()
    );
    ExitCode::SUCCESS
}

fn read(path: &Path) -> Result<Vec<f32>, String> {
    let fail = |e: hound::Error| format!("{}: {e}", path.display());
    let mut reader = hound::WavReader::open(path).map_err(fail)?;
    match reader.spec().sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<_, _>>(),
        hound::SampleFormat::Int => reader
            .samples::<i16>()
            .map(|s| s.map(|s| f32::from(s) / 32_768.0))
            .collect::<Result<_, _>>(),
    }
    .map_err(fail)
}
