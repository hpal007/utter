//! Decodes WAV files the way the app does (20 ms pieces, then the one-chunk silent tail) and,
//! where `<name>.txt` sits beside a file, lists the words dropped, changed and added:
//! `cargo run --release -p utter-engines --example replay -- <model dir> <chunk ms|whole> <threads> <wav>...`
//! Environment: `LEAD_MS` extra silence fed before each file after the recognizer's own 0.5 s
//! lead-in (default 0), `LANGUAGE` (default `auto`), `SCRIPTS` (default the app's for the
//! language, `asr::scripts_for`; `any` for none), `HOTWORDS` (comma-separated terms the streams
//! listen for; default none).

// A command-line tool: its results go to standard output.
#![allow(clippy::print_stdout)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;
use utter_engines::asr::{self, Recognizer};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [model, chunk, threads, files @ ..] = args.as_slice() else {
        eprintln!("usage: replay <model dir> <chunk ms|whole> <threads> <wav>...");
        return ExitCode::FAILURE;
    };
    let (Ok(chunk), Ok(threads)) = (
        chunk.parse::<utter_engines::asr::Read>(),
        threads.parse::<u32>(),
    ) else {
        eprintln!("chunk is a number of ms or \"whole\"; threads a number");
        return ExitCode::FAILURE;
    };
    let recognizer = match Recognizer::load(Path::new(model), threads, chunk) {
        Ok(r) => r,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let lead = vec![
        0.0f32;
        std::env::var("LEAD_MS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0)
            * 16
    ];
    let language = std::env::var("LANGUAGE").unwrap_or_else(|_| "auto".into());
    let scripts = match std::env::var("SCRIPTS") {
        Ok(s) if s == "any" => String::new(),
        Ok(s) => s,
        Err(_) => asr::scripts_for(&language).to_owned(),
    };
    let terms: Vec<String> = std::env::var("HOTWORDS")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect();
    let hotwords = recognizer.hotwords(&terms, asr::Reading::Dictation);
    let (mut words, mut dropped, mut changed, mut added, mut audio, mut decode) =
        (0, 0, 0, 0, 0.0, 0.0);
    // Seconds in `finish`, the part of a dictation's decode left after the key comes up.
    let mut ends: Vec<f64> = Vec::new();
    for file in files {
        let path = PathBuf::from(file);
        let samples = match read_16k_mono(&path) {
            Ok(s) => s,
            Err(error) => {
                eprintln!("{}: {error}", path.display());
                continue;
            }
        };
        let started = Instant::now();
        let mut stream = recognizer.start(&language, &scripts, &hotwords);
        let fed = [&lead[..], &samples[..]].concat();
        for piece in fed.chunks(320) {
            recognizer.accept(&mut stream, piece);
        }
        let ending = Instant::now();
        let text = recognizer.finish(stream, &fed, false).text;
        ends.push(ending.elapsed().as_secs_f64());
        decode += started.elapsed().as_secs_f64();
        audio += samples.len() as f64 / 16_000.0;
        let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("?");
        println!(
            "{name}\n  got: {text}\n  end: {:.0} ms",
            ends.last().copied().unwrap_or_default() * 1000.0
        );
        if let Ok(reference) = std::fs::read_to_string(path.with_extension("txt")) {
            let diff = align(&tokens(&reference), &tokens(&text));
            words += tokens(&reference).len();
            dropped += diff.dropped.len();
            changed += diff.changed.len();
            added += diff.added.len();
            if !diff.dropped.is_empty() {
                println!("  DROPPED: {}", diff.dropped.join(", "));
            }
            if !diff.changed.is_empty() {
                println!("  changed: {}", diff.changed.join(", "));
            }
            if !diff.added.is_empty() {
                println!("  added: {}", diff.added.join(", "));
            }
        }
    }
    println!(
        "\n{} files, {words} reference words: {dropped} dropped, {changed} changed, {added} added; \
         word error rate {:.1}%; real-time factor {:.2}; end {:.0} ms mean, {:.0} ms longest",
        files.len(),
        100.0 * (dropped + changed + added) as f64 / words.max(1) as f64,
        decode / audio.max(0.001),
        1000.0 * ends.iter().sum::<f64>() / ends.len().max(1) as f64,
        1000.0 * ends.iter().copied().fold(0.0, f64::max)
    );
    ExitCode::SUCCESS
}

fn read_16k_mono(path: &Path) -> Result<Vec<f32>, String> {
    let mut reader = hound::WavReader::open(path).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    if spec.sample_rate != 16_000 || spec.channels != 1 {
        return Err(format!(
            "{} Hz, {} channels: want 16 kHz mono",
            spec.sample_rate, spec.channels
        ));
    }
    match spec.sample_format {
        hound::SampleFormat::Int => reader
            .samples::<i32>()
            .map(|s| s.map(|v| v as f32 / (1i64 << (spec.bits_per_sample - 1)) as f32))
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string()),
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string()),
    }
}

/// Lowercased words without punctuation.
fn tokens(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| {
            w.chars()
                .filter(|c| c.is_alphanumeric() || *c == '\'')
                .flat_map(char::to_lowercase)
                .collect::<String>()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

#[derive(Default)]
struct Diff {
    dropped: Vec<String>,
    changed: Vec<String>,
    added: Vec<String>,
}

/// Minimum-edit alignment of the reference against the output.
fn align(reference: &[String], output: &[String]) -> Diff {
    let (n, m) = (reference.len(), output.len());
    let mut cost = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in cost.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in cost[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let same = usize::from(reference[i - 1] != output[j - 1]);
            cost[i][j] = (cost[i - 1][j - 1] + same)
                .min(cost[i - 1][j] + 1)
                .min(cost[i][j - 1] + 1);
        }
    }
    let mut diff = Diff::default();
    let (mut i, mut j) = (n, m);
    while i > 0 || j > 0 {
        if i > 0
            && j > 0
            && cost[i][j] == cost[i - 1][j - 1] + usize::from(reference[i - 1] != output[j - 1])
        {
            if reference[i - 1] != output[j - 1] {
                diff.changed
                    .push(format!("{}→{}", reference[i - 1], output[j - 1]));
            }
            i -= 1;
            j -= 1;
        } else if i > 0 && cost[i][j] == cost[i - 1][j] + 1 {
            diff.dropped.push(reference[i - 1].clone());
            i -= 1;
        } else {
            diff.added.push(output[j - 1].clone());
            j -= 1;
        }
    }
    diff.dropped.reverse();
    diff.changed.reverse();
    diff.added.reverse();
    diff
}
