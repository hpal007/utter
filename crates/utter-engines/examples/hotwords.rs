//! Checks hotwords against the speech model, straight on sherpa-onnx:
//! `cargo run --release -p utter-engines --example hotwords -- <tokens|time> <model dir> <wav>...`
//! `tokens` prints the tokens each file is read as, a word to a line, so the way the model
//! writes a word can be checked against `utter_core::dictionary::hotwords::Tokens::split`.
//! `time` reads each file as a dictation does (20 ms pieces, then the silent tail) with greedy
//! search and with modified beam search (`BEAM` paths, default 4), and prints the milliseconds
//! from the last sample to the text (the wait after key up) and their medians. `LANGUAGE` (default `en`) and `SCRIPTS` (default `latin`) are
//! the streams' options; beam search ignores our build's options.

// A command-line tool: its results go to standard output.
#![allow(clippy::print_stdout)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use sherpa_onnx::{OnlineRecognizer, OnlineRecognizerConfig, OnlineStream};

const RATE: i32 = 16_000;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [mode, model, files @ ..] = args.as_slice() else {
        eprintln!("usage: hotwords <tokens|time> <model dir> <wav>...");
        return ExitCode::FAILURE;
    };
    let dir = Path::new(model);
    let language = std::env::var("LANGUAGE").unwrap_or_else(|_| "en".into());
    let scripts = std::env::var("SCRIPTS").unwrap_or_else(|_| "latin".into());
    let paths = || {
        files
            .iter()
            .map(PathBuf::from)
            .filter_map(|p| read_16k_mono(&p).ok().map(|s| (p, s)))
    };
    match mode.as_str() {
        "tokens" => {
            let greedy = load(dir, "greedy_search");
            for (path, samples) in paths() {
                let stream = open(&greedy, &language, &scripts);
                let tokens = read(&greedy, &stream, &samples);
                println!("# {}", path.display());
                let mut word = Vec::new();
                for token in tokens {
                    if token.starts_with(' ') && !word.is_empty() {
                        println!("{}", word.join(" "));
                        word.clear();
                    }
                    word.push(token.replace(' ', "\u{2581}"));
                }
                println!("{}", word.join(" "));
            }
        }
        "time" => {
            let beam = std::env::var("BEAM")
                .ok()
                .and_then(|b| b.parse().ok())
                .unwrap_or(4);
            let greedy = load(dir, "greedy_search");
            let beam_search = {
                let mut config = config(dir, "modified_beam_search");
                config.max_active_paths = beam;
                OnlineRecognizer::create(&config).expect("the model loads")
            };
            let (mut greedy_ms, mut beam_ms) = (Vec::new(), Vec::new());
            for (path, samples) in paths() {
                let (g, gt) = timed(&greedy, &language, &scripts, &samples);
                let (b, bt) = timed(&beam_search, &language, &scripts, &samples);
                println!(
                    "{}\t{:.1} s audio\tgreedy {g:.0} ms\tbeam {b:.0} ms\n  greedy: {gt}\n  beam:   {bt}",
                    path.file_stem().and_then(|s| s.to_str()).unwrap_or("?"),
                    samples.len() as f64 / f64::from(RATE)
                );
                greedy_ms.push(g);
                beam_ms.push(b);
            }
            println!(
                "{} files: greedy p50 {:.0} ms p90 {:.0} ms; beam {beam} p50 {:.0} ms p90 {:.0} ms",
                greedy_ms.len(),
                percentile(&mut greedy_ms, 0.5),
                percentile(&mut greedy_ms, 0.9),
                percentile(&mut beam_ms, 0.5),
                percentile(&mut beam_ms, 0.9),
            );
        }
        _ => {
            eprintln!("the mode is tokens or time");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

fn config(dir: &Path, decoding: &str) -> OnlineRecognizerConfig {
    let file = |name: &str| Some(dir.join(name).to_string_lossy().into_owned());
    let mut config = OnlineRecognizerConfig::default();
    config.model_config.transducer.encoder = file("encoder.int8.onnx");
    config.model_config.transducer.decoder = file("decoder.int8.onnx");
    config.model_config.transducer.joiner = file("joiner.int8.onnx");
    config.model_config.tokens = file("tokens.txt");
    config.model_config.num_threads = 2;
    config.model_config.provider = Some("cpu".into());
    config.decoding_method = Some(decoding.into());
    config
}

fn load(dir: &Path, decoding: &str) -> OnlineRecognizer {
    OnlineRecognizer::create(&config(dir, decoding)).expect("the model loads")
}

fn open(recognizer: &OnlineRecognizer, language: &str, scripts: &str) -> OnlineStream {
    let stream = recognizer.create_stream();
    stream.set_option("language", language);
    stream.set_option("scripts", scripts);
    stream.accept_waveform(RATE, &[0.0; 8_000]);
    stream
}

/// The tokens of `samples` read to the end on `stream`.
fn read(recognizer: &OnlineRecognizer, stream: &OnlineStream, samples: &[f32]) -> Vec<String> {
    feed(recognizer, stream, samples);
    end(recognizer, stream)
}

/// `samples` fed and decoded as they come, as while a dictation is spoken.
fn feed(recognizer: &OnlineRecognizer, stream: &OnlineStream, samples: &[f32]) {
    for piece in samples.chunks(320) {
        stream.accept_waveform(RATE, piece);
        while recognizer.is_ready(stream) {
            recognizer.decode(stream);
        }
    }
}

/// The silent tail twice and the flush, as after a dictation's key comes up; its tokens.
fn end(recognizer: &OnlineRecognizer, stream: &OnlineStream) -> Vec<String> {
    stream.accept_waveform(RATE, &vec![0.0; 17_920 * 2]);
    stream.input_finished();
    while recognizer.is_ready(stream) {
        recognizer.decode(stream);
    }
    recognizer
        .get_result(stream)
        .map(|r| r.tokens)
        .unwrap_or_default()
}

/// Milliseconds the whole read took, and its text.
fn timed(
    recognizer: &OnlineRecognizer,
    language: &str,
    scripts: &str,
    samples: &[f32],
) -> (f64, String) {
    let stream = open(recognizer, language, scripts);
    feed(recognizer, &stream, samples);
    let started = Instant::now();
    end(recognizer, &stream);
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    let text = recognizer
        .get_result(&stream)
        .map(|r| r.text.trim().to_owned())
        .unwrap_or_default();
    (ms, text)
}

fn percentile(values: &mut [f64], at: f64) -> f64 {
    values.sort_by(f64::total_cmp);
    values
        .get(((values.len() as f64 - 1.0) * at).round() as usize)
        .copied()
        .unwrap_or_default()
}

/// A 16 kHz mono WAV's samples.
fn read_16k_mono(path: &Path) -> Result<Vec<f32>, String> {
    let mut reader = hound::WavReader::open(path).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    if spec.sample_rate != 16_000 || spec.channels != 1 {
        return Err("want 16 kHz mono".into());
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
