//! The plain data commands (History, Words, meetings, stats, debug) printed as text,
//! or as the app's own JSON answer with `--json`. Only the log is read from its file directly.

use crate::colours::fit;
use crate::plain_output::Out;
use crate::{App, Exit, not_running};
use serde_json::Value;
use std::io::{BufRead, IsTerminal, Write};
use std::time::Duration;
use utter_common::protocol::{Command, Recording};
use utter_common::writeup::WriteUp;
use utter_core::meetings::record::MeetingRecord;

/// How long a Retry may take: it hears the recording again.
pub(crate) const REDO_WAIT: Duration = Duration::from_secs(300);
/// How long a meeting's transcript and write-up may take: a long call is read a turn at a time.
pub(crate) const MEETING_WAIT: Duration = Duration::from_secs(3_600);
/// How long a question about the meeting recording now may take: Gemma may load first.
pub(crate) const ASK_WAIT: Duration = Duration::from_secs(180);

/// Asks the app; `Err` is the exit already explained.
fn ask(app: &App, command: Command, wait: Option<Duration>) -> Result<Value, Exit> {
    let wait = wait.unwrap_or(utter_common::socket::TIMEOUT);
    match app.ask_with(command, Some(wait), &mut |_| {}) {
        Ok(data) => Ok(data.unwrap_or_default()),
        Err(Exit::NotRunning) => Err(not_running(app)),
        Err(exit) => Err(exit),
    }
}

/// Opens the note pop-up on today's note.
pub fn note_open(app: &App) -> Exit {
    print_answer(app, Command::NoteOpen, None, |_| {
        println!("Today's note is open.")
    })
}

/// A day's note: printed as it is, or a line saying the day has none.
pub fn note(app: &App, command: Command) -> Exit {
    print_answer(app, command, None, |note| {
        // The note as written: its own lines, never wrapped or coloured.
        let words = text(note, "text");
        if words.trim().is_empty() {
            println!("Nothing written on {}.", text(note, "date"));
        } else {
            println!("{}", words.trim_end());
        }
    })
}

/// Prints the answer as JSON with `--json`, else with `print`.
fn print_answer(
    app: &App,
    command: Command,
    wait: Option<Duration>,
    print: impl Fn(&Value),
) -> Exit {
    match ask(app, command, wait) {
        Ok(value) => {
            if app.json {
                app.print_json(&value);
            } else {
                print(&value);
            }
            Exit::Done
        }
        Err(exit) => exit,
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn number(value: &Value, key: &str) -> f64 {
    value.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

/// `count` and `one` or `many` after it (`1 snippet`, `3 snippets`).
fn counted(count: f64, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1.0 { one } else { many })
}

/// `text` on one line in `width` columns, its end cut to "…" when it is longer.
fn one_line(text: &str, width: usize) -> String {
    fit(
        &text.split_whitespace().collect::<Vec<_>>().join(" "),
        width,
    )
}

/// A yes from the terminal, or `--yes`; no terminal and no `--yes` is a no.
fn agreed(question: &str, yes: bool) -> bool {
    if yes {
        return true;
    }
    if !std::io::stdin().is_terminal() {
        eprintln!("utter: {question} Add --yes to do it without asking.");
        return false;
    }
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().lock().read_line(&mut answer);
    answer.trim().eq_ignore_ascii_case("y") || answer.trim().eq_ignore_ascii_case("yes")
}

fn print_rows(rows: &Value) {
    let Some(rows) = rows.as_array() else { return };
    if rows.is_empty() {
        println!("No dictations.");
    }
    // The words take what the id, the time and the app leave of the terminal.
    let room = Out::stdout().room(8 + 2 + 16 + 2 + 14 + 2, 60);
    for row in rows {
        let id: String = text(row, "id").chars().take(8).collect();
        let app = row.get("app").and_then(Value::as_str).unwrap_or("-");
        let words = match row.get("failure").and_then(Value::as_str) {
            Some(failure) => one_line(&format!("({failure})"), room),
            None => one_line(text(row, "text"), room),
        };
        println!(
            "{id}  {}  {:14}  {words}",
            text(row, "recorded"),
            one_line(app, 14)
        );
    }
}

pub(crate) fn history_list(app: &App, query: &str, limit: Option<u32>) -> Exit {
    let command = Command::HistoryList {
        query: query.to_owned(),
        limit,
    };
    print_answer(app, command, None, print_rows)
}

pub(crate) fn history_show(app: &App, id: &str) -> Exit {
    print_answer(
        app,
        Command::HistoryShow { id: id.to_owned() },
        None,
        |shown| {
            let out = Out::stdout();
            let row =
                |label: &str, value: &str| println!("{}", out.row(&format!("{label:<11}"), value));
            let entry = &shown["entry"];
            println!("{}  {}", text(entry, "id"), text(entry, "recorded"));
            if let Some(app) = entry.get("app").and_then(Value::as_str) {
                row("app", app);
            }
            if let Some(failure) = entry.get("failure").and_then(Value::as_str) {
                row("failed", failure);
            }
            row("heard", text(shown, "heard"));
            row("cleaned", text(shown, "cleaned"));
            row("delivered", text(entry, "text"));
            if let Some(corrected) = shown.get("corrected").and_then(Value::as_str) {
                row("corrected", corrected);
            }
            if entry.get("cleanupChanged").and_then(Value::as_bool) == Some(true) {
                let changes: String = shown["changes"]
                    .as_array()
                    .map(|runs| {
                        runs.iter()
                            .map(|run| match text(run, "kind") {
                                "deleted" => format!("[-{}-]", text(run, "text")),
                                "inserted" => format!("{{+{}+}}", text(run, "text")),
                                _ => text(run, "text").to_owned(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                row("changes", &changes);
            }
            let stages: Vec<String> = entry["stages"]
                .as_array()
                .map(|stages| {
                    stages
                        .iter()
                        .map(|s| format!("{} {:.0} ms", text(s, "label"), number(s, "ms")))
                        .collect()
                })
                .unwrap_or_default();
            if !stages.is_empty() {
                row("timings", &stages.join(", "));
            }
            let marks: Vec<&str> = entry["provenance"]
                .as_array()
                .map(|p| p.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if !marks.is_empty() {
                row("ran on", &marks.join(", "));
            }
            row(
                "recording",
                shown
                    .get("recording")
                    .and_then(Value::as_str)
                    .unwrap_or("none kept"),
            );
        },
    )
}

/// Plays the recording kept with a dictation, here, until it ends.
pub(crate) fn history_play(app: &App, id: &str) -> Exit {
    let found = match ask(app, Command::HistoryAudio { id: id.to_owned() }, None) {
        Ok(found) => found,
        Err(exit) => return exit,
    };
    let Ok(recording) = serde_json::from_value::<Recording>(found) else {
        eprintln!("utter: Utter's answer did not read");
        return Exit::Failed;
    };
    match recording.path {
        Some(path) => play(&path),
        None => {
            eprintln!("utter: no recording is kept with {}", recording.id);
            Exit::Failed
        }
    }
}

/// Plays a WAV file with the Mac's own player.
#[cfg(target_os = "macos")]
fn play(path: &str) -> Exit {
    eprintln!("Playing {path}; Ctrl-C stops.");
    match std::process::Command::new("/usr/bin/afplay")
        .arg(path)
        .status()
    {
        Ok(status) if status.success() => Exit::Done,
        Ok(status) => {
            eprintln!("utter: afplay ended with {status}");
            Exit::Failed
        }
        Err(error) => {
            eprintln!("utter: afplay did not run: {error}");
            Exit::Failed
        }
    }
}

/// Plays a WAV file with .NET's player, which every Windows has. The path goes in the
/// environment, so nothing in it reads as a command.
#[cfg(windows)]
fn play(path: &str) -> Exit {
    eprintln!("Playing {path}; Ctrl-C stops.");
    match std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$ErrorActionPreference = 'Stop'; \
             (New-Object System.Media.SoundPlayer $env:UTTER_PLAY).PlaySync()",
        ])
        .env("UTTER_PLAY", path)
        .status()
    {
        Ok(status) if status.success() => Exit::Done,
        Ok(status) => {
            eprintln!("utter: the recording did not play ({status})");
            Exit::Failed
        }
        Err(error) => {
            eprintln!("utter: PowerShell did not run: {error}");
            Exit::Failed
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn play(path: &str) -> Exit {
    eprintln!("utter: nothing plays sound here; the recording is {path}");
    Exit::Failed
}

pub(crate) fn history_copy(app: &App, id: &str) -> Exit {
    print_answer(
        app,
        Command::HistoryCopy { id: id.to_owned() },
        None,
        |done| {
            let room = Out::stdout().room("Copied: ".len(), 60);
            println!("Copied: {}", one_line(text(done, "text"), room));
        },
    )
}

pub(crate) fn history_rm(app: &App, id: &str) -> Exit {
    print_answer(
        app,
        Command::HistoryRm { id: id.to_owned() },
        None,
        |done| {
            println!("Deleted {} and its recording.", text(done, "id"));
        },
    )
}

pub(crate) fn history_clear(app: &App, yes: bool) -> Exit {
    if !agreed(
        "Delete every dictation, with its recording? This cannot be undone.",
        yes,
    ) {
        return Exit::Failed;
    }
    print_answer(app, Command::HistoryClear, None, |done| {
        println!(
            "Deleted {}.",
            counted(number(done, "deleted"), "dictation", "dictations")
        );
    })
}

pub(crate) fn history_export(app: &App, folder: Option<&str>) -> Exit {
    let folder = folder.map_or_else(
        || std::env::current_dir().unwrap_or_default(),
        std::path::PathBuf::from,
    );
    let folder = std::fs::canonicalize(&folder).unwrap_or(folder);
    let command = Command::HistoryExport {
        folder: folder.display().to_string(),
    };
    print_answer(app, command, Some(REDO_WAIT), |summary| {
        let said = format!(
            "Exported {} and {} to {}.",
            counted(number(summary, "dictations"), "dictation", "dictations"),
            counted(number(summary, "recordings"), "recording", "recordings"),
            text(summary, "folderPath")
        );
        println!("{}", Out::stdout().say(&said));
    })
}

pub(crate) fn history_retry(app: &App, id: &str) -> Exit {
    print_answer(
        app,
        Command::HistoryRetry { id: id.to_owned() },
        Some(REDO_WAIT),
        |done| match done.get("text").and_then(Value::as_str) {
            Some(text) => println!("{text}\n\n(on the clipboard)"),
            None => println!("Heard nothing in the recording."),
        },
    )
}

pub(crate) fn history_clean_again(app: &App, id: &str) -> Exit {
    print_answer(
        app,
        Command::HistoryCleanAgain { id: id.to_owned() },
        Some(REDO_WAIT),
        |_| println!("Cleaned again; `utter history show {id}` shows it."),
    )
}

fn print_words(info: &Value) {
    let out = Out::stdout();
    if let Some(notice) = info.get("notice").and_then(Value::as_str) {
        println!("{}", out.say(notice));
    }
    for word in info["words"].as_array().into_iter().flatten() {
        let write = match word.get("write").and_then(Value::as_str) {
            Some(write) => format!(" → {write}"),
            None => String::new(),
        };
        let learned = if word.get("learned").and_then(Value::as_bool) == Some(true) {
            "  (learned)"
        } else {
            ""
        };
        println!(
            "{}{write}  used {}{learned}",
            text(word, "word"),
            number(word, "useCount")
        );
    }
    let snippets = info["snippets"].as_array();
    if snippets.is_some_and(|s| !s.is_empty()) {
        println!("\nSnippets:");
    }
    for snippet in snippets.into_iter().flatten() {
        let head = format!("\"{}\" → ", text(snippet, "command"));
        let room = out.room(crate::plain_output::columns(&head), 60);
        println!("{head}{}", one_line(text(snippet, "payload"), room));
    }
    println!(
        "\n{}, {}.",
        counted(number(info, "totalWords"), "word", "words"),
        counted(number(info, "totalSnippets"), "snippet", "snippets")
    );
}

pub(crate) fn words_list(app: &App, query: &str) -> Exit {
    print_answer(
        app,
        Command::WordsList {
            query: query.to_owned(),
        },
        None,
        print_words,
    )
}

pub(crate) fn words_add(app: &App, word: &str, write: Option<&str>) -> Exit {
    let command = Command::WordsAdd {
        word: word.to_owned(),
        write: write.unwrap_or("").to_owned(),
        was: None,
    };
    print_answer(app, command, None, |_| match write {
        Some(write) => println!("\"{word}\" is written as \"{write}\"."),
        None => println!("\"{word}\" is in Words."),
    })
}

pub(crate) fn words_rm(app: &App, word: &str) -> Exit {
    let command = Command::WordsRm {
        word: word.to_owned(),
    };
    print_answer(app, command, None, |_| {
        println!("\"{word}\" is deleted; it is not learned again until added.")
    })
}

pub(crate) fn snippet_add(app: &App, command: &str, payload: &str) -> Exit {
    let ask = Command::SnippetAdd {
        command: command.to_owned(),
        payload: payload.to_owned(),
        was: None,
    };
    print_answer(app, ask, None, |_| {
        println!("Saying \"{command}\" pastes the snippet.")
    })
}

pub(crate) fn snippet_rm(app: &App, command: &str) -> Exit {
    let ask = Command::SnippetRm {
        command: command.to_owned(),
    };
    print_answer(app, ask, None, |_| {
        println!("The snippet \"{command}\" is deleted.")
    })
}

pub(crate) fn words_import(app: &App, file: &str) -> Exit {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("utter: {file} could not be read: {error}");
            return Exit::Failed;
        }
    };
    print_answer(app, Command::WordsImport { text }, None, |info| {
        println!("{}", Out::stdout().say(&text_of(info, "notice")));
    })
}

fn text_of(value: &Value, key: &str) -> String {
    text(value, key).to_owned()
}

/// The export, to `file` or stdout.
pub(crate) fn words_export(app: &App, file: Option<&str>) -> Exit {
    let exported = match ask(app, Command::WordsExport, None) {
        Ok(value) => value.as_str().unwrap_or_default().to_owned(),
        Err(exit) => return exit,
    };
    match file {
        None => {
            println!("{exported}");
            Exit::Done
        }
        Some(file) => match std::fs::write(file, exported) {
            Ok(()) => {
                println!("Words written to {file}.");
                Exit::Done
            }
            Err(error) => {
                eprintln!("utter: {file} not written: {error}");
                Exit::Failed
            }
        },
    }
}

fn print_meeting_status(status: &Value) {
    let out = Out::stdout();
    match status.get("recordingSeconds").and_then(Value::as_f64) {
        Some(seconds) => println!("Recording, {seconds:.0} s so far."),
        None => println!("Not recording."),
    }
    if let Some(call) = status.get("call").and_then(Value::as_str) {
        println!("A {call} call holds the microphone.");
    }
    if status
        .get("speechDetectionInstalled")
        .and_then(Value::as_bool)
        == Some(false)
    {
        println!(
            "{}",
            out.say("Speech detection is not downloaded: `utter models pull silero-vad-v6.2.1`")
        );
    }
    if status
        .get("speakerSeparationInstalled")
        .and_then(Value::as_bool)
        == Some(false)
    {
        println!(
            "{}",
            out.say(
                "Speaker separation is not downloaded: `utter models pull nemotron-3-diarization`"
            )
        );
    }
    if let Some(last) = status.get("last").filter(|l| !l.is_null()) {
        println!("\nLast meeting, {}:", text(last, "stamp"));
        for line in last["lines"].as_array().into_iter().flatten() {
            println!("{}", out.row("  ", line.as_str().unwrap_or_default()));
        }
    }
    println!(
        "\n{}",
        out.row("Meetings are kept in ", text(status, "folder"))
    );
}

pub(crate) fn meeting(app: &App, command: Command) -> Exit {
    print_answer(app, command, Some(REDO_WAIT), print_meeting_status)
}

/// A meeting as its Markdown; `--json` prints the record too. One not transcribed, or whose
/// summary was not written, says on stderr how to transcribe it again.
pub(crate) fn meeting_show(app: &App, command: Command) -> Exit {
    print_answer(app, command, Some(MEETING_WAIT), |meeting| {
        let markdown = text(meeting, "markdown");
        match meeting.get("folder").and_then(Value::as_str) {
            // Under the title, the first line.
            Some(folder) => {
                let (title, rest) = markdown.split_once('\n').unwrap_or((markdown, ""));
                print!("{title}\n\nFolder: {folder}\n{rest}");
            }
            None => print!("{markdown}"),
        }
        if let Some(again) = transcribe_again(meeting) {
            eprintln!("\n{again}");
        }
    })
}

/// Asks the summary model `question` about the meeting recording now and prints its answer.
pub(crate) fn meeting_ask(app: &App, question: String) -> Exit {
    print_answer(
        app,
        Command::MeetingAsk { question },
        Some(ASK_WAIT),
        |answer| {
            println!("{}", answer.as_str().unwrap_or_default());
        },
    )
}

/// Writes the missing gists, waiting until all are written, and says how many were.
pub(crate) fn meeting_gists(app: &App) -> Exit {
    print_answer(app, Command::MeetingGists, Some(MEETING_WAIT), |done| {
        let count = |key| number(done, key);
        println!("{} written.", counted(count("written"), "gist", "gists"));
        if count("unreadable") > 0.0 {
            println!(
                "{} not written: the reply was not a gist. Run it again to try them again.",
                counted(count("unreadable"), "meeting", "meetings")
            );
        }
        if count("busy") > 0.0 {
            println!(
                "{} left: being written up, so their own summary writes the gist.",
                counted(count("busy"), "meeting", "meetings")
            );
        }
    })
}

/// Rewrites the action items saved as plain lines, waiting until all are done, and says how
/// many meetings were.
pub(crate) fn meeting_tasks(app: &App) -> Exit {
    print_answer(app, Command::MeetingTasks, Some(MEETING_WAIT), |done| {
        let count = |key| number(done, key);
        println!(
            "Tasks rewritten in {}.",
            counted(count("written"), "meeting", "meetings")
        );
        if count("unreadable") > 0.0 {
            println!(
                "{} left as they were: the reply did not give every task back. Run it again to try them again.",
                counted(count("unreadable"), "meeting", "meetings")
            );
        }
        if count("busy") > 0.0 {
            println!(
                "{} left: being written up, so their own summary writes the tasks.",
                counted(count("busy"), "meeting", "meetings")
            );
        }
    })
}

/// How to transcribe again the meeting `meeting.show` answered, when it was not transcribed or
/// its summary was not written.
fn transcribe_again(meeting: &Value) -> Option<String> {
    let record = MeetingRecord::from_json(&meeting.get("record")?.to_string())?;
    let written = WriteUp::of(&record, String::new());
    let id = &record.id;
    if written.failure.is_some() {
        Some(format!(
            "Not transcribed: `utter meeting transcribe {id}` transcribes it again."
        ))
    } else if written.summary_failure.is_some() {
        Some(format!(
            "Its summary was not written: `utter meeting transcribe {id}` writes it again."
        ))
    } else {
        None
    }
}

/// Who spoke in a meeting: each speaker's number, name and time, and who was invited.
pub(crate) fn meeting_speakers(app: &App, id: Option<String>) -> Exit {
    print_answer(app, Command::MeetingWriteup { id }, None, |writeup| {
        println!("{} ({})", text(writeup, "title"), text(writeup, "id"));
        let speakers = writeup
            .get("speakers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if speakers.is_empty() {
            println!("No speakers: it has no transcript.");
        }
        for speaker in &speakers {
            println!("  {}", speaker_row(speaker));
        }
        let out = Out::stdout();
        let invited: Vec<&str> = writeup
            .get("invited")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if !invited.is_empty() {
            println!("{}", out.row("Invited: ", &invited.join(", ")));
        }
    })
}

/// A speaker's line: their number, name and how long they spoke.
fn speaker_row(speaker: &Value) -> String {
    let seconds = number(speaker, "seconds").round() as u64;
    format!(
        "{:>2}  {:<24} {:>2}:{:02}",
        number(speaker, "label"),
        one_line(text(speaker, "name"), 24),
        seconds / 60,
        seconds % 60
    )
}

/// Names a far-side speaker, or takes their name off with an empty `name`.
pub(crate) fn meeting_name(app: &App, id: Option<String>, label: u32, name: &str) -> Exit {
    let command = Command::MeetingName {
        id,
        label,
        name: name.to_owned(),
    };
    print_answer(app, command, Some(REDO_WAIT), |writeup| {
        let shown = writeup
            .get("speakers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|s| s.get("label").and_then(Value::as_u64) == Some(u64::from(label)))
            .map(|s| text(s, "name").to_owned())
            .unwrap_or_default();
        let said = if name.trim().is_empty() {
            format!("Speaker {label} has no name now: {shown}.")
        } else {
            format!("Speaker {label} is {shown} now.")
        };
        println!("{}", Out::stdout().say(&said));
    })
}

/// Files a meeting, as `utter meeting file` asks.
pub(crate) fn meeting_file(
    app: &App,
    id: Option<String>,
    folder: Option<String>,
    series: Option<bool>,
) -> Exit {
    let command = Command::MeetingFile { id, folder, series };
    print_answer(app, command, None, |said| {
        println!("{}", Out::stdout().say(said.as_str().unwrap_or_default()));
    })
}

/// The meeting folders: each one's name, meetings and series.
pub(crate) fn folders_list(app: &App) -> Exit {
    print_answer(app, Command::FoldersList, None, |folders| {
        let folders = folders.as_array().cloned().unwrap_or_default();
        if folders.is_empty() {
            println!("No folders yet; `utter meeting file <folder>` makes one.");
        }
        let width = folders
            .iter()
            .map(|f| text(f, "name").chars().count())
            .max()
            .unwrap_or(0);
        for folder in &folders {
            let series = folder
                .get("series")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            println!(
                "{:width$}  {}  {}",
                text(folder, "name"),
                counted(number(folder, "meetings"), "meeting", "meetings"),
                counted(series as f64, "series", "series"),
            );
        }
    })
}

pub(crate) fn folders_rename(app: &App, name: &str, new_name: &str) -> Exit {
    let command = Command::FoldersRename {
        name: name.to_owned(),
        new_name: new_name.to_owned(),
    };
    print_answer(app, command, None, |said| {
        println!("{}", said.as_str().unwrap_or_default());
    })
}

pub(crate) fn folders_delete(app: &App, name: &str) -> Exit {
    let command = Command::FoldersDelete {
        name: name.to_owned(),
    };
    print_answer(app, command, None, |cleared| {
        println!(
            "Deleted {}; {} left with no folder.",
            name.trim(),
            counted(cleared.as_f64().unwrap_or(0.0), "meeting", "meetings")
        );
    })
}

/// A length, as the window says one: "21 s" under a minute, "44 min", "1 h 12 min".
fn length_said(seconds: f64) -> String {
    if seconds < 59.5 {
        return format!("{} s", seconds.max(0.0).round() as u64);
    }
    let minutes = (seconds / 60.0).round() as u64;
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

pub(crate) fn meeting_list(app: &App) -> Exit {
    print_answer(app, Command::MeetingList, None, |rows| {
        let rows = rows.as_array().cloned().unwrap_or_default();
        if rows.is_empty() {
            println!("No meetings.");
        }
        let out = Out::stdout();
        for row in rows {
            let head = format!(
                "{}  {:12}  {:>10}  ",
                text(&row, "id"),
                text(&row, "status"),
                length_said(number(&row, "durationSeconds"))
            );
            // The title takes what is left of the terminal, cut short rather than wrapped.
            let room = out.room(crate::plain_output::columns(&head), usize::MAX);
            let folder = row
                .get("folderName")
                .and_then(Value::as_str)
                .map(|name| format!("  [{name}]"))
                .unwrap_or_default();
            let room = room.saturating_sub(folder.chars().count());
            println!("{head}{}{folder}", fit(text(&row, "title"), room));
        }
    })
}

/// `utter debug` without a terminal, or with `--json`: the stats `stats_rows` gives.
pub(crate) fn stats(app: &App) -> Exit {
    print_answer(app, Command::Stats, None, |info| {
        let out = Out::stdout();
        for (label, value) in stats_rows(info) {
            println!("{}", out.row(&format!("{label:<12}"), &value));
        }
    })
}

/// The stats as rows of a label and what it says: words, dictations, pace, apps and latency per
/// stage; "No dictations yet." alone when there are none.
pub(crate) fn stats_rows(info: &Value) -> Vec<(&'static str, String)> {
    if info.get("empty").and_then(Value::as_bool) == Some(true) {
        return vec![("", "No dictations yet.".to_owned())];
    }
    let mut rows = Vec::new();
    for (label, key) in [
        ("today", "today"),
        ("this week", "week"),
        ("all time", "allTime"),
    ] {
        let period = &info[key];
        rows.push((
            label,
            format!(
                "{} words in {} dictations",
                number(period, "words"),
                number(period, "dictations")
            ),
        ));
    }
    rows.push(("time saved", text(info, "timeSaved").to_owned()));
    rows.push(("streak", format!("{} days", number(info, "streakDays"))));
    if let Some(wpm) = info.get("wordsPerMinute").and_then(Value::as_f64) {
        rows.push(("pace", format!("{wpm:.0} words a minute")));
    }
    rows.push((
        "on device",
        format!("{}% transcribed here", number(info, "localPercent")),
    ));
    let apps: Vec<String> = info["topApps"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| format!("{} {}%", text(a, "name"), number(a, "percent")))
        .collect();
    if !apps.is_empty() {
        rows.push(("apps", apps.join(", ")));
    }
    for stage in info["latency"].as_array().into_iter().flatten() {
        rows.push((
            "latency",
            format!(
                "{:13} p50 {:.0} ms, p90 {:.0} ms ({} samples)",
                text(stage, "stage"),
                number(stage, "p50Ms"),
                number(stage, "p90Ms"),
                number(stage, "samples")
            ),
        ));
    }
    rows
}

pub(crate) fn debug_overlay(app: &App, show_it: bool) -> Exit {
    print_answer(app, Command::DebugOverlay { show: show_it }, None, |_| {
        if show_it {
            println!("The overlay shows for ten seconds.");
        }
    })
}

pub(crate) fn debug_notice(app: &App, kind: &str) -> Exit {
    let command = Command::DebugNotice {
        kind: kind.to_owned(),
    };
    print_answer(app, command, None, |_| {})
}

/// How correction watches ended, counted, and the apps no longer watched.
pub(crate) fn debug_corrections(app: &App) -> Exit {
    print_answer(app, Command::DebugCorrections, None, |counts| {
        let reasons = counts["reasons"].as_array().cloned().unwrap_or_default();
        if reasons.is_empty() {
            println!("No observations yet.");
            return;
        }
        for reason in &reasons {
            println!("{}: {}", text(reason, "reason"), number(reason, "count"));
        }
        let skipped: Vec<&str> = counts["not_watched"]
            .as_array()
            .map(|apps| apps.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if !skipped.is_empty() {
            println!(
                "\n{}",
                Out::stdout().row("No longer watched: ", &skipped.join(", "))
            );
        }
    })
}

/// How often a followed log is looked at for new lines.
const FOLLOW_INTERVAL: Duration = Duration::from_millis(250);

/// The end of the app's log, read from the file so it works with Utter stopped; with `follow`,
/// the lines after it as they are written.
pub(crate) fn debug_log(app: &App, count: usize, follow: bool) -> Exit {
    use utter_common::log;
    if app.json && follow {
        eprintln!("utter: --follow prints text, not JSON");
        return Exit::WrongArguments;
    }
    let Some(dir) = app.log_dir.as_deref() else {
        eprintln!("utter: the log folder is unknown on this computer");
        return Exit::Failed;
    };
    let path = log::file_in(dir);
    let lines = match log::tail(dir, count) {
        Ok(lines) => lines,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && follow => Vec::new(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!(
                "utter: no log yet at {}; Utter writes it while it runs",
                path.display()
            );
            return Exit::Failed;
        }
        Err(error) => {
            eprintln!("utter: {} could not be read: {error}", path.display());
            return Exit::Failed;
        }
    };
    if app.json {
        app.print_json(&serde_json::json!({ "file": path.display().to_string(), "lines": lines }));
        return Exit::Done;
    }
    for line in &lines {
        println!("{line}");
    }
    if !follow {
        return Exit::Done;
    }
    let mut followed = log::Follow::from_end(&path);
    loop {
        std::thread::sleep(FOLLOW_INTERVAL);
        match followed.new_lines() {
            Ok(lines) => lines.iter().for_each(|line| println!("{line}")),
            Err(error) => {
                eprintln!("utter: {} could not be read: {error}", path.display());
                return Exit::Failed;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_length_is_said_as_the_window_says_it() {
        assert_eq!(super::length_said(21.0), "21 s");
        assert_eq!(super::length_said(204.0), "3 min");
        assert_eq!(super::length_said(3600.0), "1 h");
        assert_eq!(super::length_said(4320.0), "1 h 12 min");
    }

    use super::*;

    /// A meeting Utter quit before transcribing, or before writing its summary, says how to
    /// transcribe it again, by its id; one written up says nothing.
    #[test]
    fn a_meeting_cut_short_says_how_to_transcribe_it_again() {
        let shown = |status: &str, summary_failure: Option<&str>| {
            serde_json::json!({
                "id": "2026-10-19T05-55-41Z-20B8",
                "markdown": "",
                "record": {
                    "id": "2026-10-19T05-55-41Z-20B8",
                    "startedAt": "2026-10-19T05:55:41Z",
                    "title": "Teams call",
                    "status": status,
                    "failure": (status == "failed")
                        .then_some("Utter quit before the transcript was finished."),
                    "summaryFailure": summary_failure
                }
            })
        };
        assert_eq!(
            transcribe_again(&shown("failed", None)).as_deref(),
            Some(
                "Not transcribed: `utter meeting transcribe 2026-10-19T05-55-41Z-20B8` \
                 transcribes it again."
            )
        );
        assert_eq!(
            transcribe_again(&shown(
                "done",
                Some(utter_core::meetings::record::SUMMARY_CUT_SHORT)
            ))
            .as_deref(),
            Some(
                "Its summary was not written: `utter meeting transcribe \
                 2026-10-19T05-55-41Z-20B8` writes it again."
            )
        );
        assert_eq!(transcribe_again(&shown("done", None)), None);
    }
}
