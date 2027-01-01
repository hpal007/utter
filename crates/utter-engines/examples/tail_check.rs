//! What a shorter release tail would cost: each kept dictation is read as the
//! app read it, then again cut at key up plus a shorter tail, with one or two silent chunks
//! after it, and the words that differ from the app's own read are counted. The app's read is
//! the reference, so no hand-written transcripts are needed.
//! `cargo run --release -p utter-engines --example tail_check -- <model dir> <chunk ms|whole> <threads> <rows.tsv>`
//! Each row: the dictation's WAV in History (`history-audio/`), its `audio_s`, `tail_s` and `ended_on_speech` from
//! the log's "dictation transcribed". Environment: `LANGUAGE` (default `auto`), `TAILS` (the
//! tails tried, in seconds, default `0.45,0.3,0.2`).

// A command-line tool: its results go to standard output.
#![allow(clippy::print_stdout)]

use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;
use utter_engines::asr::{self, Recognizer};

/// One way of ending a read: the tail kept after key up, and whether two silent chunks follow.
struct Ending {
    tail: f64,
    twice: bool,
}

#[derive(Default)]
struct Tally {
    rows_changed: usize,
    dropped: usize,
    changed: usize,
    added: usize,
    seconds_saved: f64,
    finish_seconds: f64,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [model, chunk, threads, rows] = args.as_slice() else {
        eprintln!("usage: tail_check <model dir> <chunk ms|whole> <threads> <rows.tsv>");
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
    let language = std::env::var("LANGUAGE").unwrap_or_else(|_| "auto".into());
    let scripts = asr::scripts_for(&language).to_owned();
    let tails: Vec<f64> = std::env::var("TAILS")
        .unwrap_or_else(|_| "0.45,0.3,0.2".into())
        .split(',')
        .filter_map(|t| t.trim().parse().ok())
        .collect();
    let mut endings = vec![Ending {
        tail: f64::INFINITY,
        twice: false,
    }];
    for &tail in &tails {
        endings.push(Ending { tail, twice: true });
        endings.push(Ending { tail, twice: false });
    }
    let mut tallies: Vec<Tally> = endings.iter().map(|_| Tally::default()).collect();
    let (mut rows_read, mut on_speech, mut reference_words) = (0, 0, 0);
    let text = match std::fs::read_to_string(rows) {
        Ok(t) => t,
        Err(error) => {
            eprintln!("{rows}: {error}");
            return ExitCode::FAILURE;
        }
    };
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        let [path, _audio, tail, ended] = fields.as_slice() else {
            continue;
        };
        let (Ok(tail), ended_on_speech) = (tail.parse::<f64>(), *ended == "true") else {
            continue;
        };
        let samples = match read_16k_mono(Path::new(path)) {
            Ok(s) => s,
            Err(error) => {
                eprintln!("{path}: {error}");
                continue;
            }
        };
        let key_up = samples.len() as f64 / 16_000.0 - tail;
        let (reference, _) = read(&recognizer, &language, &scripts, &samples, ended_on_speech);
        let reference = tokens(&reference);
        rows_read += 1;
        on_speech += usize::from(ended_on_speech);
        reference_words += reference.len();
        for (ending, tally) in endings.iter().zip(tallies.iter_mut()) {
            // The first ending is the app's own tail with one silent chunk only.
            let kept = tail.min(ending.tail);
            // A tail cut short by the new limit ends on speech, as one at the old limit did.
            let twice = if ending.tail.is_infinite() {
                false
            } else {
                ending.twice && (ended_on_speech || tail > ending.tail)
            };
            let end = ((key_up + kept) * 16_000.0).round() as usize;
            let (text, finish) = read(
                &recognizer,
                &language,
                &scripts,
                &samples[..end.min(samples.len())],
                twice,
            );
            let diff = align(&reference, &tokens(&text));
            if diff.dropped + diff.changed + diff.added > 0 {
                tally.rows_changed += 1;
            }
            tally.dropped += diff.dropped;
            tally.changed += diff.changed;
            tally.added += diff.added;
            tally.seconds_saved += tail - kept;
            tally.finish_seconds += finish;
        }
    }
    println!(
        "{rows_read} dictations ({on_speech} ended on speech), {reference_words} words in the app's reads\n"
    );
    println!(
        "{:<26}{:>9}{:>9}{:>9}{:>9}{:>12}{:>12}",
        "ending", "changed", "dropped", "swapped", "added", "tail saved", "finish ms"
    );
    for (ending, tally) in endings.iter().zip(&tallies) {
        let name = if ending.tail.is_infinite() {
            "app's tail, one chunk".to_owned()
        } else {
            format!(
                "tail ≤ {:.2} s, {}",
                ending.tail,
                if ending.twice {
                    "two chunks"
                } else {
                    "one chunk"
                }
            )
        };
        println!(
            "{name:<26}{:>9}{:>9}{:>9}{:>9}{:>10.0}ms{:>12.0}",
            tally.rows_changed,
            tally.dropped,
            tally.changed,
            tally.added,
            1000.0 * tally.seconds_saved / rows_read.max(1) as f64,
            1000.0 * tally.finish_seconds / rows_read.max(1) as f64,
        );
    }
    ExitCode::SUCCESS
}

/// The text of `samples` read as the app reads a dictation, and the seconds `finish` took.
fn read(
    recognizer: &Recognizer,
    language: &str,
    scripts: &str,
    samples: &[f32],
    twice: bool,
) -> (String, f64) {
    let mut stream = recognizer.start(language, scripts, &utter_engines::asr::Hotwords::none());
    for piece in samples.chunks(320) {
        recognizer.accept(&mut stream, piece);
    }
    let finishing = Instant::now();
    let text = recognizer.finish(stream, samples, twice).text;
    (text, finishing.elapsed().as_secs_f64())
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

/// Lowercased words without punctuation, any script: only marks that end words are dropped.
fn tokens(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| c.is_ascii_punctuation() || c == '।')
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

#[derive(Default)]
struct Diff {
    dropped: usize,
    changed: usize,
    added: usize,
}

/// Minimum-edit counts of the reference against the output.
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
            diff.changed += usize::from(reference[i - 1] != output[j - 1]);
            i -= 1;
            j -= 1;
        } else if i > 0 && cost[i][j] == cost[i - 1][j] + 1 {
            diff.dropped += 1;
            i -= 1;
        } else {
            diff.added += 1;
            j -= 1;
        }
    }
    diff
}
