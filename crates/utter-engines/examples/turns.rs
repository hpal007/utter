//! Reads a recorded meeting's turns again, at the times its record keeps, as the after-call
//! transcript reads them (`slicing::text` with `read_meeting_piece`), and prints one JSON line a
//! turn with the record's text beside the new one, for `tools/bench.py` to compare:
//! `cargo run --release -p utter-engines --example turns -- <model dir> <chunk ms|whole> <threads> <record.meeting.json> [<minutes>]`
//! The halves are the WAVs the record names, in the record's folder; with `<minutes>`, only the
//! turns that start within them are read. The speech model listens for the record's invitees'
//! names, as the app's does, and for `HOTWORDS` (the Words, comma-separated).

// A command-line tool: its results go to standard output.
#![allow(clippy::print_stdout)]

use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;
use utter_core::dictionary::hotwords::meeting_terms;
use utter_core::meetings::naming::Invitee;
use utter_core::meetings::slicing::{self, NEMOTRON_LIMIT};
use utter_engines::asr::Recognizer;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (model, chunk, threads, record, minutes) = match args.as_slice() {
        [model, chunk, threads, record] => (model, chunk, threads, record, None),
        [model, chunk, threads, record, minutes] => (model, chunk, threads, record, Some(minutes)),
        _ => {
            eprintln!(
                "usage: turns <model dir> <chunk ms|whole> <threads> <record.meeting.json> [<minutes>]"
            );
            return ExitCode::FAILURE;
        }
    };
    let Ok(until) = minutes.map_or(Ok(f64::INFINITY), |m| m.parse::<f64>().map(|m| m * 60.0))
    else {
        eprintln!("minutes is a number");
        return ExitCode::FAILURE;
    };
    let (Ok(chunk), Ok(threads)) = (
        chunk.parse::<utter_engines::asr::Read>(),
        threads.parse::<u32>(),
    ) else {
        eprintln!("chunk is a number of ms or \"whole\"; threads a number");
        return ExitCode::FAILURE;
    };
    match run(Path::new(model), chunk, threads, Path::new(record), until) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(
    model: &Path,
    chunk: utter_engines::asr::Read,
    threads: u32,
    record: &Path,
    until: f64,
) -> Result<(), String> {
    let text = std::fs::read_to_string(record).map_err(|e| format!("{}: {e}", record.display()))?;
    let record_json: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", record.display()))?;
    let folder = record.parent().unwrap_or(Path::new("."));
    let half = |key: &str| -> Result<Option<Vec<f32>>, String> {
        match record_json.get(key).and_then(|v| v.as_str()) {
            Some(name) => read(&folder.join(name)).map(Some),
            None => Ok(None),
        }
    };
    let mic = half("micFileName")?.ok_or("the record names no mic half")?;
    let system = half("systemFileName")?;
    let turns = record_json
        .get("speakerTurns")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let recognizer = Recognizer::load(model, threads, chunk).map_err(|e| e.to_string())?;
    let invited: Vec<Invitee> = record_json
        .get("invited")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let mut terms: Vec<String> = std::env::var("HOTWORDS")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect();
    for name in meeting_terms(&[], &invited, 0) {
        if !terms.contains(&name) {
            terms.push(name);
        }
    }
    let hotwords = recognizer.hotwords(&terms, utter_engines::asr::Reading::Meeting);
    for (i, turn) in turns.iter().enumerate() {
        let number = |key: &str| turn.get(key).and_then(serde_json::Value::as_f64);
        let (Some(start), Some(end)) = (number("start"), number("end")) else {
            continue;
        };
        if start >= until {
            break;
        }
        let track = turn.get("track").and_then(|v| v.as_str()).unwrap_or("them");
        let side = if track == "you" {
            &mic
        } else {
            match &system {
                Some(system) => system,
                None => continue,
            }
        };
        let started = Instant::now();
        let range = slicing::turn_range(start, end, side.len());
        let new = slicing::text(range, side, NEMOTRON_LIMIT, |piece| {
            Ok::<_, std::convert::Infallible>(recognizer.read_meeting_piece(piece, &hotwords))
        })
        .unwrap_or_else(|never| match never {});
        let line = serde_json::json!({
            "i": i,
            "track": track,
            "speaker": turn.get("speakerID"),
            "start": start,
            "end": end,
            "old": turn.get("text"),
            "new": new,
            "ms": (started.elapsed().as_secs_f64() * 1000.0).round(),
        });
        println!("{line}");
    }
    Ok(())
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
