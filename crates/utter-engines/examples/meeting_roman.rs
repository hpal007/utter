//! Writes a recorded meeting's turns in Devanagari in Roman letters, as stage 6 of the after-call
//! transcript does, through a `llama-server` already running Gemma 4 E4B at `<port>`.
//! Each turn first loses a stray first word, as stage 5 leaves it. Prints how many turns were in
//! Devanagari, how many the check kept, and the time; each turn heard and written into
//! `<out tsv>`, when given:
//! `cargo run --release -p utter-engines --example meeting_roman -- <port> <meetings dir> <id> [<out tsv>]`

// A command-line tool: its results go to standard output.
#![allow(clippy::print_stdout)]

use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};
use utter_core::meetings::record::MeetingRecord;
use utter_core::meetings::{roman, script};
use utter_engines::cleanup;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [port, dir, id, out @ ..] = args.as_slice() else {
        eprintln!("usage: meeting_roman <port> <meetings dir> <id> [<out tsv>]");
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
    let mut file = match out.first().map(std::fs::File::create).transpose() {
        Ok(file) => file,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let mut texts: Vec<String> = record
        .speaker_turns
        .unwrap_or_default()
        .into_iter()
        .map(|turn| script::without_stray_start(&turn.text).to_owned())
        .collect();
    let borrowed: Vec<&str> = texts.iter().map(String::as_str).collect();
    let requests = roman::requests(&borrowed);
    let url = format!("http://127.0.0.1:{port}/v1/chat/completions");
    let client = cleanup::client();
    let started = Instant::now();
    let (mut wanted, mut written) = (0, 0);
    for request in &requests {
        let lines: Vec<&str> = request.iter().map(|&at| texts[at].as_str()).collect();
        let prompt = roman::prompt(&lines);
        let reply = match cleanup::chat_within(
            &client,
            &url,
            "",
            "gemma-4-e4b",
            &prompt.system,
            &prompt.user,
            0.0,
            Duration::from_secs(300),
            Some(prompt.response_tokens),
        ) {
            Ok(reply) => reply,
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::FAILURE;
            }
        };
        for (&at, rewrite) in request.iter().zip(roman::lines(&reply, request.len())) {
            let heard = std::mem::take(&mut texts[at]);
            let settled = roman::settle(heard.clone(), rewrite.clone());
            wanted += 1;
            written += usize::from(settled != heard);
            if let Some(file) = file.as_mut() {
                let line = format!(
                    "{}\t{}\t{}\n",
                    settled != heard,
                    heard,
                    rewrite.unwrap_or_default()
                );
                if let Err(error) = file.write_all(line.as_bytes()) {
                    eprintln!("{error}");
                    return ExitCode::FAILURE;
                }
            }
            texts[at] = settled;
        }
    }
    println!(
        "{id}: {} turns, {wanted} in Devanagari, {written} written in Roman letters, {} requests, {:.0} s",
        texts.len(),
        requests.len(),
        started.elapsed().as_secs_f64()
    );
    ExitCode::SUCCESS
}
