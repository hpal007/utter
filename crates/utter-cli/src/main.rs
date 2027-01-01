//! `utter`: the command line that starts, stops and sets up a running Utter over its socket.
//! It reads plain files itself and asks the app for everything else (reference/guides/cli.md).

// A command-line program's output is its job.
#![allow(clippy::print_stdout)]
#![forbid(unsafe_code)]

mod colours;
mod data_commands;
mod mcp;
mod plain_output;
mod setup;

use clap::{CommandFactory, Parser, Subcommand};
use serde_json::Value;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};
use utter_common::paths::{self, Address};
use utter_common::protocol::{self, Command, ErrorKind, Reply, Status};
use utter_common::settings::file::{self as settings_file, SettingsFile};
use utter_common::settings::{SYSTEM_MICROPHONE, allowed};
use utter_common::socket::{self, CallError};

/// How long `start` and `stop` wait for Utter to answer, or to stop answering.
const WAIT: Duration = Duration::from_secs(15);

#[derive(Debug, Parser)]
#[command(
    name = "utter",
    version = utter_common::version::LINE,
    about = "Starts, stops and sets up Utter, the dictation app.",
    after_help = "Exit codes: 0 done, 1 failed, 2 wrong arguments, 3 Utter not running.",
    max_term_width = 100
)]
struct Cli {
    /// Print JSON, for scripts.
    #[arg(long, global = true)]
    json: bool,
    /// With none, Utter's window: Dictation, the meetings, Writing and Setup.
    #[command(subcommand)]
    command: Option<TopCommand>,
    /// With no command: the window's page to open on (`meetings` is the list of meetings;
    /// `words`, Writing's old name, still opens Writing; `onboarding` the first run's steps).
    #[arg(long, value_parser = ["dictation", "meeting", "meetings", "writing", "words", "setup", "onboarding"])]
    page: Option<String>,
}

#[derive(Debug, Subcommand)]
enum TopCommand {
    /// Start Utter if it is not running.
    Start,
    /// Quit Utter.
    Stop,
    /// Whether Utter is running, and what it uses.
    Status,
    /// Read and change settings.toml.
    #[command(subcommand)]
    Config(Config),
    /// List the key names shortcuts take on this computer, or name the keys you press.
    Keys {
        #[command(subcommand)]
        action: Option<Keys>,
    },
    /// List the microphones, for `utter config set microphone <id>`.
    Mics,
    /// List, download and delete models.
    #[command(subcommand)]
    Models(Models),
    /// Check permissions, the microphone, the model and cleanup; opens the settings page of a
    /// missing permission.
    Doctor {
        /// Only report; open no settings page and ask for no permission.
        #[arg(long)]
        no_open: bool,
    },
    /// Keep or delete a cloud provider's API key in the OS key store (through Utter).
    #[command(subcommand)]
    Key(Key),
    /// Start Utter when you log in, or not.
    #[command(subcommand)]
    Login(Login),
    /// Your dictations: list, search, show, play, copy, delete, export, retry, clean again.
    #[command(subcommand)]
    History(History),
    /// The dictionary and snippets.
    #[command(subcommand)]
    Words(Words),
    /// Record a meeting, and list the ones recorded.
    #[command(subcommand)]
    Meeting(Meeting),
    /// The day's note: print it (today, or the day named), add a line, or open the pop-up (⌥S).
    #[command(args_conflicts_with_subcommands = true)]
    Note {
        #[command(subcommand)]
        action: Option<Note>,
        /// The day: today, yesterday or YYYY-MM-DD.
        date: Option<String>,
    },
    /// Meeting folders: list, rename and delete them. `utter meeting file` files a meeting.
    Folders {
        #[command(subcommand)]
        action: Option<FoldersAction>,
    },
    /// Serve MCP on stdin and stdout, for an AI agent on this computer (Claude, Cursor,
    /// Hermes…): it reads meetings, the calendar's next ones and words.
    Mcp {
        /// Let it read dictations too: whatever was dictated into any app.
        #[arg(long)]
        dictations: bool,
        /// Let it add too: a word, a meeting note, a speaker's name, start or stop a recording,
        /// write a meeting up again; never delete.
        #[arg(long)]
        writes: bool,
    },
    /// With none, the debug window: the stats (words, dictations, pace, apps, latency per stage)
    /// over the log as it is written; with `--json` or no terminal, the stats. Or the log's end,
    /// and the overlay and its notices on demand, to look at them.
    Debug {
        #[command(subcommand)]
        page: Option<DebugPage>,
    },
}

#[derive(Debug, Subcommand)]
enum History {
    /// Open History in Utter's window; with `--json` or no terminal, list the newest.
    Browse {
        /// How many to list.
        #[arg(short = 'n', long, default_value_t = 200)]
        count: u32,
    },
    /// The newest dictations.
    List {
        /// How many.
        #[arg(short = 'n', long, default_value_t = 20)]
        count: u32,
    },
    /// The dictations whose words, app or engine match.
    Search {
        text: String,
        #[arg(short = 'n', long, default_value_t = 50)]
        count: u32,
    },
    /// One dictation: heard, cleaned and delivered, the changes, timings, the recording's path.
    Show {
        /// Its id, or the start of it (the list's first column).
        id: String,
    },
    /// Play a dictation's recording, until it ends or Ctrl-C.
    Play {
        /// Its id, or the start of it.
        id: String,
    },
    /// Put the words History shows for a dictation on the clipboard.
    Copy { id: String },
    /// Delete a dictation and its recording.
    Rm { id: String },
    /// Delete every dictation and recording.
    Clear {
        /// Do it without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Write History as a training dataset, into a new folder here or in `folder`.
    Export { folder: Option<String> },
    /// Hear a dictation's recording again with the chosen model and clean it; the text goes on
    /// the clipboard.
    Retry { id: String },
    /// Clean a dictation's words as heard again.
    CleanAgain { id: String },
}

#[derive(Debug, Subcommand)]
enum Words {
    /// The words and snippets, or those matching `query`.
    List { query: Option<String> },
    /// Add a word spelled as it is, or one written as `--write`.
    Add {
        word: String,
        #[arg(long)]
        write: Option<String>,
    },
    /// Delete a word; it is not learned again until added.
    Rm { word: String },
    /// Add a snippet: saying `command` pastes `payload`.
    SnippetAdd { command: String, payload: String },
    /// Delete a snippet.
    SnippetRm { command: String },
    /// Merge a Words export (JSON) in.
    Import { file: String },
    /// Write the dictionary as a Words export (JSON), to `file` or stdout.
    Export { file: Option<String> },
}

#[derive(Debug, Subcommand)]
enum Note {
    /// Add a line at the end of the note.
    Add {
        /// The words to add.
        #[arg(required = true)]
        text: Vec<String>,
        /// The day: today, yesterday or YYYY-MM-DD.
        #[arg(long)]
        date: Option<String>,
    },
    /// Open the note pop-up on today's note.
    Open,
}

#[derive(Debug, Subcommand)]
enum Meeting {
    /// Start recording a meeting: your microphone and the call's sound.
    Start,
    /// Stop and keep the recording.
    Stop,
    /// Whether one is recording, and how the last one went.
    Status,
    /// The meetings recorded.
    List,
    /// A meeting's title, summary, speakers and transcript (the newest without an id).
    Show {
        /// Its id, or the start of it.
        id: Option<String>,
    },
    /// Transcribe a kept meeting again and write it up (the newest without an id).
    Transcribe {
        /// Its id, or the start of it.
        id: Option<String>,
    },
    /// Who spoke in a meeting, numbered, with their names (the newest without an id).
    Speakers {
        /// Its id, or the start of it.
        id: Option<String>,
    },
    /// Name a speaker of the far side.
    Name {
        /// The speaker's number, as `utter meeting speakers` lists them.
        speaker: u32,
        /// Their name.
        #[arg(num_args = 1.., required_unless_present = "clear", conflicts_with = "clear")]
        name: Vec<String>,
        /// Take their name off.
        #[arg(long)]
        clear: bool,
        /// The meeting's id, or the start of it (the newest without one).
        #[arg(long, value_name = "ID")]
        meeting: Option<String>,
    },
    /// Open the meeting in Utter's window: its lines as they are said, its notes and Stop.
    Live,
    /// Ask about the meeting recording now ("what number did they just say?"), answered from
    /// what has been said so far by the summary model. Nothing is saved.
    Ask {
        /// The question.
        #[arg(num_args = 1.., required = true)]
        question: Vec<String>,
    },
    /// Write the line under each meeting's title in the list for the meetings summarized
    /// before Utter wrote one, from each saved summary, on Gemma on this computer. Run once.
    Gists,
    /// Rewrite the action items of meetings summarized before each task said who does it and by
    /// when, from each saved summary, on Gemma on this computer. Run once.
    Tasks,
    /// File a meeting in a folder (the newest without --meeting); a new name makes the folder.
    File {
        /// The folder's name; with --series alone, the folder the meeting is in.
        #[arg(num_args = 1.., required_unless_present_any = ["clear", "series", "no_series"], conflicts_with = "clear")]
        folder: Vec<String>,
        /// Take the meeting out of its folder.
        #[arg(long, conflicts_with = "series")]
        clear: bool,
        /// Also file later meetings of its calendar series in the folder.
        #[arg(long, conflicts_with = "no_series")]
        series: bool,
        /// Stop later meetings of its series going into any folder.
        #[arg(long)]
        no_series: bool,
        /// The meeting's id, or the start of it (the newest without one).
        #[arg(long, value_name = "ID")]
        meeting: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum FoldersAction {
    /// Each folder: its name, how many meetings are in it and how many series it takes in.
    List,
    /// Give a folder a new name; its meetings stay in it.
    Rename {
        /// Its name now.
        name: String,
        /// The new name.
        #[arg(num_args = 1..)]
        new_name: Vec<String>,
    },
    /// Delete a folder; its meetings are left with no folder.
    Delete {
        /// Its name.
        #[arg(num_args = 1..)]
        name: Vec<String>,
    },
}

#[derive(Debug, Subcommand)]
enum DebugPage {
    /// The end of Utter's log file; read from the file, so it works with Utter stopped.
    Log {
        /// How many lines.
        #[arg(short = 'n', long, default_value_t = 50)]
        count: usize,
        /// Keep printing lines as Utter writes them, until Ctrl-C.
        #[arg(short, long)]
        follow: bool,
    },
    /// Show the recording overlay with made-up levels for ten seconds (`off` hides it).
    Overlay {
        #[arg(value_parser = ["on", "off"], default_value = "on")]
        state: String,
    },
    /// How watching for your correction after a paste ended, counted, and the apps no longer
    /// watched.
    Corrections,
    /// Show one of the banners, as a dictation would.
    Notice {
        #[arg(value_parser = ["tooShort", "silent", "drowned", "noWords", "learned", "noTarget", "cleanupDidntRun", "cleanupFellBack"])]
        name: String,
    },
}

#[derive(Debug, Subcommand)]
enum Login {
    /// Start Utter at login (on the Mac, approve it if System Settings asks).
    On,
    /// Do not start it at login.
    Off,
    /// Whether it starts at login, as the OS says.
    Status,
}

#[derive(Debug, Subcommand)]
enum Keys {
    /// Press a shortcut, then Return: prints the name settings.toml takes for it.
    Capture,
}

#[derive(Debug, Subcommand)]
enum Models {
    /// The speech models, the meetings' speech detection, speaker separation and speaker
    /// memory, and the cleanup and summary models; `*` marks the chosen ones.
    List,
    /// Download a model; choose it with `utter config set model <id>`.
    Pull { id: String },
    /// Delete a model's files.
    Rm { id: String },
    /// The cloud provider's models; `*` marks `cloud_model`.
    Cloud,
}

#[derive(Debug, Subcommand)]
enum Key {
    /// Read a key from stdin, check it at the provider and keep it (`groq`, `openai`, `anthropic`,
    /// `openrouter`, `custom`).
    Set { provider: String },
    /// Delete the provider's key.
    Rm { provider: String },
}

#[derive(Debug, Subcommand)]
enum Config {
    /// Print every setting with what it takes (`on | off`, its choices, its range), or one
    /// setting's value.
    Get {
        /// A setting's key, as settings.toml writes it (`language`, `shortcuts.hold` or `hold`).
        key: Option<String>,
    },
    /// Set one setting; Utter checks it and uses it at once. An empty value sets the default.
    /// With no value, prints what the setting takes and what it is now.
    Set {
        /// A setting's key (`language`); a shortcut by its role (`hold`, `toggle`).
        key: String,
        /// A TOML value (`200`, `true`), or text; `on` and `off` for switches; key names for a
        /// shortcut (`"Right Option"`, `"Ctrl + Right Alt"`, `off`).
        #[arg(allow_hyphen_values = true)]
        value: Option<String>,
    },
    /// Open settings.toml in $VISUAL or $EDITOR; Utter checks and uses it once saved.
    Edit,
    /// Print where settings.toml is.
    Path,
}

/// What the app said to a request: its data, or why not.
fn read_reply(asked: Result<Reply, CallError>) -> Result<Option<Value>, Refusal> {
    match asked {
        Ok(Reply { ok: true, data, .. }) => Ok(data),
        Ok(Reply {
            kind: Some(ErrorKind::Version),
            v,
            ..
        }) if v > protocol::VERSION => Err(Refusal::Said(format!(
            "Utter speaks protocol {v} and this utter speaks {}: this utter is older than \
             the app; run the `utter` inside the app (its Contents/MacOS)",
            protocol::VERSION
        ))),
        Ok(Reply {
            kind: Some(ErrorKind::Version),
            v,
            ..
        }) => Err(Refusal::Said(format!(
            "Utter speaks protocol {v} and this utter speaks {}; restart Utter \
             (`utter stop`, then `utter start`)",
            protocol::VERSION
        ))),
        Ok(Reply { error, .. }) => Err(Refusal::Said(
            error.unwrap_or_else(|| "Utter refused".into()),
        )),
        Err(CallError::NotRunning) => Err(Refusal::NotRunning),
        Err(error) => Err(Refusal::Said(error.to_string())),
    }
}

/// What a tool says when Utter does not answer.
const NOT_RUNNING: &str = "Utter is not running; `utter start` starts it.";

/// Why the app gave no answer: not running, or what it or the socket said.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Refusal {
    NotRunning,
    Said(String),
}

/// The exit codes `utter` ends with; 2, wrong arguments, is also clap's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Exit {
    Done = 0,
    Failed = 1,
    WrongArguments = 2,
    NotRunning = 3,
}

impl From<Exit> for ExitCode {
    fn from(exit: Exit) -> Self {
        ExitCode::from(exit as u8)
    }
}

/// The app `utter` talks to: its identifier, config folder, log folder and socket.
#[derive(Debug, Clone)]
struct App {
    exe: PathBuf,
    config_dir: PathBuf,
    /// Where it writes its log; `None` when this computer gives no such folder.
    log_dir: Option<PathBuf>,
    address: Address,
    json: bool,
    /// Set when the app refused a request for speaking a newer protocol than this `utter`, as
    /// after the app was updated under a running `utter mcp`.
    app_is_newer: std::cell::Cell<bool>,
}

fn main() -> ExitCode {
    utter_common::console::end_quietly_on_closed_pipe();
    let cli = Cli::parse();
    // Through a symlink on the PATH (`~/.local/bin/utter`), the bundle is where the link points.
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .unwrap_or_default();
    let identifier = paths::identifier_for(&exe);
    let (Some(config_dir), Ok(address)) = (
        paths::config_dir(&identifier),
        paths::socket_address(&identifier),
    ) else {
        eprintln!("utter: the folders for {identifier} are unknown on this computer");
        return Exit::Failed.into();
    };
    let app = App {
        exe,
        config_dir,
        log_dir: paths::log_dir(&identifier),
        address,
        json: cli.json,
        app_is_newer: std::cell::Cell::new(false),
    };
    let Some(command) = cli.command else {
        if app.json {
            let _ = Cli::command().print_help();
            return Exit::WrongArguments.into();
        }
        return home(&app, cli.page.as_deref()).into();
    };
    if cli.page.is_some() {
        eprintln!("utter: --page goes with `utter` alone, the window");
        return Exit::WrongArguments.into();
    }
    let exit = match command {
        TopCommand::Start => start(&app),
        TopCommand::Stop => stop(&app),
        TopCommand::Status => status(&app),
        TopCommand::Config(Config::Get { key }) => config_get(&app, key.as_deref()),
        TopCommand::Config(Config::Set { key, value: None }) => config_takes(&app, &key),
        TopCommand::Config(Config::Set {
            key,
            value: Some(value),
        }) => config_set(&app, &key, &value),
        TopCommand::Config(Config::Edit) => config_edit(&app),
        TopCommand::Config(Config::Path) => {
            println!("{}", app.settings_path().display());
            Exit::Done
        }
        TopCommand::Keys { action: None } => setup::keys(&app),
        TopCommand::Keys {
            action: Some(Keys::Capture),
        } => setup::keys_capture(&app),
        TopCommand::Mics => setup::mics(&app),
        TopCommand::Models(Models::List) => setup::models_list(&app),
        TopCommand::Models(Models::Pull { id }) => setup::models_pull(&app, &id),
        TopCommand::Models(Models::Rm { id }) => setup::models_rm(&app, &id),
        TopCommand::Models(Models::Cloud) => setup::models_cloud(&app),
        TopCommand::Doctor { no_open } => setup::doctor(&app, !no_open),
        TopCommand::Key(Key::Set { provider }) => setup::key_set(&app, &provider),
        TopCommand::Key(Key::Rm { provider }) => setup::key_rm(&app, &provider),
        TopCommand::Login(Login::On) => setup::login(&app, Some(true)),
        TopCommand::Login(Login::Off) => setup::login(&app, Some(false)),
        TopCommand::Login(Login::Status) => setup::login(&app, None),
        TopCommand::History(History::Browse { count }) => {
            if app.json || !std::io::stdout().is_terminal() {
                data_commands::history_list(&app, "", Some(count))
            } else {
                open_window(&app, "dictation")
            }
        }
        TopCommand::History(History::List { count }) => {
            data_commands::history_list(&app, "", Some(count))
        }
        TopCommand::History(History::Search { text, count }) => {
            data_commands::history_list(&app, &text, Some(count))
        }
        TopCommand::History(History::Show { id }) => data_commands::history_show(&app, &id),
        TopCommand::History(History::Play { id }) => data_commands::history_play(&app, &id),
        TopCommand::History(History::Copy { id }) => data_commands::history_copy(&app, &id),
        TopCommand::History(History::Rm { id }) => data_commands::history_rm(&app, &id),
        TopCommand::History(History::Clear { yes }) => data_commands::history_clear(&app, yes),
        TopCommand::History(History::Export { folder }) => {
            data_commands::history_export(&app, folder.as_deref())
        }
        TopCommand::History(History::Retry { id }) => data_commands::history_retry(&app, &id),
        TopCommand::History(History::CleanAgain { id }) => {
            data_commands::history_clean_again(&app, &id)
        }
        TopCommand::Words(Words::List { query }) => {
            data_commands::words_list(&app, query.as_deref().unwrap_or(""))
        }
        TopCommand::Words(Words::Add { word, write }) => {
            data_commands::words_add(&app, &word, write.as_deref())
        }
        TopCommand::Words(Words::Rm { word }) => data_commands::words_rm(&app, &word),
        TopCommand::Words(Words::SnippetAdd { command, payload }) => {
            data_commands::snippet_add(&app, &command, &payload)
        }
        TopCommand::Words(Words::SnippetRm { command }) => {
            data_commands::snippet_rm(&app, &command)
        }
        TopCommand::Words(Words::Import { file }) => data_commands::words_import(&app, &file),
        TopCommand::Words(Words::Export { file }) => {
            data_commands::words_export(&app, file.as_deref())
        }
        TopCommand::Meeting(Meeting::Start) => data_commands::meeting(
            &app,
            Command::MeetingStart {
                follows: false,
                title: None,
            },
        ),
        TopCommand::Note { action: None, date } => {
            data_commands::note(&app, Command::NoteGet { date })
        }
        TopCommand::Note {
            action: Some(Note::Add { text, date }),
            ..
        } => data_commands::note(
            &app,
            Command::NoteAdd {
                text: text.join(" "),
                date,
            },
        ),
        TopCommand::Note {
            action: Some(Note::Open),
            ..
        } => data_commands::note_open(&app),
        TopCommand::Meeting(Meeting::Stop) => data_commands::meeting(&app, Command::MeetingStop),
        TopCommand::Meeting(Meeting::Status) => {
            data_commands::meeting(&app, Command::MeetingStatus)
        }
        TopCommand::Meeting(Meeting::List) => data_commands::meeting_list(&app),
        TopCommand::Meeting(Meeting::Show { id }) => {
            data_commands::meeting_show(&app, Command::MeetingShow { id })
        }
        TopCommand::Meeting(Meeting::Live) => open_window(&app, "meeting"),
        TopCommand::Meeting(Meeting::Ask { question }) => {
            data_commands::meeting_ask(&app, question.join(" "))
        }
        TopCommand::Meeting(Meeting::Gists) => data_commands::meeting_gists(&app),
        TopCommand::Meeting(Meeting::Tasks) => data_commands::meeting_tasks(&app),
        TopCommand::Meeting(Meeting::Transcribe { id }) => {
            data_commands::meeting_show(&app, Command::MeetingTranscribe { id })
        }
        TopCommand::Meeting(Meeting::Speakers { id }) => data_commands::meeting_speakers(&app, id),
        TopCommand::Meeting(Meeting::Name {
            speaker,
            name,
            clear: _,
            meeting,
        }) => data_commands::meeting_name(&app, meeting, speaker, &name.join(" ")),
        TopCommand::Meeting(Meeting::File {
            folder,
            clear,
            series,
            no_series,
            meeting,
        }) => {
            let folder = if clear {
                Some(String::new())
            } else {
                Some(folder.join(" ")).filter(|f| !f.trim().is_empty())
            };
            let series = if series {
                Some(true)
            } else {
                no_series.then_some(false)
            };
            data_commands::meeting_file(&app, meeting, folder, series)
        }
        TopCommand::Folders { action: None }
        | TopCommand::Folders {
            action: Some(FoldersAction::List),
        } => data_commands::folders_list(&app),
        TopCommand::Folders {
            action: Some(FoldersAction::Rename { name, new_name }),
        } => data_commands::folders_rename(&app, &name, &new_name.join(" ")),
        TopCommand::Folders {
            action: Some(FoldersAction::Delete { name }),
        } => data_commands::folders_delete(&app, &name.join(" ")),
        TopCommand::Mcp { dictations, writes } => {
            mcp::serve(&app, mcp::Tools { dictations, writes })
        }
        TopCommand::Debug { page: None } => {
            if app.json || !std::io::stdout().is_terminal() {
                data_commands::stats(&app)
            } else {
                open_window(&app, "debug")
            }
        }
        TopCommand::Debug {
            page: Some(DebugPage::Log { count, follow }),
        } => data_commands::debug_log(&app, count, follow),
        TopCommand::Debug {
            page: Some(DebugPage::Overlay { state }),
        } => data_commands::debug_overlay(&app, state == "on"),
        TopCommand::Debug {
            page: Some(DebugPage::Notice { name }),
        } => data_commands::debug_notice(&app, &name),
        TopCommand::Debug {
            page: Some(DebugPage::Corrections),
        } => data_commands::debug_corrections(&app),
    };
    exit.into()
}

impl App {
    fn settings_path(&self) -> PathBuf {
        SettingsFile::path_in(&self.config_dir)
    }

    /// Asks the app, turning a refusal or no answer into what to tell the person.
    fn ask(&self, command: Command) -> Result<Option<Value>, Exit> {
        self.ask_with(command, Some(socket::TIMEOUT), &mut |_| {})
    }

    /// [`App::ask`] waiting up to `timeout` between lines, progress lines to `on_progress`.
    fn ask_with(
        &self,
        command: Command,
        timeout: Option<Duration>,
        on_progress: &mut dyn FnMut(Value),
    ) -> Result<Option<Value>, Exit> {
        self.ask_quietly(command, timeout, on_progress)
            .map_err(|refusal| match refusal {
                Refusal::NotRunning => Exit::NotRunning,
                Refusal::Said(why) => {
                    eprintln!("{}", plain_output::Out::stderr().row("utter: ", &why));
                    Exit::Failed
                }
            })
    }

    /// [`App::ask`] for `utter mcp`: what went wrong comes back as words for the agent, never
    /// printed over its stdout.
    pub(crate) fn ask_on_screen(&self, command: Command) -> Result<Option<Value>, String> {
        self.ask_on_screen_within(command, socket::TIMEOUT)
    }

    /// [`App::ask_on_screen`] waiting up to `wait` for the answer, for a long job.
    pub(crate) fn ask_on_screen_within(
        &self,
        command: Command,
        wait: Duration,
    ) -> Result<Option<Value>, String> {
        self.ask_quietly(command, Some(wait), &mut |_| {})
            .map_err(|refusal| match refusal {
                Refusal::NotRunning => NOT_RUNNING.to_owned(),
                Refusal::Said(why) => why,
            })
    }

    /// [`App::ask_with`], what went wrong given back instead of printed.
    fn ask_quietly(
        &self,
        command: Command,
        timeout: Option<Duration>,
        on_progress: &mut dyn FnMut(Value),
    ) -> Result<Option<Value>, Refusal> {
        let asked = socket::call_with(
            &self.address,
            &self.config_dir,
            command,
            timeout,
            on_progress,
        );
        self.read(asked)
    }

    /// [`read_reply`], noting when the app speaks a newer protocol ([`App::app_is_newer`]).
    fn read(&self, asked: Result<Reply, CallError>) -> Result<Option<Value>, Refusal> {
        if let Ok(Reply {
            kind: Some(ErrorKind::Version),
            v,
            ..
        }) = &asked
            && *v > protocol::VERSION
        {
            self.app_is_newer.set(true);
        }
        read_reply(asked)
    }

    /// A long job asked for and left to run in the app: its answer when it comes within `wait`
    /// (a refusal comes at once), `None` when it is still going, as the app goes on with it
    /// after this end lets go.
    pub(crate) fn ask_started(
        &self,
        command: Command,
        wait: Duration,
    ) -> Result<Option<Value>, String> {
        let asked = socket::call_with(
            &self.address,
            &self.config_dir,
            command,
            Some(wait),
            &mut |_| {},
        );
        if let Err(CallError::Io(error)) = &asked
            && matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            )
        {
            return Ok(None);
        }
        self.read(asked)
            .map(|data| Some(data.unwrap_or_default()))
            .map_err(|refusal| match refusal {
                Refusal::NotRunning => NOT_RUNNING.to_owned(),
                Refusal::Said(why) => why,
            })
    }

    fn running(&self) -> bool {
        matches!(
            socket::call(&self.address, &self.config_dir, Command::Status),
            Ok(reply) if reply.ok
        )
    }

    /// Waits up to [`WAIT`] for the app to be running (or not).
    fn wait_until(&self, running: bool) -> bool {
        let started = Instant::now();
        while started.elapsed() < WAIT {
            if self.running() == running {
                return true;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        false
    }

    fn print_json(&self, value: &Value) {
        println!(
            "{}",
            serde_json::to_string_pretty(value).unwrap_or_default()
        );
    }
}

/// `utter` alone: the window on `page`, or on the meeting while one records, else Dictation.
fn home(app: &App, page: Option<&str>) -> Exit {
    let page = match page {
        Some(page) => page.to_owned(),
        None => {
            let recording = app
                .ask_quietly(Command::MeetingStatus, Some(socket::TIMEOUT), &mut |_| {})
                .ok()
                .flatten()
                .is_some_and(|status| !status["recordingSeconds"].is_null());
            if recording { "meeting" } else { "dictation" }.to_owned()
        }
    };
    open_window(app, &page)
}

/// Asks Utter to open its window on `page`, or its debug window (`debug`).
fn open_window(app: &App, page: &str) -> Exit {
    match app.ask(Command::WindowOpen {
        page: page.to_owned(),
    }) {
        Ok(_) => Exit::Done,
        Err(Exit::NotRunning) => not_running(app),
        Err(exit) => exit,
    }
}

fn not_running(app: &App) -> Exit {
    if app.json {
        app.print_json(&serde_json::json!({ "running": false }));
    } else {
        eprintln!("Utter is not running. Start it with `utter start`.");
    }
    Exit::NotRunning
}

fn start(app: &App) -> Exit {
    if app.running() {
        println!("Utter is already running.");
        return Exit::Done;
    }
    if let Err(why) = launch(&app.exe) {
        eprintln!("utter: {why}");
        return Exit::Failed;
    }
    if app.wait_until(true) {
        println!("Utter is running.");
        Exit::Done
    } else {
        eprintln!(
            "{}",
            plain_output::Out::stderr().say(
                "Utter was started but does not answer yet; `utter status` shows when it does."
            )
        );
        Exit::Failed
    }
}

/// Starts the app this `utter` belongs to. On the Mac through Launch Services (`open` on the
/// bundle), never by running its binary, which would give its permissions to the terminal.
#[cfg(target_os = "macos")]
fn launch(exe: &Path) -> Result<(), String> {
    let bundle = paths::bundle_of(exe).ok_or(
        "this utter is not inside Utter's bundle; open Utter from Finder, or run the utter in \
         its Contents/MacOS",
    )?;
    let status = std::process::Command::new("/usr/bin/open")
        .arg(&bundle)
        .status()
        .map_err(|e| format!("open did not run: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("open could not start {}", bundle.display()))
    }
}

/// Starts the `utter-app.exe` next to this `utter`, detached from the console.
#[cfg(windows)]
fn launch(exe: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let app = exe.with_file_name("utter-app.exe");
    if !app.exists() {
        return Err(format!("no {} next to this utter", app.display()));
    }
    std::process::Command::new(&app)
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|e| format!("{} did not start: {e}", app.display()))
}

#[cfg(not(any(target_os = "macos", windows)))]
fn launch(_exe: &Path) -> Result<(), String> {
    Err("Utter runs on macOS and Windows only".into())
}

fn stop(app: &App) -> Exit {
    match app.ask(Command::Stop) {
        Ok(_) if app.wait_until(false) => {
            println!("Utter stopped.");
            Exit::Done
        }
        Ok(_) => {
            eprintln!("Utter was asked to quit but still answers.");
            Exit::Failed
        }
        Err(Exit::NotRunning) => not_running(app),
        Err(exit) => exit,
    }
}

fn status(app: &App) -> Exit {
    let data = match app.ask(Command::Status) {
        Ok(data) => data.unwrap_or_default(),
        Err(Exit::NotRunning) => return not_running(app),
        Err(exit) => return exit,
    };
    let Ok(status) = serde_json::from_value::<Status>(data.clone()) else {
        eprintln!("utter: Utter's status did not read");
        return Exit::Failed;
    };
    if app.json {
        let mut value = data;
        if let Value::Object(map) = &mut value {
            map.insert("running".into(), Value::Bool(true));
        }
        app.print_json(&value);
        return Exit::Done;
    }
    let model = match (&status.model, status.model_installed) {
        (None, _) => "none chosen (`utter doctor` suggests one)".to_owned(),
        (Some(id), true) => id.clone(),
        (Some(id), false) => format!("{id} (not downloaded)"),
    };
    println!(
        "Utter {} is running (process {}).",
        status.version, status.pid
    );
    let microphone = match (&status.microphone_shown, status.microphone.as_deref()) {
        (Some(shown), _) => shown.as_str(),
        (None, None) => "built-in",
        (None, Some(SYSTEM_MICROPHONE)) => "the system default",
        (None, Some(id)) => id,
    };
    let shortcuts = if status.listening {
        "listening"
    } else {
        "not listening"
    };
    let log = status
        .log_file
        .as_deref()
        .unwrap_or("not kept in a file (`utter doctor` says why)");
    let mut rows = vec![
        ("model", model.as_str()),
        ("language", status.language.as_str()),
        ("microphone", microphone),
        ("cleanup", status.cleanup.as_str()),
        ("shortcuts", shortcuts),
        ("settings", status.settings_file.as_str()),
        ("log", log),
    ];
    rows.extend(
        status
            .problems
            .iter()
            .map(|problem| ("problem", problem.as_str())),
    );
    let out = plain_output::Out::stdout();
    for (label, value) in rows {
        println!("{}", out.row(&format!("  {label:<10}  "), value));
    }
    Exit::Done
}

fn config_get(app: &App, key: Option<&str>) -> Exit {
    let reading = SettingsFile::peek(&app.config_dir);
    for problem in &reading.problems {
        match problem.key {
            Some(_) => eprintln!("note: {problem} (shown as its default)"),
            None => eprintln!("note: {}", problem.with_outcome("the defaults are shown")),
        }
    }
    let form = settings_file::to_file_form(&reading.settings);
    let Some(key) = key else {
        if app.json {
            app.print_json(&Value::Object(form));
        } else {
            let width = plain_output::Out::stdout().width();
            print!(
                "{}",
                settings_file::described_text(&reading.settings, width)
            );
        }
        return Exit::Done;
    };
    let Some(key) = settings_file::setting_key(key) else {
        eprintln!("utter: no setting \"{key}\"; `utter config get` lists them");
        return Exit::WrongArguments;
    };
    let value = settings_file::form_get(&form, &key)
        .cloned()
        .unwrap_or(Value::Null);
    if app.json {
        app.print_json(&serde_json::json!({ "key": key, "value": value }));
    } else if !value.is_null() {
        println!("{}", settings_file::value_text(&value));
    }
    Exit::Done
}

/// What a setting takes and its value now: `utter config set <key>` with no value.
fn config_takes(app: &App, key: &str) -> Exit {
    let Some(key) = settings_file::setting_key(key) else {
        eprintln!("utter: no setting \"{key}\"; `utter config get` lists them");
        return Exit::WrongArguments;
    };
    let reading = SettingsFile::peek(&app.config_dir);
    let form = settings_file::to_file_form(&reading.settings);
    let now = settings_file::form_get(&form, &key)
        .map_or_else(|| "not set".to_owned(), settings_file::value_text);
    let takes = allowed::allowed(&key)
        .map(|a| a.to_string())
        .unwrap_or_default();
    if app.json {
        app.print_json(&serde_json::json!({ "key": key, "value": now, "takes": takes }));
    } else {
        let out = plain_output::Out::stdout();
        println!("{}", out.row(&format!("{key} takes "), &takes));
        println!("{}", out.row("now: ", &now));
        let choices = allowed::allowed(&key).and_then(|a| a.choices_of());
        if let Some(other) = choices.and_then(|c| c.iter().find(|choice| **choice != now)) {
            let example = format!("utter config set {key} {other}");
            println!("e.g. {}", out.paint(&example, colours::COMMAND));
        }
    }
    Exit::Done
}

fn config_set(app: &App, key: &str, value: &str) -> Exit {
    let command = Command::ConfigSet {
        key: key.to_owned(),
        value: value.to_owned(),
    };
    let data = match app.ask(command) {
        Ok(data) => data.unwrap_or_default(),
        Err(Exit::NotRunning) => {
            eprintln!(
                "{}",
                plain_output::Out::stderr().say(
                    "Utter is not running, and it is the one that writes settings.toml. Start it \
                     with `utter start`, or edit the file while it is stopped (`utter config edit`)."
                )
            );
            return Exit::NotRunning;
        }
        Err(exit) => return exit,
    };
    if app.json {
        app.print_json(&data);
        return Exit::Done;
    }
    match serde_json::from_value::<protocol::ConfigSet>(data) {
        Ok(protocol::ConfigSet {
            key,
            value: Some(value),
        }) => println!("{key} = {}", settings_file::value_text(&value)),
        Ok(protocol::ConfigSet { key, value: None }) => println!("{key} is now empty."),
        Err(_) => println!("Set."),
    }
    Exit::Done
}

/// The editor the person named, with its arguments (`code --wait`).
fn editor() -> Vec<String> {
    let named = std::env::var("VISUAL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            std::env::var("EDITOR")
                .ok()
                .filter(|v| !v.trim().is_empty())
        });
    match named {
        Some(named) => named.split_whitespace().map(str::to_owned).collect(),
        None if cfg!(windows) => vec!["notepad".into()],
        None => vec!["vi".into()],
    }
}

pub(crate) fn edit(path: &Path) -> Result<(), String> {
    let editor = editor();
    let (program, args) = editor.split_first().ok_or("no editor")?;
    let status = std::process::Command::new(program)
        .args(args)
        .arg(path)
        .status()
        .map_err(|e| format!("{program} did not start: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} ended with {status}"))
    }
}

/// Asks a yes-or-no question on the terminal; no when there is none.
fn confirm(question: &str) -> bool {
    if !std::io::stdin().is_terminal() {
        return false;
    }
    print!("{question} [Y/n] ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    if std::io::stdin().lock().read_line(&mut answer).is_err() {
        return false;
    }
    !answer.trim().to_ascii_lowercase().starts_with('n')
}

/// An editor back sooner than this was not read and closed by a person.
const EDITOR_RETURNED_AT_ONCE: std::time::Duration = std::time::Duration::from_secs(1);

fn config_edit(app: &App) -> Exit {
    let path = app.settings_path();
    let running = app.running();
    // With Utter running, the person edits a copy and Utter writes it, as it is the one that
    // writes the file; with it stopped, the file itself.
    let target = if running {
        let copy = std::env::temp_dir().join(format!("utter-settings-{}.toml", std::process::id()));
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        if let Err(error) = std::fs::write(&copy, text) {
            eprintln!("utter: could not make a copy to edit: {error}");
            return Exit::Failed;
        }
        copy
    } else {
        path.clone()
    };
    let before = std::fs::read_to_string(&target).unwrap_or_default();
    let exit = loop {
        let opened = std::time::Instant::now();
        if let Err(why) = edit(&target) {
            eprintln!("utter: {why}");
            break Exit::Failed;
        }
        let text = std::fs::read_to_string(&target).unwrap_or_default();
        if text == before {
            // A window editor that did not wait: the file is likely still open in it, so the copy
            // stays for what is saved there.
            if running && opened.elapsed() < EDITOR_RETURNED_AT_ONCE {
                eprintln!(
                    "utter: the editor returned at once, so nothing was saved. If it is still open, set EDITOR to wait for it (`code --wait`) and run this again; what you save now goes only to {}",
                    target.display()
                );
                return Exit::Failed;
            }
            println!("No change.");
            break Exit::Done;
        }
        let reading = settings_file::read_toml(&text);
        for problem in &reading.problems {
            eprintln!("note: {problem}");
        }
        if reading.lossy {
            if confirm("Some values do not read. Edit again?") {
                continue;
            }
            if running {
                println!("Not saved.");
                break Exit::Failed;
            }
        }
        if !running {
            println!("Saved; Utter reads it when it starts.");
            break Exit::Done;
        }
        match app.ask(Command::ConfigReplace {
            text,
            opened: before.clone(),
        }) {
            Ok(data) => {
                let problems = data
                    .and_then(|d| serde_json::from_value::<protocol::ConfigReplace>(d).ok())
                    .map(|r| r.problems)
                    .unwrap_or_default();
                for problem in &problems {
                    eprintln!("not used: {problem}");
                }
                println!("Saved; Utter uses it now.");
                break Exit::Done;
            }
            Err(exit) => {
                // The edit is not thrown away with the copy: it stays where it was made.
                if exit == Exit::NotRunning {
                    eprintln!("utter: Utter stopped before it could save the edit.");
                }
                eprintln!("utter: your edit is kept in {}", target.display());
                return exit;
            }
        }
    };
    if running {
        let _ = std::fs::remove_file(&target);
    }
    exit
}
