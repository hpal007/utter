//! `utter mcp`: an MCP server (JSON-RPC over stdin and stdout) for an AI agent on this computer.
//! Each tool sends a request the `utter` commands already send over the app's socket; nothing
//! here reads Utter's stores directly or uses the network. `--writes` adds tools that add or
//! change things; none deletes.

use crate::{App, Exit};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::time::Duration;
use utter_common::protocol::Command;

/// The MCP versions this server speaks, newest last; a client asking for another gets the newest.
const PROTOCOL_VERSIONS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

/// JSON-RPC error codes.
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// How many dictations or meetings a list returns when the agent gives no `limit`.
const DEFAULT_LIMIT: u64 = 20;

/// Transcript lines per `get_meeting` page, so one page fits a client's tool-output limit
/// (Claude Code's default is 25,000 tokens).
const TRANSCRIPT_LINES: usize = 300;

/// The heading of the write-up's last section, the transcript.
const TRANSCRIPT_HEADING: &str = "## Transcript\n";

/// The `instructions` sent to the agent when it connects.
const INSTRUCTIONS: &str = "Utter is a dictation and meeting app running on this computer. \
These tools read its meetings (title, summary, action items, speakers, transcript, notes), the \
calendar's next meetings and the words it has learned. Everything stays on this computer.";

/// Appended to [`INSTRUCTIONS`] when the write tools are on.
const WRITE_INSTRUCTIONS: &str = " The write tools add a word, a note, a speaker's name, start \
or stop a recording, or write a meeting up again; none deletes anything. Say what you will \
change before you change it.";

/// How long `rewrite_meeting` waits for a refusal before saying the run has started: a refusal
/// comes at once, while the run takes minutes.
const STARTED_WAIT: Duration = Duration::from_secs(5);

/// `rewrite_meeting`'s reply while the run is under way.
const REWRITING: &str = "Utter is transcribing and writing the meeting up again; it takes a \
few minutes for a long call. meeting_status and get_meeting show when it is done.";

/// Set in the `utter mcp` an older one re-executes after the app was updated under it
/// ([`restart`]): the protocol the older one spoke, so a file still holding it is not run again.
const RESTARTED_FROM: &str = "UTTER_MCP_RESTARTED_FROM";

/// Set with [`RESTARTED_FROM`]: the input the older one had read and not answered, the call
/// the app refused first.
const REPLAY: &str = "UTTER_MCP_REPLAY";

/// Which optional tools are offered. Meetings and words are always; dictations only with
/// `--dictations`, since they hold whatever was typed anywhere; write tools only with `--writes`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tools {
    pub(crate) dictations: bool,
    pub(crate) writes: bool,
}

/// Serves MCP on stdin and stdout until stdin ends.
pub(crate) fn serve(app: &App, tools: Tools) -> Exit {
    // Naming a speaker rewrites the summary, so wait for it; a full rewrite is left to run.
    let mut ask = |command: Command| match command {
        Command::MeetingName { .. } => app
            .ask_on_screen_within(command, crate::data_commands::REDO_WAIT)
            .map(Option::unwrap_or_default),
        Command::MeetingAsk { .. } => app
            .ask_on_screen_within(command, crate::data_commands::ASK_WAIT)
            .map(Option::unwrap_or_default),
        Command::MeetingTranscribe { .. } => app
            .ask_started(command, STARTED_WAIT)
            .map(|done| done.unwrap_or_else(|| Value::String(REWRITING.to_owned()))),
        command => app.ask_on_screen(command).map(Option::unwrap_or_default),
    };
    let mut input = Input::new();
    let mut stdout = std::io::stdout().lock();
    if let Some(replay) = std::env::var_os(REPLAY) {
        input.waiting = replay.into_encoded_bytes();
        // The tools may differ in this version, so the client asks for them again.
        let changed = json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" });
        if writeln!(stdout, "{changed}")
            .and_then(|()| stdout.flush())
            .is_err()
        {
            return Exit::Done;
        }
    }
    while let Some(line) = input.line() {
        if line.trim().is_empty() {
            continue;
        }
        app.app_is_newer.set(false);
        let reply = answer(&line, tools, &mut ask);
        if app.app_is_newer.get() && may_restart() {
            let error = restart(&app.exe, &line, &input.waiting);
            eprintln!("utter mcp: could not run the updated utter: {error}");
        }
        if let Some(reply) = reply
            && writeln!(stdout, "{reply}")
                .and_then(|()| stdout.flush())
                .is_err()
        {
            break;
        }
    }
    Exit::Done
}

/// The client's messages, a line each, read with a buffer of this server's own, so what was
/// read and not yet answered can be handed to the `utter` it re-executes ([`restart`]).
struct Input {
    source: Box<dyn Read>,
    /// Read, not yet given as a line.
    waiting: Vec<u8>,
}

impl std::fmt::Debug for Input {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Input")
            .field("waiting", &self.waiting.len())
            .finish_non_exhaustive()
    }
}

impl Input {
    /// Stdin, read through a copy of its descriptor where one can be made, since Rust's own
    /// stdin reads ahead into a buffer a re-executed `utter` would not get.
    fn new() -> Self {
        #[cfg(unix)]
        let source: Box<dyn Read> = {
            use std::os::fd::AsFd;
            match std::io::stdin().as_fd().try_clone_to_owned() {
                Ok(fd) => Box::new(std::fs::File::from(fd)),
                Err(_) => Box::new(std::io::stdin()),
            }
        };
        #[cfg(not(unix))]
        let source: Box<dyn Read> = Box::new(std::io::stdin());
        Self {
            source,
            waiting: Vec::new(),
        }
    }

    /// The next line, without its line end; `None` once the input ends or fails.
    fn line(&mut self) -> Option<String> {
        loop {
            if let Some(end) = self.waiting.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.waiting.drain(..=end).collect();
                return Some(String::from_utf8_lossy(&line).trim_end().to_owned());
            }
            let mut chunk = [0u8; 16 * 1024];
            match self.source.read(&mut chunk) {
                // A signal arrived while waiting: the input is still open.
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Ok(0) | Err(_) if self.waiting.is_empty() => return None,
                Ok(0) | Err(_) => {
                    let line = std::mem::take(&mut self.waiting);
                    return Some(String::from_utf8_lossy(&line).trim_end().to_owned());
                }
                Ok(read) => self.waiting.extend_from_slice(&chunk[..read]),
            }
        }
    }
}

/// Whether this `utter mcp` may re-execute itself: not when it is itself the re-executed one
/// and still speaks the protocol of the one before, so the file was not updated.
fn may_restart() -> bool {
    std::env::var(RESTARTED_FROM).ok() != Some(utter_common::protocol::VERSION.to_string())
}

/// Replaces this process with the `utter` at `exe`, the app updated since this one started,
/// on the same stdin and stdout and with the same arguments; `line` and then `waiting` are its
/// first input, so the refused call is asked again. Returns only when that fails.
#[cfg(unix)]
fn restart(exe: &std::path::Path, line: &str, waiting: &[u8]) -> std::io::Error {
    use std::os::unix::process::CommandExt;
    eprintln!("utter mcp: the app was updated; running {}", exe.display());
    let mut replay = format!("{line}\n");
    replay.push_str(&String::from_utf8_lossy(waiting));
    std::process::Command::new(exe)
        .args(std::env::args_os().skip(1))
        .env(RESTARTED_FROM, utter_common::protocol::VERSION.to_string())
        .env(REPLAY, replay)
        .exec()
}

/// The refusal goes to the client. Windows has no `exec`, and a running `utter.exe` cannot be
/// written over, so the installer cannot have put a newer one where this one runs from: what
/// is there is this same file. A child started on the same stdin and stdout would also keep
/// this process, and so its file, open until the client ends it, through the next update too.
#[cfg(not(unix))]
fn restart(_exe: &std::path::Path, _line: &str, _waiting: &[u8]) -> std::io::Error {
    std::io::Error::other("an updated utter cannot take over here")
}

/// The reply to one JSON-RPC message from the client; `None` for a notification or a response.
pub(crate) fn answer(
    line: &str,
    tools: Tools,
    ask: &mut dyn FnMut(Command) -> Result<Value, String>,
) -> Option<Value> {
    let message: Value = match serde_json::from_str(line) {
        Ok(message) => message,
        Err(e) => return Some(error(&Value::Null, PARSE_ERROR, &e.to_string())),
    };
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        // A reply to a request of ours (this server sends none), or not a request at all.
        return message
            .get("id")
            .is_none()
            .then(|| error(&Value::Null, INVALID_REQUEST, "not a JSON-RPC request"));
    };
    let id = message.get("id")?.clone();
    let params = message.get("params").cloned().unwrap_or_default();
    let result = match method {
        "initialize" => Ok(initialize(&params, tools)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": list(tools) })),
        "tools/call" => call(&params, tools, ask),
        _ => Err((METHOD_NOT_FOUND, format!("no method {method}"))),
    };
    Some(match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, why)) => error(&id, code, &why),
    })
}

/// A JSON-RPC error reply.
fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// The `initialize` result: the client's protocol version if this server speaks it, else the newest.
fn initialize(params: &Value, tools: Tools) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = asked
        .filter(|asked| PROTOCOL_VERSIONS.contains(asked))
        .unwrap_or(PROTOCOL_VERSIONS[PROTOCOL_VERSIONS.len() - 1]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": { "listChanged": true } },
        "serverInfo": { "name": "utter", "version": utter_common::version::VERSION },
        "instructions": if tools.writes {
            format!("{INSTRUCTIONS}{WRITE_INSTRUCTIONS}")
        } else {
            INSTRUCTIONS.to_owned()
        },
    })
}

/// A read-only tool's listing: name, description and arguments as JSON Schema.
fn read_tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required },
        "annotations": { "readOnlyHint": true, "openWorldHint": false },
    })
}

/// A tool that changes what Utter holds or does, never by deleting; `idempotent` when calling it
/// twice changes nothing more.
fn write_tool(
    name: &str,
    description: &str,
    properties: Value,
    required: &[&str],
    idempotent: bool,
) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required },
        "annotations": {
            "readOnlyHint": false,
            "destructiveHint": false,
            "idempotentHint": idempotent,
            "openWorldHint": false,
        },
    })
}

/// The `tools/list` result for the tools turned on.
fn list(tools: Tools) -> Vec<Value> {
    let limit = json!({ "type": "integer", "minimum": 1, "description": "How many, newest first (20 when not given)." });
    let mut list = vec![
        read_tool(
            "list_meetings",
            "The meetings Utter recorded, newest first: id, title, status, when and how long, \
             `gist`, what the meeting was about in a few words, for a summarized one, \
             `actionItems`, how many of your tasks in it are not ticked yet, and `folder`, \
             the name of the folder it is filed in, for a meeting in one.",
            json!({ "limit": limit }),
            &[],
        ),
        read_tool(
            "get_meeting",
            "One meeting written up as Markdown: title, summary, action items by owner (yours \
             each a box, `[x]` when ticked, others' plain bullets, and `(due Fri 6 Nov)` when \
             someone said a day), speakers and notes, with how long its transcript is. With \
             `transcript`, its transcript instead, 300 lines at a time from `from_line`. The \
             newest when no id is given.",
            json!({
                "id": { "type": "string", "description": "The meeting's id, or the start of it." },
                "transcript": { "type": "boolean", "description": "Give the transcript's lines instead of the write-up." },
                "from_line": { "type": "integer", "minimum": 1, "description": "The first transcript line to give (1 when not given)." },
            }),
            &[],
        ),
        read_tool(
            "meeting_status",
            "Whether a meeting is recording now, and how the last one went.",
            json!({}),
            &[],
        ),
        read_tool(
            "ask_meeting",
            "Ask about the meeting recording now, such as \"what number did they just say?\" \
             or \"catch me up on the last 10 minutes\". Answered from what has been said so far \
             by the model chosen for meeting summaries (on this computer, or a cloud one when \
             chosen), naming the times it used. Only while a meeting records; nothing is saved.",
            json!({ "question": { "type": "string", "description": "The question." } }),
            &["question"],
        ),
        read_tool(
            "upcoming_meetings",
            "The next meetings in this computer's calendar, with the notes kept for them.",
            json!({}),
            &[],
        ),
        read_tool(
            "list_words",
            "The words Utter writes in a set way (names, terms) and its snippets.",
            json!({ "query": { "type": "string", "description": "Only those containing this." } }),
            &[],
        ),
        read_tool(
            "get_note",
            "A day's note, as written in Utter's note pop-up (⌥S): one plain-text note a day.",
            json!({ "date": { "type": "string", "description": "The day: today, yesterday or YYYY-MM-DD (today when not given)." } }),
            &[],
        ),
    ];
    if tools.writes {
        let meeting = json!({ "type": "string", "description": "The meeting's id, or the start of it; the newest when not given." });
        list.extend([
            write_tool(
                "add_word",
                "Add a word to Words (a name, a term), so dictation and meetings write it this \
                 way; with write_as, the word heard is written as that instead.",
                json!({
                    "word": { "type": "string", "description": "The word as it is heard and written." },
                    "write_as": { "type": "string", "description": "What to write in its place, when not the word itself." },
                }),
                &["word"],
                true,
            ),
            write_tool(
                "add_meeting_note",
                "Add a line to a meeting's notes. With no id, the meeting recording now, or \
                 else the notes kept for the next meeting. With an id, a meeting recording or \
                 still being written up; one already written up takes no more notes.",
                json!({
                    "text": { "type": "string", "description": "The note." },
                    "id": { "type": "string", "description": "The meeting's id, or the start of it." },
                }),
                &["text"],
                false,
            ),
            write_tool(
                "add_note",
                "Add a line at the end of a day's note (today when no day is given). It only \
                 adds; it never changes or deletes what is written.",
                json!({
                    "text": { "type": "string", "description": "The line to add." },
                    "date": { "type": "string", "description": "The day: today, yesterday or YYYY-MM-DD." },
                }),
                &["text"],
                false,
            ),
            write_tool(
                "name_speaker",
                "Name a speaker in a meeting by their number in its write-up (Speaker 2), so the \
                 write-up and its summary use the name. An empty name takes the name off.",
                json!({
                    "speaker": { "type": "integer", "minimum": 1, "description": "The speaker's number." },
                    "name": { "type": "string", "description": "Their name." },
                    "id": meeting,
                }),
                &["speaker", "name"],
                true,
            ),
            write_tool(
                "start_meeting",
                "Start recording a meeting: the microphone and the call's sound, shown on the \
                 screen as any recording is.",
                json!({}),
                &[],
                false,
            ),
            write_tool(
                "stop_meeting",
                "Stop the meeting recording now; Utter then transcribes it and writes it up.",
                json!({}),
                &[],
                true,
            ),
            write_tool(
                "rewrite_meeting",
                "Transcribe a meeting again and write it up again (speakers, summary, action \
                 items), in the background; get_meeting shows the new write-up when it is done.",
                json!({ "id": meeting }),
                &[],
                false,
            ),
        ]);
    }
    if tools.dictations {
        list.extend([
            read_tool(
                "search_dictations",
                "Dictations, newest first, as they were typed into apps: id, when, the app, the \
                 words. With no query, the latest.",
                json!({
                    "query": { "type": "string", "description": "Words the dictation contains." },
                    "limit": limit,
                }),
                &[],
            ),
            read_tool(
                "get_dictation",
                "One dictation: the words heard, as cleaned, and as typed into the app.",
                json!({ "id": { "type": "string", "description": "The dictation's id, or the start of it." } }),
                &["id"],
            ),
        ]);
    }
    list
}

/// Runs one `tools/call`. A failure from Utter (or Utter not running) is returned as the tool's
/// result with `isError`, so the agent reads it; only an unknown tool is a JSON-RPC error.
fn call(
    params: &Value,
    tools: Tools,
    ask: &mut dyn FnMut(Command) -> Result<Value, String>,
) -> Result<Value, (i64, String)> {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let arguments = params.get("arguments").cloned().unwrap_or_default();
    let text = |key: &str| {
        arguments
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_LIMIT);
    let answered = match name {
        "list_meetings" => ask(Command::MeetingList).map(|rows| newest(rows, limit)),
        "get_meeting" => {
            let part = match arguments.get("transcript").and_then(Value::as_bool) {
                Some(true) => Part::Transcript {
                    from: arguments
                        .get("from_line")
                        .and_then(Value::as_u64)
                        .and_then(|n| usize::try_from(n).ok())
                        .unwrap_or(1)
                        .max(1),
                },
                _ => Part::WriteUp,
            };
            ask(Command::MeetingWriteup { id: text("id") }).map(|w| meeting_text(w, part))
        }
        "meeting_status" => ask(Command::MeetingStatus),
        "ask_meeting" => match text("question") {
            Some(question) => ask(Command::MeetingAsk { question }),
            None => Err("ask_meeting needs the question.".to_owned()),
        },
        "upcoming_meetings" => ask(Command::CalendarNext),
        "list_words" => ask(Command::WordsList {
            query: text("query").unwrap_or_default(),
        }),
        "get_note" => ask(Command::NoteGet { date: text("date") }),
        "add_note" if tools.writes => match text("text") {
            Some(line) => ask(Command::NoteAdd {
                text: line,
                date: text("date"),
            })
            .map(|_| Value::String("Added to the note.".to_owned())),
            None => Err("add_note needs the line to add.".to_owned()),
        },
        "search_dictations" if tools.dictations => ask(Command::HistoryList {
            query: text("query").unwrap_or_default(),
            limit: Some(u32::try_from(limit).unwrap_or(u32::MAX)),
        })
        .map(dictation_rows),
        // An argument the tool cannot use is the tool's answer, so the agent can correct it.
        "get_dictation" if tools.dictations => match text("id") {
            Some(id) => ask(Command::HistoryShow { id }).map(dictation_detail),
            None => Err("get_dictation needs the dictation's id.".to_owned()),
        },
        "add_word" if tools.writes => match text("word") {
            Some(word) => {
                let write = text("write_as").unwrap_or_default();
                let said = if write.is_empty() {
                    format!("\"{word}\" is in Words.")
                } else {
                    format!("\"{word}\" is written as \"{write}\".")
                };
                ask(Command::WordsAdd {
                    word,
                    write,
                    was: None,
                })
                .map(|_| Value::String(said))
            }
            None => Err("add_word needs the word.".to_owned()),
        },
        "add_meeting_note" if tools.writes => match (text("text"), text("id")) {
            (None, _) => Err("add_meeting_note needs the note's text.".to_owned()),
            (Some(text), None) => ask(Command::MeetingNote { text, event: None })
                .map(|_| Value::String("Noted.".to_owned())),
            (Some(text), Some(id)) => ask(Command::MeetingNoteFor { id, text })
                .map(|_| Value::String("Noted.".to_owned())),
        },
        "name_speaker" if tools.writes => {
            let speaker = arguments
                .get("speaker")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .filter(|&n| n > 0);
            let name = arguments
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .map(str::to_owned);
            match (speaker, name) {
                (Some(label), Some(name)) => ask(Command::MeetingName {
                    id: text("id"),
                    label,
                    name: name.clone(),
                })
                .map(|_| {
                    Value::String(if name.is_empty() {
                        format!("Speaker {label} is no longer named.")
                    } else {
                        format!("Speaker {label} is {name}; the write-up and summary say so.")
                    })
                }),
                _ => Err(
                    "name_speaker needs the speaker's number (1 or more) and a name.".to_owned(),
                ),
            }
        }
        "start_meeting" if tools.writes => ask(Command::MeetingStart {
            follows: false,
            title: None,
        }),
        "stop_meeting" if tools.writes => ask(Command::MeetingStop),
        "rewrite_meeting" if tools.writes => {
            ask(Command::MeetingTranscribe { id: text("id") }).map(|done| match done {
                // Done within the wait: a meeting too short to take long.
                Value::Object(_) => Value::String(format!(
                    "Meeting {} is written up again; get_meeting shows it.",
                    done.get("id").and_then(Value::as_str).unwrap_or_default()
                )),
                said => said,
            })
        }
        _ => return Err((INVALID_PARAMS, format!("Unknown tool: {name}"))),
    };
    Ok(match answered {
        Ok(Value::String(text)) => content(text, false),
        Ok(value) => content(
            serde_json::to_string_pretty(&value).unwrap_or_default(),
            false,
        ),
        Err(why) => content(why, true),
    })
}

/// A tool result holding one text block.
fn content(text: String, is_error: bool) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

/// The first `limit` rows of a newest-first list.
fn newest(rows: Value, limit: u64) -> Value {
    match rows {
        Value::Array(rows) => Value::Array(
            rows.into_iter()
                .take(usize::try_from(limit).unwrap_or(usize::MAX))
                .map(with_folder_name)
                .collect(),
        ),
        other => other,
    }
}

/// A meeting row with `folder` as its folder's name, and no `folder` when it is in none; the
/// folder's id is the app's own.
fn with_folder_name(mut row: Value) -> Value {
    if let Some(fields) = row.as_object_mut() {
        let name = fields.remove("folderName");
        fields.remove("folder");
        if let Some(name) = name.filter(Value::is_string) {
            fields.insert("folder".into(), name);
        }
    }
    row
}

/// Which part of a meeting `get_meeting` gives.
#[derive(Debug, Clone, Copy)]
enum Part {
    /// Everything above the transcript, and how many lines the transcript has.
    WriteUp,
    /// [`TRANSCRIPT_LINES`] of the transcript's lines, from this one (1 is the first).
    Transcript { from: usize },
}

/// A meeting's write-up as Markdown, headed by its id and status: the part above the transcript
/// with the transcript's line count, or one page of transcript lines.
fn meeting_text(writeup: Value, part: Part) -> Value {
    let field = |key: &str| writeup.get(key).and_then(Value::as_str).unwrap_or("");
    let id = field("id");
    let mut text = format!("Meeting {id} ({})\n", field("status"));
    for key in ["writing", "failure", "summaryFailure"] {
        if !field(key).is_empty() {
            text.push_str(&format!("{key}: {}\n", field(key)));
        }
    }
    text.push('\n');
    let markdown = field("markdown");
    let (above, transcript) = match markdown.find(TRANSCRIPT_HEADING) {
        Some(at) => (&markdown[..at], &markdown[at + TRANSCRIPT_HEADING.len()..]),
        None => (markdown, ""),
    };
    let lines: Vec<&str> = transcript
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    match part {
        Part::WriteUp => {
            text.push_str(above.trim_end());
            text.push_str(&format!(
                "\n\n{TRANSCRIPT_HEADING}\n{} lines; get_meeting with transcript true and id {id} gives them.\n",
                lines.len()
            ));
        }
        Part::Transcript { from } if from > lines.len() => {
            text.push_str(&format!(
                "{TRANSCRIPT_HEADING}\nThe transcript has {} lines; there is no line {from}.\n",
                lines.len()
            ));
        }
        Part::Transcript { from } => {
            let shown: Vec<&str> = lines
                .iter()
                .skip(from - 1)
                .take(TRANSCRIPT_LINES)
                .copied()
                .collect();
            let last = from - 1 + shown.len();
            text.push_str(&format!(
                "{TRANSCRIPT_HEADING}\nLines {from} to {last} of {}.\n\n",
                lines.len()
            ));
            text.push_str(&shown.join("\n"));
            text.push('\n');
            if last < lines.len() {
                text.push_str(&format!("\nMore: from_line {}.\n", last + 1));
            }
        }
    }
    Value::String(text)
}

/// History rows trimmed to what the agent needs: id, when, app, the words typed, and any failure.
/// Timings and the text selected while dictating are left out.
fn dictation_rows(rows: Value) -> Value {
    match rows {
        Value::Array(rows) => Value::Array(
            rows.iter()
                .map(|row| {
                    let mut kept = json!({
                        "id": row["id"], "recorded": row["recorded"],
                        "app": row["app"], "text": row["text"],
                    });
                    if !row["failure"].is_null() {
                        kept["failure"] = row["failure"].clone();
                    }
                    kept
                })
                .collect(),
        ),
        other => other,
    }
}

/// A dictation trimmed to what the agent needs: its words at each step, when, and in which app.
/// The recording's path and timings are left out.
fn dictation_detail(shown: Value) -> Value {
    let entry = &shown["entry"];
    let mut kept = json!({
        "id": entry["id"],
        "recorded": entry["recorded"],
        "app": entry["app"],
        "heard": shown["heard"],
        "cleaned": shown["cleaned"],
        "typed": entry["text"],
    });
    for (key, value) in [
        ("corrected", &shown["corrected"]),
        ("failure", &entry["failure"]),
    ] {
        if !value.is_null() {
            kept[key] = value.clone();
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    // Lines as the client sends them, the last without a line end; what was read past a line
    // waits, for a re-executed utter.
    #[test]
    fn the_input_is_read_a_line_at_a_time() {
        let mut input = Input {
            source: Box::new(std::io::Cursor::new(b"one\r\ntwo\nthree".to_vec())),
            waiting: Vec::new(),
        };
        assert_eq!(input.line().as_deref(), Some("one"));
        assert_eq!(input.waiting, b"two\nthree");
        assert_eq!(input.line().as_deref(), Some("two"));
        assert_eq!(input.line().as_deref(), Some("three"));
        assert_eq!(input.line(), None);
    }

    const MEETINGS: Tools = Tools {
        dictations: false,
        writes: false,
    };
    const READS: Tools = Tools {
        dictations: true,
        writes: false,
    };
    const ALL: Tools = Tools {
        dictations: true,
        writes: true,
    };

    /// The reply to `line`, the app answering each command with `app`, which also records them.
    fn exchange(
        line: &str,
        tools: Tools,
        app: impl Fn(&Command) -> Result<Value, String>,
    ) -> (Option<Value>, Vec<Command>) {
        let mut asked = Vec::new();
        let mut ask = |command: Command| {
            let answer = app(&command);
            asked.push(command);
            answer
        };
        (answer(line, tools, &mut ask), asked)
    }

    fn never(command: &Command) -> Result<Value, String> {
        panic!("the app was asked {command:?}")
    }

    fn call_line(name: &str, arguments: Value) -> String {
        json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                "params": { "name": name, "arguments": arguments } })
        .to_string()
    }

    fn tool_names(tools: Tools) -> Vec<String> {
        let (reply, _) = exchange(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
            tools,
            never,
        );
        reply.expect("a reply")["result"]["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .map(|t| t["name"].as_str().expect("name").to_owned())
            .collect()
    }

    #[test]
    fn initialize_agrees_on_a_version_it_speaks() {
        let line = |v: &str| {
            json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize",
                    "params": { "protocolVersion": v, "capabilities": {},
                                "clientInfo": { "name": "test", "version": "1" } } })
            .to_string()
        };
        let (reply, _) = exchange(&line("2025-06-18"), MEETINGS, never);
        let result = &reply.expect("a reply")["result"];
        assert_eq!(result["protocolVersion"], "2025-06-18");
        assert_eq!(result["serverInfo"]["name"], "utter");
        assert!(result["capabilities"]["tools"].is_object());

        let (reply, _) = exchange(&line("1999-01-01"), MEETINGS, never);
        assert_eq!(
            reply.expect("a reply")["result"]["protocolVersion"],
            "2025-11-25"
        );
    }

    #[test]
    fn notifications_get_no_reply_and_unknown_methods_an_error() {
        let (reply, _) = exchange(
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            MEETINGS,
            never,
        );
        assert_eq!(reply, None);
        let (reply, _) = exchange(
            r#"{"jsonrpc":"2.0","id":"a","method":"resources/list"}"#,
            MEETINGS,
            never,
        );
        let reply = reply.expect("a reply");
        assert_eq!(reply["id"], "a");
        assert_eq!(reply["error"]["code"], METHOD_NOT_FOUND);
        let (reply, _) = exchange("{not json", MEETINGS, never);
        assert_eq!(reply.expect("a reply")["error"]["code"], PARSE_ERROR);
    }

    #[test]
    fn dictations_are_offered_only_when_asked_for() {
        let names = tool_names(MEETINGS);
        assert!(names.contains(&"get_meeting".to_owned()));
        assert!(!names.iter().any(|n| n.contains("dictation")));
        let (reply, asked) = exchange(
            &call_line("search_dictations", json!({ "query": "x" })),
            MEETINGS,
            never,
        );
        assert_eq!(reply.expect("a reply")["error"]["code"], INVALID_PARAMS);
        assert!(asked.is_empty());

        let names = tool_names(ALL);
        assert!(names.contains(&"search_dictations".to_owned()));
        assert!(names.contains(&"get_dictation".to_owned()));
    }

    #[test]
    fn every_tool_is_marked_read_only() {
        let (reply, _) = exchange(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
            READS,
            never,
        );
        for tool in reply.expect("a reply")["result"]["tools"]
            .as_array()
            .expect("tools")
        {
            assert_eq!(tool["annotations"]["readOnlyHint"], true, "{tool}");
            assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        }
    }

    #[test]
    fn a_meeting_comes_back_as_its_markdown() {
        let (reply, asked) = exchange(
            &call_line("get_meeting", json!({ "id": " 3f2a " })),
            MEETINGS,
            |_| {
                Ok(json!({ "id": "3f2a91", "status": "done",
                    "markdown": "# Planning\n\n- Ship Friday\n\n## Transcript\n\n[00:00] **You:** Hi.\n\n[00:02] **Asha:** Hello.\n" }))
            },
        );
        assert_eq!(
            asked,
            vec![Command::MeetingWriteup {
                id: Some("3f2a".into())
            }]
        );
        let result = &reply.expect("a reply")["result"];
        assert_eq!(result["isError"], false);
        assert_eq!(
            result["content"][0]["text"],
            "Meeting 3f2a91 (done)\n\n# Planning\n\n- Ship Friday\n\n## Transcript\n\n\
             2 lines; get_meeting with transcript true and id 3f2a91 gives them.\n"
        );
    }

    #[test]
    fn a_long_transcript_comes_in_pages() {
        let turns: String = (0..450)
            .map(|n| format!("[00:{n:02}] **You:** line {n}\n\n"))
            .collect();
        let markdown = format!("# Call\n\n## Transcript\n\n{turns}");
        let page = |arguments: Value| {
            let (reply, _) = exchange(&call_line("get_meeting", arguments), MEETINGS, |_| {
                Ok(json!({ "id": "c1", "status": "done", "markdown": markdown }))
            });
            reply.expect("a reply")["result"]["content"][0]["text"]
                .as_str()
                .expect("text")
                .to_owned()
        };
        let first = page(json!({ "transcript": true }));
        assert!(first.contains("Lines 1 to 300 of 450."), "{first}");
        assert!(first.contains("line 299\n") && !first.contains("line 300\n"));
        assert!(first.ends_with("More: from_line 301.\n"));
        let second = page(json!({ "transcript": true, "from_line": 301 }));
        assert!(second.contains("Lines 301 to 450 of 450."), "{second}");
        assert!(!second.contains("More:"));
        assert!(!page(json!({})).contains("line 0"));
        let past = page(json!({ "transcript": true, "from_line": 451 }));
        assert!(
            past.contains("The transcript has 450 lines; there is no line 451."),
            "{past}"
        );
    }

    #[test]
    fn the_newest_meeting_when_no_id_is_given() {
        let (_, asked) = exchange(&call_line("get_meeting", json!({})), MEETINGS, |_| {
            Ok(json!({}))
        });
        assert_eq!(asked, vec![Command::MeetingWriteup { id: None }]);
    }

    #[test]
    fn lists_are_cut_to_the_limit() {
        let rows = || Ok(json!([{ "id": "a" }, { "id": "b" }, { "id": "c" }]));
        let (reply, _) = exchange(
            &call_line("list_meetings", json!({ "limit": 2 })),
            MEETINGS,
            |_| rows(),
        );
        let text = reply.expect("a reply")["result"]["content"][0]["text"]
            .as_str()
            .expect("text")
            .to_owned();
        let listed: Value = serde_json::from_str(&text).expect("JSON");
        assert_eq!(listed, json!([{ "id": "a" }, { "id": "b" }]));

        let (reply, asked) = exchange(
            &call_line(
                "search_dictations",
                json!({ "query": "invoice", "limit": 5 }),
            ),
            ALL,
            |_| {
                Ok(
                    json!([{ "id": "d1", "recorded": "2026-11-03 10:08", "app": "Mail",
                            "text": "Invoice sent.", "failure": null, "selected": "secret",
                            "stages": [{ "ms": 120 }] }]),
                )
            },
        );
        let text = reply.expect("a reply")["result"]["content"][0]["text"]
            .as_str()
            .expect("text")
            .to_owned();
        let rows: Value = serde_json::from_str(&text).expect("JSON");
        assert_eq!(
            rows,
            json!([{ "id": "d1", "recorded": "2026-11-03 10:08", "app": "Mail", "text": "Invoice sent." }])
        );
        assert_eq!(
            asked,
            vec![Command::HistoryList {
                query: "invoice".into(),
                limit: Some(5)
            }]
        );
    }

    #[test]
    fn a_dictation_leaves_out_its_recording() {
        let (reply, _) = exchange(
            &call_line("get_dictation", json!({ "id": "ab12" })),
            ALL,
            |_| {
                Ok(json!({
                    "entry": { "id": "ab12cd", "recorded": "today 09:14", "app": "Mail",
                               "text": "Thanks, see you Friday.", "stages": [] },
                    "heard": "thanks see you friday",
                    "cleaned": "Thanks, see you Friday.",
                    "recording": "/Users/me/audio/ab12cd.wav",
                }))
            },
        );
        let text = reply.expect("a reply")["result"]["content"][0]["text"]
            .as_str()
            .expect("text")
            .to_owned();
        let shown: Value = serde_json::from_str(&text).expect("JSON");
        assert_eq!(shown["typed"], "Thanks, see you Friday.");
        assert_eq!(shown["app"], "Mail");
        assert!(shown.get("recording").is_none());
        assert!(shown.get("corrected").is_none());

        let (reply, _) = exchange(&call_line("get_dictation", json!({})), ALL, never);
        assert_eq!(reply.expect("a reply")["result"]["isError"], true);
    }

    #[test]
    fn utter_not_running_is_the_tools_answer() {
        let (reply, _) = exchange(&call_line("meeting_status", json!({})), MEETINGS, |_| {
            Err("Utter is not running; `utter start` starts it.".into())
        });
        let result = &reply.expect("a reply")["result"];
        assert_eq!(result["isError"], true);
        assert_eq!(
            result["content"][0]["text"],
            "Utter is not running; `utter start` starts it."
        );
    }

    const WRITES: [&str; 7] = [
        "add_word",
        "add_meeting_note",
        "add_note",
        "name_speaker",
        "start_meeting",
        "stop_meeting",
        "rewrite_meeting",
    ];

    #[test]
    fn the_write_tools_are_offered_only_when_asked_for_and_none_deletes() {
        let names = tool_names(READS);
        assert!(WRITES.iter().all(|w| !names.contains(&(*w).to_owned())));
        let (reply, asked) = exchange(&call_line("stop_meeting", json!({})), READS, never);
        assert_eq!(reply.expect("a reply")["error"]["code"], INVALID_PARAMS);
        assert!(asked.is_empty());

        let (reply, _) = exchange(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
            ALL,
            never,
        );
        let listed = reply.expect("a reply")["result"]["tools"].clone();
        for name in WRITES {
            let tool = listed
                .as_array()
                .expect("tools")
                .iter()
                .find(|t| t["name"] == name)
                .unwrap_or_else(|| panic!("{name} listed"));
            assert_eq!(tool["annotations"]["readOnlyHint"], false, "{tool}");
            assert_eq!(tool["annotations"]["destructiveHint"], false, "{tool}");
        }
    }

    #[test]
    fn each_write_tool_asks_what_utter_does_for_it() {
        let asks = |name: &str, arguments: Value| {
            let (reply, asked) = exchange(&call_line(name, arguments), ALL, |_| Ok(json!({})));
            let result = reply.expect("a reply")["result"].clone();
            assert_eq!(result["isError"], false, "{name}: {result}");
            asked
        };
        assert_eq!(
            asks("add_word", json!({ "word": "Velmora", "write_as": "" })),
            vec![Command::WordsAdd {
                word: "Velmora".into(),
                write: String::new(),
                was: None
            }]
        );
        assert_eq!(
            asks("add_meeting_note", json!({ "text": "ask about pricing" })),
            vec![Command::MeetingNote {
                text: "ask about pricing".into(),
                event: None
            }]
        );
        assert_eq!(
            asks("add_meeting_note", json!({ "text": "sent", "id": "3f2a" })),
            vec![Command::MeetingNoteFor {
                id: "3f2a".into(),
                text: "sent".into()
            }]
        );
        assert_eq!(
            asks(
                "ask_meeting",
                json!({ "question": " what is the budget? " })
            ),
            vec![Command::MeetingAsk {
                question: "what is the budget?".into()
            }]
        );
        assert_eq!(
            asks("name_speaker", json!({ "speaker": 2, "name": "Asha" })),
            vec![Command::MeetingName {
                id: None,
                label: 2,
                name: "Asha".into()
            }]
        );
        assert_eq!(
            asks("start_meeting", json!({})),
            vec![Command::MeetingStart {
                follows: false,
                title: None,
            }]
        );
        assert_eq!(asks("stop_meeting", json!({})), vec![Command::MeetingStop]);
        assert_eq!(
            asks("rewrite_meeting", json!({ "id": "3f2a" })),
            vec![Command::MeetingTranscribe {
                id: Some("3f2a".into())
            }]
        );
    }

    #[test]
    fn a_write_tool_missing_what_it_needs_says_so_and_asks_nothing() {
        for (name, arguments) in [
            ("add_word", json!({ "word": "  " })),
            ("add_meeting_note", json!({})),
            ("name_speaker", json!({ "speaker": 0, "name": "Asha" })),
            ("name_speaker", json!({ "speaker": 2 })),
        ] {
            let (reply, asked) = exchange(&call_line(name, arguments), ALL, never);
            assert_eq!(reply.expect("a reply")["result"]["isError"], true, "{name}");
            assert!(asked.is_empty(), "{name}");
        }
    }

    #[test]
    fn a_rewrite_still_running_says_it_has_started() {
        let (reply, _) = exchange(&call_line("rewrite_meeting", json!({})), ALL, |_| {
            Ok(Value::String(REWRITING.to_owned()))
        });
        assert_eq!(
            reply.expect("a reply")["result"]["content"][0]["text"],
            REWRITING
        );
        let (reply, _) = exchange(&call_line("rewrite_meeting", json!({})), ALL, |_| {
            Ok(json!({ "id": "c1", "markdown": "# Call" }))
        });
        assert_eq!(
            reply.expect("a reply")["result"]["content"][0]["text"],
            "Meeting c1 is written up again; get_meeting shows it."
        );
    }
}
