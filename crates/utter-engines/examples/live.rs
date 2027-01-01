//! Reads a meeting's halves as the live transcript does: both sides fed in 10 ms
//! pieces to one recognizer with sherpa-onnx's line ends, a stream each, decoded together; prints
//! each line with its time, and how long reading took against the audio:
//! `cargo run --release -p utter-engines --example live -- <model dir> <chunk ms|whole> <threads> <mic wav> [<system wav>]`
//! Environment: `PACE=1` feeds at the speed of speech (10 ms every 10 ms), so the words-so-far
//! lag can be seen; otherwise as fast as it decodes. `DICTATE=<wav>` dictates that clip over and
//! over on a second thread with the same recognizer while the meeting is read, as a dictation
//! during a call does, and checks each text against the clip read alone; with
//! `DICTATE_COPY=1` the dictations read with a second copy of the model instead, to compare.
//! Each side's first-word allowance follows its speech by Silero, as the app's does,
//! when Silero sits in the models folder beside the model; `STEER=0` keeps it on throughout,
//! as before.

// A command-line tool: its results go to standard output.
#![allow(clippy::print_stdout)]

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use utter_engines::asr::{LiveLine, Recognizer};
use utter_engines::vad::{self, SileroVad};

/// The recorder's piece: 10 ms at 16 kHz.
const PIECE: usize = 160;
/// A dictation's piece: 100 ms, as the microphone delivers them.
const DICTATION_PIECE: usize = 1_600;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [model, chunk, threads, halves @ ..] = args.as_slice() else {
        eprintln!("usage: live <model dir> <chunk ms|whole> <threads> <mic wav> [<system wav>]");
        return ExitCode::FAILURE;
    };
    let (Ok(chunk), Ok(threads)) = (
        chunk.parse::<utter_engines::asr::Read>(),
        threads.parse::<u32>(),
    ) else {
        eprintln!("chunk is a number of ms or \"whole\"; threads a number");
        return ExitCode::FAILURE;
    };
    let before = rss_mb();
    let loading = Instant::now();
    let recognizer = match Recognizer::load(Path::new(model), threads, chunk) {
        Ok(r) => Arc::new(r),
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    println!(
        "loaded in {:.2} s; resident memory {before:.0} MB before, {:.0} MB after",
        loading.elapsed().as_secs_f64(),
        rss_mb()
    );
    let sides: Vec<Vec<f32>> = match halves.iter().map(|h| read(Path::new(h))).collect() {
        Ok(sides) => sides,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let dictate = match std::env::var_os("DICTATE").map(|wav| read(Path::new(&wav))) {
        Some(Ok(clip)) => Some(clip),
        Some(Err(error)) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
        None => None,
    };
    let reading = Arc::new(AtomicBool::new(true));
    let dictating = dictate.map(|clip| {
        let alone = Instant::now();
        let want = dictation(&recognizer, &clip);
        println!(
            "dictation alone: {:.2} s of audio in {:.2} s: {want}",
            clip.len() as f64 / 16_000.0,
            alone.elapsed().as_secs_f64()
        );
        let recognizer = if std::env::var("DICTATE_COPY").is_ok_and(|v| v == "1") {
            let before = rss_mb();
            match Recognizer::load(Path::new(model), threads, chunk) {
                Ok(copy) => {
                    println!(
                        "second copy: resident memory {before:.0} MB before, {:.0} MB after",
                        rss_mb()
                    );
                    Arc::new(copy)
                }
                Err(error) => panic!("{error}"),
            }
        } else {
            Arc::clone(&recognizer)
        };
        let reading = Arc::clone(&reading);
        std::thread::spawn(move || {
            let (mut runs, mut differ, mut took) = (0, 0, Duration::ZERO);
            while reading.load(Ordering::Relaxed) {
                let started = Instant::now();
                let text = dictation(&recognizer, &clip);
                took += started.elapsed();
                runs += 1;
                if text != want {
                    differ += 1;
                    println!("dictation {runs} differs: {text}");
                }
            }
            (runs, differ, took, clip.len() as f64 / 16_000.0)
        })
    });
    let names = ["YOU ", "THEM"];
    let pace = std::env::var("PACE").is_ok_and(|v| v == "1");
    let models = Path::new(model).parent().unwrap_or(Path::new("."));
    let steer = std::env::var("STEER").map_or(true, |v| v != "0") && vad::is_installed(models);
    println!(
        "first-word allowance: {}",
        if steer { "while speaking" } else { "always" }
    );
    let mut streams: Vec<_> = sides
        .iter()
        .map(|_| {
            recognizer.start_live(
                steer.then(|| SileroVad::load(models).ok()).flatten(),
                &utter_engines::asr::Hotwords::none(),
            )
        })
        .collect();
    let longest = sides.iter().map(Vec::len).max().unwrap_or(0);
    let mut lines: Vec<(usize, LiveLine)> = Vec::new();
    let mut decoding = Duration::ZERO;
    let mut worst = Duration::ZERO;
    let mut changes = 0;
    let mut last_text: Vec<String> = vec![String::new(); sides.len()];
    let started = Instant::now();
    for (n, offset) in (0..longest).step_by(PIECE).enumerate() {
        for (stream, side) in streams.iter_mut().zip(&sides) {
            if offset < side.len() {
                recognizer.feed_live(stream, &side[offset..(offset + PIECE).min(side.len())]);
            }
        }
        let step = Instant::now();
        let mut refs: Vec<_> = streams.iter_mut().collect();
        let decoded = recognizer.read_live(&mut refs, &mut |i, line| lines.push((i, line)));
        let took = step.elapsed();
        decoding += took;
        worst = worst.max(took);
        if decoded {
            for (i, stream) in streams.iter().enumerate() {
                let text = recognizer.live_text(stream);
                if text != last_text[i] {
                    changes += 1;
                    last_text[i] = text;
                }
            }
        }
        if pace {
            let due = Duration::from_millis(10 * (n as u64 + 1));
            if let Some(wait) = due.checked_sub(started.elapsed()) {
                std::thread::sleep(wait);
            }
        }
    }
    for stream in &mut streams {
        recognizer.end_live(stream);
    }
    let mut refs: Vec<_> = streams.iter_mut().collect();
    recognizer.read_live(&mut refs, &mut |i, line| lines.push((i, line)));
    for (i, stream) in streams.iter().enumerate() {
        if let Some(line) = recognizer.live_line(stream) {
            lines.push((i, line));
        }
    }
    reading.store(false, Ordering::Relaxed);
    if let Some(Ok((runs, differ, took, seconds))) = dictating.map(std::thread::JoinHandle::join) {
        println!(
            "dictations during the meeting: {runs}, {differ} with other text; {:.2} s each for \
             {seconds:.2} s of audio",
            took.as_secs_f64() / f64::from(runs.max(1))
        );
    }
    lines.sort_by(|a, b| a.1.at.total_cmp(&b.1.at));
    for (i, line) in &lines {
        let words = line.text.split_whitespace().count();
        println!(
            "{:6.2}  {}  ({words} words)  {}",
            line.at, names[*i], line.text
        );
    }
    let audio = longest as f64 / 16_000.0;
    println!(
        "{} lines; {audio:.1} s of audio a side, {} sides; decoding {:.2} s ({:.3} of real time), \
         worst step {:.0} ms; {changes} changes of the words being said; resident memory {:.0} MB",
        lines.len(),
        sides.len(),
        decoding.as_secs_f64(),
        decoding.as_secs_f64() / audio,
        worst.as_secs_f64() * 1000.0,
        rss_mb()
    );
    ExitCode::SUCCESS
}

/// One dictation of `clip` as the app reads it: Detect, fed 100 ms at a time, then finished.
fn dictation(recognizer: &Recognizer, clip: &[f32]) -> String {
    let mut stream = recognizer.start(
        "auto",
        utter_engines::asr::scripts_for("auto"),
        &utter_engines::asr::Hotwords::none(),
    );
    for piece in clip.chunks(DICTATION_PIECE) {
        recognizer.accept(&mut stream, piece);
    }
    recognizer.finish(stream, clip, false).text
}

/// A 16 kHz mono half or dictation, 16-bit or float.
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

/// This process's resident memory, from `ps`.
fn rss_mb() -> f64 {
    std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .map_or(0.0, |kb| kb / 1024.0)
}
