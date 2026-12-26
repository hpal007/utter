//! Reads a recorded meeting's turns, at the times its record gives them, as stages 4 and 5 of
//! the after-call transcript do: each turn in Detect, then the turns written in the
//! wrong alphabet again as English. Prints how many turns are written in Devanagari and in other
//! letters before and after stage 5, by speaker; the text only into `<out tsv>`, when given:
//! `cargo run --release -p utter-engines --example meeting_script -- <model dir> <threads> <meetings dir> <id> [<out tsv>]`

// A command-line tool: its results go to standard output.
#![allow(clippy::print_stdout)]

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;
use utter_core::meetings::record::MeetingRecord;
use utter_core::meetings::script::ReadAgain;
use utter_core::meetings::slicing::{self, NEMOTRON_LIMIT};
use utter_core::meetings::transcript::{TurnSource, TurnTrack};
use utter_core::models::token_estimate::is_devanagari;
use utter_engines::asr::Recognizer;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [model, threads, dir, id, out @ ..] = args.as_slice() else {
        eprintln!("usage: meeting_script <model dir> <threads> <meetings dir> <id> [<out tsv>]");
        return ExitCode::FAILURE;
    };
    let Ok(threads) = threads.parse::<u32>() else {
        eprintln!("threads is a number");
        return ExitCode::FAILURE;
    };
    let dir = Path::new(dir);
    let record = std::fs::read_to_string(dir.join(format!("{id}.meeting.json")))
        .ok()
        .and_then(|text| MeetingRecord::from_json(&text));
    let Some(record) = record else {
        eprintln!("no meeting {id} in {}", dir.display());
        return ExitCode::FAILURE;
    };
    let half = |name: &Option<String>| -> Result<Vec<f32>, String> {
        name.as_ref()
            .map_or(Ok(Vec::new()), |name| read(&dir.join(name)))
    };
    let (mic, system) = match (half(&record.mic_file_name), half(&record.system_file_name)) {
        (Ok(mic), Ok(system)) => (mic, system),
        (Err(error), _) | (_, Err(error)) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let recognizer = match Recognizer::load(
        Path::new(model),
        threads,
        utter_engines::asr::Read::Streaming { chunk_ms: 1_120 },
    ) {
        Ok(recognizer) => recognizer,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let mut file = match out.first().map(std::fs::File::create).transpose() {
        Ok(file) => file,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let read_turn = |samples: &[f32], start: f64, end: f64, english: bool| {
        let range = slicing::turn_range(start, end, samples.len());
        slicing::text(range, samples, NEMOTRON_LIMIT, |piece| {
            Ok::<_, std::convert::Infallible>(if english {
                recognizer
                    .read_meeting_piece_in_english(piece, &utter_engines::asr::Hotwords::none())
            } else {
                recognizer.read_meeting_piece(piece, &utter_engines::asr::Hotwords::none())
            })
        })
        .unwrap_or_else(|never| match never {})
    };

    let started = Instant::now();
    let (mut detect_s, mut english_s) = (0.0, 0.0);
    let mut counts: BTreeMap<String, Counts> = BTreeMap::new();
    for turn in record.speaker_turns.iter().flatten() {
        if turn.source == Some(TurnSource::Dictated) {
            continue;
        }
        let samples = if turn.track == TurnTrack::You {
            &mic
        } else {
            &system
        };
        let reading = Instant::now();
        let heard = read_turn(samples, turn.start, turn.end, false);
        detect_s += reading.elapsed().as_secs_f64();
        if heard.is_empty() {
            continue;
        }
        let why = ReadAgain::of(&heard, turn.end - turn.start);
        let reading = Instant::now();
        let settled = match why {
            Some(why) => why.settle(
                heard.clone(),
                read_turn(samples, turn.start, turn.end, true),
            ),
            None => heard.clone(),
        };
        english_s += reading.elapsed().as_secs_f64();
        for speaker in [turn.speaker_id.as_str(), "all"] {
            counts
                .entry(speaker.to_owned())
                .or_default()
                .add(&heard, &settled, why.is_some());
        }
        if let Some(file) = file.as_mut() {
            let line = format!(
                "{}\t{:.2}\t{}\t{}\n",
                turn.speaker_id,
                turn.start,
                heard.replace(['\t', '\n'], " "),
                settled.replace(['\t', '\n'], " ")
            );
            if let Err(error) = file.write_all(line.as_bytes()) {
                eprintln!("{error}");
                return ExitCode::FAILURE;
            }
        }
    }
    for (speaker, c) in &counts {
        println!(
            "{speaker}: {} turns; Devanagari {} -> {}, other letters {} -> {}; {} read again as \
             English, {} dropped",
            c.turns, c.devanagari.0, c.devanagari.1, c.other.0, c.other.1, c.read_again, c.dropped
        );
    }
    println!(
        "read in {:.1} s: Detect {detect_s:.1} s, again as English {english_s:.1} s",
        started.elapsed().as_secs_f64()
    );
    ExitCode::SUCCESS
}

/// Turns, and those written in Devanagari and in other letters, before and after stage 5.
#[derive(Default)]
struct Counts {
    turns: usize,
    devanagari: (usize, usize),
    other: (usize, usize),
    read_again: usize,
    dropped: usize,
}

impl Counts {
    fn add(&mut self, heard: &str, settled: &str, read_again: bool) {
        let devanagari = |text: &str| usize::from(text.chars().any(is_devanagari));
        let other = |text: &str| {
            usize::from(
                text.chars()
                    .any(|c| c.is_alphabetic() && !c.is_ascii() && !is_devanagari(c)),
            )
        };
        self.turns += 1;
        self.devanagari.0 += devanagari(heard);
        self.devanagari.1 += devanagari(settled);
        self.other.0 += other(heard);
        self.other.1 += other(settled);
        self.read_again += usize::from(read_again);
        self.dropped += usize::from(settled.is_empty());
    }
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
