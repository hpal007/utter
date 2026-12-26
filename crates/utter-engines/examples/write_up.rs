//! Writes up a recorded meeting again with stage 7 alone, the way `meeting_transcript::write_up`
//! does, from its record's turns: no speech stage runs and the record is never written. Prints
//! the summary and each request's time; the whole write-up as Markdown into `<out md>`, when
//! given:
//! `cargo run --release -p utter-engines --example write_up -- <meetings dir> <id> [<out md>]`
//!
//! With `UTTER_SUMMARY_URL` unset it runs Gemma 4 E4B on this Mac: `UTTER_MODELS` is the models
//! folder that holds it, and `llama-server` is the copy `make vendor` fetched, or
//! `UTTER_LLAMA_SERVER`. With it set, the summary is asked of that chat endpoint, as a cloud
//! provider: `UTTER_SUMMARY_MODEL` names the model and `UTTER_SUMMARY_KEY` is its key
//! (`https://api.anthropic.com/v1/messages` speaks Claude's Messages API). `UTTER_SUMMARY_TERMS`
//! is the dictionary's terms, comma-separated, as the summary's instructions get them.
//! `UTTER_SUMMARY_REPLIES` is a file each raw reply is written to, before stage 7 reads it.

// A command-line tool: its results go to standard output.
#![allow(clippy::print_stdout)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};
use utter_core::meetings::markdown;
use utter_core::meetings::record::MeetingRecord;
use utter_core::meetings::stage::{MeetingModel, MeetingModelPlace};
use utter_core::meetings::summary::{self, MeetingPrompt, SummaryError};
use utter_core::meetings::transcript;
use utter_core::models::helper_launch::HelperModel;
use utter_engines::{cleanup, helper, summary_model};

/// As stage 7 waits for one reply.
const SUMMARY_TIMEOUT: Duration = Duration::from_secs(120);
/// Room a cloud model gets to think on top of the reply, as stage 7 gives it.
const CLOUD_REASONING_ROOM: u32 = 4_096;
/// As long as stage 7 lets Gemma load.
const GEMMA_LOAD_LIMIT: Duration = Duration::from_secs(90);

/// Who writes the summary.
enum Writer {
    Gemma {
        helper: Box<helper::Helper>,
        model: HelperModel,
    },
    Cloud {
        url: String,
        id: String,
        key: String,
    },
}

impl Writer {
    /// The writer the environment names, or why there is none.
    fn from_env() -> Result<Self, String> {
        if let Ok(url) = std::env::var("UTTER_SUMMARY_URL") {
            let id = std::env::var("UTTER_SUMMARY_MODEL")
                .map_err(|_| "UTTER_SUMMARY_MODEL names the cloud model".to_owned())?;
            let key = std::env::var("UTTER_SUMMARY_KEY").unwrap_or_default();
            return Ok(Self::Cloud { url, id, key });
        }
        let models = std::env::var("UTTER_MODELS")
            .map_err(|_| "UTTER_MODELS is the models folder that holds Gemma 4 E4B".to_owned())?;
        let models = PathBuf::from(models);
        if !summary_model::is_downloaded(&models) {
            return Err(format!(
                "{} is not downloaded in {}",
                summary_model::NAME,
                models.display()
            ));
        }
        let binary = std::env::var("UTTER_LLAMA_SERVER").map_or_else(
            |_| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../vendor/llama-b12359/macos/llama-server")
            },
            PathBuf::from,
        );
        let pid_file = std::env::temp_dir().join("utter-write-up-helper.pid");
        Ok(Self::Gemma {
            helper: Box::new(helper::Helper::named(
                "meeting summary",
                GEMMA_LOAD_LIMIT,
                binary,
                pid_file,
            )),
            model: summary_model::helper_model(&models),
        })
    }

    /// Named as the meeting record names it.
    fn model(&self) -> MeetingModel {
        match self {
            Self::Gemma { .. } => MeetingModel::new(
                summary_model::ID,
                &format!("{} on this Mac", summary_model::NAME),
                MeetingModelPlace::ThisMac,
            ),
            Self::Cloud { id, .. } => MeetingModel::new(id, id, MeetingModelPlace::Cloud),
        }
    }

    /// One request's raw reply.
    fn ask(
        &mut self,
        client: &reqwest::blocking::Client,
        prompt: &MeetingPrompt,
    ) -> Result<String, SummaryError> {
        let (url, id, key, budget) = match self {
            Self::Gemma { helper, model } => {
                let port = helper
                    .ensure(model)
                    .map_err(|error| SummaryError::Failed(error.to_string()))?;
                (
                    format!("http://127.0.0.1:{port}/v1/chat/completions"),
                    summary_model::ID.to_owned(),
                    String::new(),
                    prompt.response_tokens,
                )
            }
            Self::Cloud { url, id, key } => (
                url.clone(),
                id.clone(),
                key.clone(),
                prompt.response_tokens + CLOUD_REASONING_ROOM,
            ),
        };
        cleanup::chat_within(
            client,
            &url,
            &key,
            &id,
            &prompt.system,
            &prompt.user,
            0.0,
            SUMMARY_TIMEOUT,
            Some(budget),
        )
        .map_err(|error| match error {
            cleanup::CleanupError::Truncated => SummaryError::CutOff,
            other => SummaryError::Failed(other.to_string()),
        })
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [dir, id, out @ ..] = args.as_slice() else {
        eprintln!("usage: write_up <meetings dir> <id> [<out md>]");
        return ExitCode::FAILURE;
    };
    let record = std::fs::read_to_string(Path::new(dir).join(format!("{id}.meeting.json")))
        .ok()
        .and_then(|text| MeetingRecord::from_json(&text));
    let Some(mut record) = record else {
        eprintln!("no meeting {id} in {dir}");
        return ExitCode::FAILURE;
    };
    let mut writer = match Writer::from_env() {
        Ok(writer) => writer,
        Err(why) => {
            eprintln!("{why}");
            return ExitCode::FAILURE;
        }
    };
    let terms: Vec<String> = std::env::var("UTTER_SUMMARY_TERMS")
        .unwrap_or_default()
        .split(',')
        .map(|term| term.trim().to_owned())
        .filter(|term| !term.is_empty())
        .collect();
    record.clear_write_up();

    let text = record.summary_text();
    let turns = transcript::for_summary(record.speaker_turns.as_deref().unwrap_or_default());
    let said = record.said_lines();
    let source = summary::WriteUpSource {
        text: &text,
        notes: record.notes.as_deref(),
        note_lines: record.note_lines.as_deref(),
        said: &said,
        turns: &turns,
        title_may_be_written: record.title_may_be_written(),
        vocabulary: &terms,
        // No task gets a due day here: the replay has no local clock to read the meeting's day.
        day: None,
    };
    let model = writer.model();
    let local = matches!(writer, Writer::Gemma { .. });
    let client = if local {
        cleanup::client()
    } else {
        cleanup::cloud_client()
    };
    let started = Instant::now();
    let mut requests = 0;
    // A cloud model is taken to hold a part, as stage 7 takes it.
    let fits = |prompt: &MeetingPrompt| !local || summary::fits_helper(prompt);
    let mut replies = std::env::var("UTTER_SUMMARY_REPLIES")
        .ok()
        .and_then(|path| std::fs::File::create(path).ok());
    let mut ask = |prompt: &MeetingPrompt| {
        requests += 1;
        let asked = Instant::now();
        let reply = writer.ask(&client, prompt);
        eprintln!(
            "request {requests}: {} characters in, {:.1} s{}",
            prompt.system.chars().count() + prompt.user.chars().count(),
            asked.elapsed().as_secs_f64(),
            reply
                .as_ref()
                .err()
                .map_or_else(String::new, |e| format!(", {e}"))
        );
        if let (Some(file), Ok(text)) = (replies.as_mut(), reply.as_ref()) {
            use std::io::Write;
            let _ = writeln!(file, "=== request {requests}\n{text}\n");
        }
        reply
    };
    let (write_up, run) = summary::write_up(
        source,
        &model,
        Ok(()),
        &fits,
        // Gemma and a cloud model read a part at a time, as stage 7 has them.
        summary::CHUNK_LIMIT,
        &mut ask,
        &mut |seconds| std::thread::sleep(Duration::from_secs_f64(seconds)),
        &mut |_| {},
    );
    let seconds = started.elapsed().as_secs_f64();
    record.apply(&write_up);
    println!(
        "{} on {id}: {:?} in {seconds:.1} s",
        model.label, run.outcome
    );
    if let Some(note) = &run.note {
        println!("note: {note}");
    }
    let written = markdown::markdown(&record, id);
    let head = written.split("\n## Transcript").next().unwrap_or(&written);
    println!("\n{head}");
    if let Some(out) = out.first()
        && let Err(error) = std::fs::write(out, &written)
    {
        eprintln!("could not write {out}: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
