//! The socket protocol between `utter` and the app: one JSON request line, then for a long job
//! (such as a model download) JSON progress lines, then one JSON reply line. Described in
//! `reference/guides/cli.md`, "The link between `utter` and the process".

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The protocol version. A request at another version gets an error naming this one, and
/// `utter` tells the person to restart Utter. Bump it whenever a message changes shape.
pub const VERSION: u32 = 39;

/// The longest request line read, so a stray client cannot make the app buffer without limit.
pub const MAX_LINE: u64 = 1 << 20;

/// A request: `{"v":39,"cmd":"config.set","args":{"key":"language","value":"en"}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub v: u32,
    #[serde(flatten)]
    pub command: Command,
}

impl Request {
    pub fn new(command: Command) -> Self {
        Self {
            v: VERSION,
            command,
        }
    }
}

/// A request from `utter` (or the app's window) to the app.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", content = "args")]
pub enum Command {
    /// What the app is doing ([`Status`]).
    #[serde(rename = "status")]
    Status,
    /// Quit.
    #[serde(rename = "stop")]
    Stop,
    /// Set one setting from its text, through the app's single apply path.
    #[serde(rename = "config.set")]
    ConfigSet { key: String, value: String },
    /// Replace the whole file with `text` (`utter config edit`), then apply only what changed
    /// from `opened`, the copy the editor opened, so a change Utter made meanwhile is kept.
    #[serde(rename = "config.replace")]
    ConfigReplace { text: String, opened: String },
    /// Every setting as settings.toml holds it: a [`ConfigSet`] for each key `utter config`
    /// takes, in file order, each shortcut being the key in effect when none is stored. For
    /// the window, which cannot read the file.
    #[serde(rename = "config.get")]
    ConfigGet,
    /// What each setting takes: its choices when it has them, and how `utter config set` says
    /// it ([`SettingChoices`]). For the window, which cannot read the rules.
    #[serde(rename = "config.choices")]
    ConfigChoices,
    /// Whether Claude Code and Claude Desktop reach Utter through `utter mcp` ([`AgentLink`]).
    #[serde(rename = "agents.list")]
    AgentsList,
    /// Connects `name` (as `agents.list` names it) to Utter for every session; answers what it
    /// did, as a sentence.
    #[serde(rename = "agents.connect")]
    AgentsConnect { name: String },
    /// Takes Utter out of `name`'s servers for every session; answers what it did, as a sentence.
    #[serde(rename = "agents.disconnect")]
    AgentsDisconnect { name: String },
    /// An empty reply, whose socket token proves to `utter` that it reached this user's Utter
    /// (not an impostor holding the socket name) before it sends an API key.
    #[serde(rename = "hello")]
    Hello,
    /// The microphones ([`Mic`]).
    #[serde(rename = "mics")]
    Mics,
    /// Records the next shortcut pressed, sending a [`KeyCaptured`] progress line as keys go
    /// down and every second, until Return or Escape. The reply is the [`KeyCaptured`] kept,
    /// empty when cancelled. Shortcuts are disabled meanwhile.
    #[serde(rename = "keys.capture")]
    KeysCapture,
    /// Ends the [`Command::KeysCapture`] running, if any, keeping nothing.
    #[serde(rename = "keys.capture_stop")]
    KeysCaptureStop,
    /// The speech models and the meeting models ([`Model`]).
    #[serde(rename = "models.list")]
    ModelsList,
    /// Download a model, with [`PullProgress`] lines until the reply. The chosen model is
    /// left alone, unless `onboarding`: the first run's download goes on after its window closes,
    /// and dictation uses the model, speech or cleanup, once it is in.
    #[serde(rename = "models.pull")]
    ModelsPull {
        id: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        onboarding: bool,
    },
    /// Stop the `models.pull` of `id` that is running and delete what it downloaded, so a later
    /// pull starts from nothing; that pull then answers the model's row, not downloaded. Answers
    /// whether one was running. Settings' Stop, with no `utter` command.
    #[serde(rename = "models.stop")]
    ModelsStop { id: String },
    /// Delete a model's files. The chosen model is left alone.
    #[serde(rename = "models.rm")]
    ModelsRm { id: String },
    /// When the cleanup models' list was last fetched, the cleanup models added in Settings, and
    /// what an added model can run on and be prompted with ([`ModelsCatalog`]).
    #[serde(rename = "models.catalog")]
    ModelsCatalog,
    /// Fetches the published cleanup models' list again and brings in any copy found in the
    /// models folder; answers the new [`ModelsCatalog`].
    #[serde(rename = "models.reload")]
    ModelsReload,
    /// A `.gguf` file's size and SHA-256, with [`PullProgress`] lines while it is read
    /// ([`ModelFile`]).
    #[serde(rename = "models.inspect")]
    ModelsInspect { path: String },
    /// Adds a cleanup model from the `.gguf` file at `path`: brought into the models folder and
    /// kept in settings.toml. `runtime` and `prompt` are names [`ModelsCatalog`] offers;
    /// `drafter` is the path of its drafter's file. Answers the [`AddedCleanupModel`].
    #[serde(rename = "models.add")]
    ModelsAdd {
        path: String,
        name: String,
        detail: String,
        runtime: String,
        prompt: String,
        drafter: Option<String>,
    },
    /// Changes an added cleanup model; its file stays. `drafter` is the path of a drafter's file
    /// or the name its drafter has ([`AddedCleanupModel`]'s `drafter`); `None` for none. With
    /// `delete_old_drafter`, a drafter removed or swapped has its file deleted too (one another
    /// model uses stays).
    #[serde(rename = "models.edit")]
    ModelsEdit {
        id: String,
        name: String,
        detail: String,
        runtime: String,
        prompt: String,
        drafter: Option<String>,
        #[serde(default)]
        delete_old_drafter: bool,
    },
    /// Takes an added cleanup model out of Utter; with `delete_files`, its files go too (a
    /// drafter another model uses stays). Refused while cleanup uses it.
    #[serde(rename = "models.forget")]
    ModelsForget { id: String, delete_files: bool },
    /// The cloud provider's models, as it lists them for the stored key ([`CloudModels`]).
    #[serde(rename = "models.cloud")]
    ModelsCloud,
    /// The speech model suggested, and why, and the cleanup model ([`ModelSuggestion`]).
    #[serde(rename = "models.suggest")]
    ModelsSuggest,
    /// Every check `utter doctor` shows ([`Check`]). With `open`, opens the settings page of
    /// each missing permission (asking for one never asked), or with `only` just that check's
    /// (the window's Allow button).
    #[serde(rename = "doctor")]
    Doctor {
        open: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        only: Option<String>,
    },
    /// Check a cloud provider's API key at the provider and keep it in the OS key store.
    #[serde(rename = "key.set")]
    KeySet { provider: String, key: String },
    /// Delete a cloud provider's API key from the OS key store.
    #[serde(rename = "key.rm")]
    KeyRm { provider: String },
    /// Whether a cloud provider's API key is in the OS key store ([`KeyDone`]'s `saved`); the
    /// key itself never leaves the app.
    #[serde(rename = "key.status")]
    KeyStatus { provider: String },
    /// Whether Utter starts at login, as the OS says ([`Login`]).
    #[serde(rename = "login.status")]
    LoginStatus,
    /// Start Utter at login, or not.
    #[serde(rename = "login.set")]
    LoginSet { on: bool },
    /// This version, and the newer one that is out ([`NewVersion`]); GitHub is not asked now.
    #[serde(rename = "update.status")]
    UpdateStatus,
    /// Opens the newer version's page in the browser.
    #[serde(rename = "update.open")]
    UpdateOpen,
    /// The dictations `query` finds, newest first, at most `limit` (the app's History rows).
    #[serde(rename = "history.list")]
    HistoryList { query: String, limit: Option<u32> },
    /// One dictation by its id or an id prefix: its row, what cleanup changed, and its
    /// recording's path.
    #[serde(rename = "history.show")]
    HistoryShow { id: String },
    /// Delete a dictation and its recording.
    #[serde(rename = "history.rm")]
    HistoryRm { id: String },
    /// Delete every dictation and recording.
    #[serde(rename = "history.clear")]
    HistoryClear,
    /// Write History as a training dataset into `folder`.
    #[serde(rename = "history.export")]
    HistoryExport { folder: String },
    /// Transcribe a dictation's recording again with the chosen model and clean it (Retry).
    #[serde(rename = "history.retry")]
    HistoryRetry { id: String },
    /// Clean a dictation's raw transcript again (Clean Again).
    #[serde(rename = "history.clean_again")]
    HistoryCleanAgain { id: String },
    /// Put a dictation back as it was before its last Clean Again (its Undo).
    #[serde(rename = "history.undo_clean_again")]
    HistoryUndoCleanAgain { id: String },
    /// Where a dictation's recording is, for `utter` to play ([`Recording`]).
    #[serde(rename = "history.audio")]
    HistoryAudio { id: String },
    /// Put the words History shows for a dictation on the clipboard ([`HistoryText`]).
    #[serde(rename = "history.copy")]
    HistoryCopy { id: String },
    /// The dictionary and snippets `query` finds (the window's Writing page).
    #[serde(rename = "words.list")]
    WordsList { query: String },
    /// Add a word spelled as given, or with `write`, one rewritten to that. With `was`, renames
    /// that existing word in place, keeping its uses and heard forms.
    #[serde(rename = "words.add")]
    WordsAdd {
        word: String,
        write: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        was: Option<String>,
    },
    /// Delete a word, by itself or its id.
    #[serde(rename = "words.rm")]
    WordsRm { word: String },
    /// Put back the word deleted last, by its id, with its heard forms and counts (its Undo).
    #[serde(rename = "words.restore")]
    WordsRestore { word: String },
    /// Add a snippet: `command` said, `payload` pasted. With `was`, renames that existing snippet
    /// in place.
    #[serde(rename = "words.snippet_add")]
    SnippetAdd {
        command: String,
        payload: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        was: Option<String>,
    },
    /// Delete a snippet, by its command or id.
    #[serde(rename = "words.snippet_rm")]
    SnippetRm { command: String },
    /// Merge in a Words export (JSON).
    #[serde(rename = "words.import")]
    WordsImport { text: String },
    /// The dictionary as a Words export.
    #[serde(rename = "words.export")]
    WordsExport,
    /// Whether a meeting is recording, and how the last one went.
    #[serde(rename = "meeting.status")]
    MeetingStatus,
    /// Start recording a meeting, named `title` when one is given (the calendar event picked in
    /// the menu). `follows` is kept for older `utter`s and does nothing: no view opens on a
    /// meeting's start.
    #[serde(rename = "meeting.start")]
    MeetingStart {
        #[serde(default)]
        follows: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    #[serde(rename = "meeting.stop")]
    MeetingStop,
    /// The meetings recorded.
    #[serde(rename = "meeting.list")]
    MeetingList,
    /// The meetings in which every word of `query` is found, in the title, summary, tasks, notes
    /// or transcript, newest first, at most `limit`; each with a quote around a match
    /// ([`MeetingHit`]).
    #[serde(rename = "meeting.search")]
    MeetingSearch { query: String, limit: Option<u32> },
    /// One meeting by id prefix, or the newest when no id is given ([`Meeting`]).
    #[serde(rename = "meeting.show")]
    MeetingShow { id: Option<String> },
    /// One meeting's write-up, as the window shows it
    /// ([`crate::writeup::WriteUp`]); the newest when no id is given.
    #[serde(rename = "meeting.writeup")]
    MeetingWriteup { id: Option<String> },
    /// Where a meeting's two recorded halves are, for the window to play ([`MeetingAudio`]).
    #[serde(rename = "meeting.audio")]
    MeetingAudio { id: String },
    /// Transcribe a saved meeting again and write it up, replying when both are done
    /// ([`Meeting`]).
    #[serde(rename = "meeting.transcribe")]
    MeetingTranscribe { id: Option<String> },
    /// Name the far-side speaker `label` of meeting `id` (the newest when none) as `name`; an
    /// empty `name` removes the name. Answers the updated write-up ([`WriteUp`](crate::writeup::WriteUp)).
    #[serde(rename = "meeting.name")]
    MeetingName {
        id: Option<String>,
        label: u32,
        name: String,
    },
    /// Move the meeting `id` (an id or the unique start of one) to the Trash: its record, its
    /// Markdown and its two halves. It is off the list at once and moved a few seconds later, or
    /// when Utter quits, unless `meeting.delete_undo` keeps it. Refused while it records or is
    /// written up; the window's Delete meeting, with no `utter` command.
    #[serde(rename = "meeting.delete")]
    MeetingDelete { id: String },
    /// Keep the meeting with the whole id `id`, deleted a moment ago; refused once it is being
    /// moved to the Trash.
    #[serde(rename = "meeting.delete_undo")]
    MeetingDeleteUndo { id: String },
    /// File the meeting `id` (the newest when none). `folder`: a folder's name, made when no
    /// folder has it; empty takes the meeting out of its folder; `None` leaves it where it is.
    /// `series`: `true` sends later meetings of its calendar series into its folder, `false`
    /// into none; `None` leaves the rule as it is. Answers what was done, in words.
    #[serde(rename = "meeting.file")]
    MeetingFile {
        id: Option<String>,
        #[serde(default)]
        folder: Option<String>,
        #[serde(default)]
        series: Option<bool>,
    },
    /// Write a gist for each meeting summarized before the summary wrote one, from its saved
    /// title and key points, on Gemma on this computer; replying when all are done
    /// ([`GistsWritten`]). Run once, by `utter meeting gists`.
    #[serde(rename = "meeting.gists")]
    MeetingGists,
    /// Tick (`done`) or untick the action item at `index` of meeting `id`'s summary, saved in
    /// its file; `text` is the item's task as the asker saw it, and a different one there now
    /// refuses it. Refused while the meeting is written up.
    #[serde(rename = "meeting.tick")]
    MeetingTick {
        id: String,
        index: u32,
        text: String,
        done: bool,
    },
    /// Rewrite the action items of each meeting summarized before items said who does them and
    /// by when, from its saved summary, on Gemma on this computer; replying when all are done
    /// ([`TasksRewritten`]). Run once, by `utter meeting tasks`.
    #[serde(rename = "meeting.tasks")]
    MeetingTasks,
    /// The meeting folders, A to Z ([`Folder`]).
    #[serde(rename = "folders.list")]
    FoldersList,
    /// Rename the folder `name` (matched ignoring case) to `new_name` ([`Folder`]).
    #[serde(rename = "folders.rename")]
    FoldersRename { name: String, new_name: String },
    /// Delete the folder `name` and its series rules; answers how many meetings were left with
    /// no folder.
    #[serde(rename = "folders.delete")]
    FoldersDelete { name: String },
    /// Follow the meeting being recorded or written up: [`LiveEvent`] progress lines until its
    /// write-up ends or `utter` disconnects. With `levels`, also each side's audio level about
    /// ten times a second while it records.
    #[serde(rename = "meeting.live")]
    MeetingLive {
        #[serde(default)]
        levels: bool,
    },
    /// Add a line to the recording meeting's notes. With none recording, keep it for the next
    /// meeting, or for the calendar event `event` when one is named.
    #[serde(rename = "meeting.note")]
    MeetingNote {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        event: Option<String>,
    },
    /// Add a line to the notes of meeting `id`, typed on its live view. Accepted while it
    /// records, stops and is written up; refused once its write-up has ended.
    #[serde(rename = "meeting.note_for")]
    MeetingNoteFor { id: String, text: String },
    /// Answer `question` from what has been said so far in the meeting recording now, on the
    /// summary model; the answer is the text to show. Nothing is saved.
    #[serde(rename = "meeting.ask")]
    MeetingAsk { question: String },
    /// The calendar's next meetings ([`Calendar`]).
    #[serde(rename = "calendar.next")]
    CalendarNext,
    /// The calendar accounts signed in to on Windows, Google Calendar and Outlook
    /// ([`CalendarAccount`]); none on the Mac, which reads macOS Calendar.
    #[serde(rename = "calendar.accounts")]
    CalendarAccounts,
    /// Signs in to `provider` (`google`, `microsoft`) in the browser, reading calendars only, and
    /// answers its [`CalendarAccount`] once the browser comes back; refused on the Mac.
    #[serde(rename = "calendar.connect")]
    CalendarConnect { provider: String },
    /// Forgets `provider`'s sign-in, or stops a `calendar.connect` waiting for the browser;
    /// answers its [`CalendarAccount`].
    #[serde(rename = "calendar.disconnect")]
    CalendarDisconnect { provider: String },
    /// Removes the last note kept for the next meeting; refused while one records.
    #[serde(rename = "meeting.note_undo")]
    MeetingNoteUndo,
    /// A day's note ([`DayNote`]): `today`, `yesterday` or `YYYY-MM-DD`; today when none.
    #[serde(rename = "note.get")]
    NoteGet {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        date: Option<String>,
    },
    /// Write a day's note whole; an empty one deletes its file. `was` is the note `text` was
    /// typed over: a line added since is kept under it, and the answer has both.
    #[serde(rename = "note.set")]
    NoteSet {
        date: String,
        text: String,
        was: String,
    },
    /// Add a line at the end of a day's note; today when no day is named.
    #[serde(rename = "note.add")]
    NoteAdd {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        date: Option<String>,
    },
    /// Show the note pop-up on today's note.
    #[serde(rename = "note.open")]
    NoteOpen,
    /// Open Terminal on `claude auth login`, to sign Claude Code in again for summaries on the
    /// Claude plan.
    #[serde(rename = "claude.login")]
    ClaudeLogin,
    /// The stats: words, dictations, latency, apps, streak.
    #[serde(rename = "stats")]
    Stats,
    /// Show the recording overlay with fake levels for ten seconds, or hide it.
    #[serde(rename = "debug.overlay")]
    DebugOverlay { show: bool },
    /// Show one of the banners, as a dictation would.
    #[serde(rename = "debug.notice")]
    DebugNotice { kind: String },
    /// Counts of how each watch for a correction ended ([`CorrectionCounts`]).
    #[serde(rename = "debug.corrections")]
    DebugCorrections,
    /// The app log's lines after byte `after` of its file, or its last lines when none is given
    /// ([`LogTail`]); the debug window asks again with the `offset` answered to follow it.
    #[serde(rename = "debug.log")]
    DebugLog {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "specta", specta(type = Option<f64>))]
        after: Option<u64>,
    },
    /// Open the window on `page` (`dictation`, `meeting`, `meetings`, `writing`, `setup`), or the
    /// debug window (`debug`). A page it does not have is refused.
    #[serde(rename = "window.open")]
    WindowOpen { page: String },
}

/// Keys pressed for `utter keys capture`: the name settings.toml takes for them, and how the OS
/// shows them. Both `None` before a key is pressed or when cancelled; `name` is `None` for keys
/// no settings name can represent exactly.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyCaptured {
    pub name: Option<String>,
    pub shown: Option<String>,
}

/// The models the cloud provider in settings.toml lists, and the one its `cloud_model` names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudModels {
    pub provider: String,
    pub models: Vec<String>,
    pub chosen: String,
}

/// Launch at login as the OS reports it: `on`, `off`, `needs approval` (macOS waits for the
/// person in System Settings ▸ Login Items) or `unavailable` (a macOS build outside its bundle).
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Login {
    pub state: String,
}

/// Whether a new version of Utter is out, as `update.status` answers.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewVersion {
    /// The version running, `0.2.722`.
    pub version: String,
    /// The newer one that is out, when the last check found one.
    pub available: Option<String>,
}

/// One meeting, as `meeting.show` and `meeting.transcribe` answer: its id, the saved record,
/// and the Markdown file written beside it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Meeting {
    pub id: String,
    pub record: Value,
    pub markdown: String,
    /// The name of the folder it is filed in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

/// What `meeting.gists` answers: how many meetings without a gist got one, how many replies
/// were not a gist, and how many were left as they were because they were being written up or
/// changed meanwhile.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GistsWritten {
    pub written: u32,
    pub unreadable: u32,
    pub busy: u32,
}

/// A meeting `meeting.search` found: its id, title and start (Unix ms), and a short quote
/// around where a searched word is, when one is outside the title.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingHit {
    pub id: String,
    pub title: String,
    #[cfg_attr(feature = "specta", specta(type = specta_typescript::Number))]
    pub started_ms: i64,
    pub quote: Option<String>,
}

/// What `meeting.tasks` answers: how many meetings had their action items rewritten, how many
/// replies did not give them back whole, and how many were left as they were because they were
/// being written up or changed meanwhile.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TasksRewritten {
    pub written: u32,
    pub unreadable: u32,
    pub busy: u32,
}

/// A meeting folder, as `folders.list` answers.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    pub id: String,
    pub name: String,
    /// How many meetings are filed in it.
    pub meetings: u32,
    /// The calendar series whose later meetings go into it.
    pub series: Vec<String>,
}

/// A dictation's recording, as `history.audio` answers: its path, `None` when none is kept.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recording {
    pub id: String,
    pub path: Option<String>,
}

/// A meeting's recording, as `meeting.audio` answers: the path of your side's half and of the
/// far side's, each `None` when it is not kept.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeetingAudio {
    pub id: String,
    pub mic: Option<String>,
    pub system: Option<String>,
}

/// The words `history.copy` put on the clipboard.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryText {
    pub id: String,
    pub text: String,
}

/// Counts of how each watch for a correction after a paste ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorrectionCounts {
    /// Each way a watch ended (`learned`, `targetExposesNoText`, …), most frequent first.
    pub reasons: Vec<ReasonCount>,
    /// Apps no longer watched because they too often exposed no text to read.
    pub not_watched: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasonCount {
    pub reason: String,
    pub count: u64,
}

/// A day's note, as `note.get`, `note.set` and `note.add` answer.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayNote {
    /// `2026-11-29`.
    pub date: String,
    /// Whether the day is today.
    pub today: bool,
    pub text: String,
}

/// What `calendar.next` answers: whether Utter may read the calendar, and the meetings not
/// over yet, soonest first.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Calendar {
    pub access: CalendarAccess,
    pub events: Vec<CalendarEvent>,
}

/// Whether Utter may read the calendar.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarAccess {
    /// Allowed on the Mac; on Windows, at least one account connected.
    Granted,
    /// Never asked: `utter doctor` asks. On Windows, no account connected yet.
    NotAsked,
    /// Turned off in System Settings, or add-only. On Windows, every sign-in expired.
    Denied,
    /// No calendar can be read: on Windows, a build with no client ID for either account.
    Unsupported,
}

/// A calendar account Utter signs in to on Windows, as Settings lists it.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarAccount {
    /// `google` or `microsoft`, as `calendar.connect` takes it.
    pub provider: String,
    /// "Google Calendar", "Outlook".
    pub name: String,
    pub state: CalendarAccountState,
}

/// Where a calendar account's sign-in stands.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarAccountState {
    Connected,
    NotConnected,
    /// The provider refused the kept sign-in: connect again.
    Expired,
    /// This build has no client ID for the provider, so it cannot sign in.
    NotSetUp,
}

/// One calendar meeting (one occurrence of a repeating one).
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarEvent {
    /// The occurrence's id, which `meeting.note` takes.
    pub id: String,
    pub title: String,
    /// Unix milliseconds.
    #[cfg_attr(feature = "specta", specta(type = specta_typescript::Number))]
    pub start_ms: i64,
    #[cfg_attr(feature = "specta", specta(type = specta_typescript::Number))]
    pub end_ms: i64,
    /// The others invited, by name or address.
    pub attendees: Vec<String>,
    /// The call's address, when the event's URL, location or notes hold one.
    pub link: Option<String>,
    /// The call's service: Zoom, Google Meet, Microsoft Teams, Webex, Jitsi Meet.
    pub service: Option<String>,
    /// The calendar it is on.
    pub calendar: Option<String>,
}

/// What `meeting.live` streams, one per progress line.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum LiveEvent {
    /// The meeting followed: sent first.
    Meeting {
        id: String,
        title: String,
        app_name: Option<String>,
        /// When it started, in the app's local time.
        started: String,
        recording: bool,
        /// Seconds recorded so far.
        #[cfg_attr(feature = "specta", specta(type = specta_typescript::Number))]
        seconds: f64,
    },
    /// A finished line: `side` is `you` or `them`, `at` seconds into the meeting; `name` is who
    /// the call window showed saying a `them` line, when it clearly showed one person.
    Line {
        side: String,
        #[cfg_attr(feature = "specta", specta(type = specta_typescript::Number))]
        at: f64,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// The words `side` is saying now; empty when they stopped.
    Saying { side: String, text: String },
    /// The warnings about the recording now; empty when none is left.
    Warnings { texts: Vec<String> },
    /// Live transcription is off; the recording goes on.
    Off { reason: String },
    /// A note added to the meeting, `at` seconds into it; `None` for one written before it
    /// started.
    Note {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<f64>,
    },
    /// Each side's audio level now, 0 to 1, as the overlay's meter shows it. Sent only to a
    /// follower that asked for levels, while the meeting records.
    Levels {
        #[cfg_attr(feature = "specta", specta(type = specta_typescript::Number))]
        you: f32,
        #[cfg_attr(feature = "specta", specta(type = specta_typescript::Number))]
        them: f32,
    },
    /// The recording stopped after `seconds`.
    Stopped {
        #[cfg_attr(feature = "specta", specta(type = specta_typescript::Number))]
        seconds: f64,
    },
    /// The transcript and write-up are being made.
    Transcribing,
    /// Done: the meeting as Markdown.
    Done { markdown: String },
    /// Not transcribed, and why.
    Failed { reason: String },
}

/// One progress line of a long job: `{"v":39,"progress":…,"token":"…"}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgressLine {
    pub v: u32,
    pub progress: Value,
    /// The app's socket token, added by the socket as the line is sent; `utter` ignores lines
    /// without it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token: String,
}

/// Why a request failed, for `utter` to act on; the error message is for the person.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// The request's `v` is not [`VERSION`].
    Version,
    /// The request could not be parsed.
    BadRequest,
    /// The app refused or could not do it.
    Failed,
}

/// What sees to a refusal, where one button does.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Fix {
    /// Turning the microphone on for Utter, on the OS's own page.
    AllowMicrophone,
    /// Asking again, once what was in the way is gone.
    TryAgain,
}

/// A reply: `{"v":39,"ok":true,"data":…,"token":"…"}` or
/// `{"v":39,"ok":false,"kind":"failed","error":"…","token":"…"}`.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub v: u32,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "specta", specta(type = Option<specta_typescript::Unknown>))]
    pub data: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ErrorKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// What sees to the error, for the window's button; most have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<Fix>,
    /// The app's socket token, added by the socket as the reply is sent; `utter` ignores
    /// replies without it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token: String,
}

impl Reply {
    pub fn done(data: impl Serialize) -> Self {
        Self {
            v: VERSION,
            ok: true,
            data: serde_json::to_value(data).ok(),
            kind: None,
            error: None,
            fix: None,
            token: String::new(),
        }
    }

    pub fn failed(kind: ErrorKind, error: impl Into<String>) -> Self {
        Self {
            v: VERSION,
            ok: false,
            data: None,
            kind: Some(kind),
            error: Some(error.into()),
            fix: None,
            token: String::new(),
        }
    }
}

/// What `utter status` shows.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// The app's version and commit (`version::LINE`).
    pub version: String,
    pub pid: u32,
    pub settings_file: String,
    /// The log file the app writes; `None` when it could not open one.
    #[serde(default)]
    pub log_file: Option<String>,
    /// The chosen speech model's id; `None` until one is chosen.
    pub model: Option<String>,
    /// Whether the chosen model's files are on this computer.
    pub model_installed: bool,
    pub language: String,
    /// The microphone's id, or `system` for the system default; `None` for the built-in one.
    pub microphone: Option<String>,
    /// The microphone for display, with the one used now: "built-in · MacBook Pro Microphone",
    /// "AirPods", "AirPods · not connected, using MacBook Pro Microphone". `None` from an older
    /// app.
    #[serde(default)]
    pub microphone_shown: Option<String>,
    /// `off`, `local` or `cloud (<provider>)`.
    pub cleanup: String,
    /// Whether the shortcuts are being listened for.
    pub listening: bool,
    /// What is wrong now: a setting not used, the shortcuts not heard.
    pub problems: Vec<String>,
}

/// A microphone.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mic {
    /// What `microphone` in settings.toml takes.
    pub id: String,
    pub name: String,
    pub is_default: bool,
    /// The computer's own microphone.
    #[serde(default)]
    pub built_in: bool,
    /// Whether dictation and meetings use it now: the one settings.toml names, the system
    /// default, or the built-in one when none is named or the named one is not connected.
    pub chosen: bool,
    /// False for the one settings.toml names while the OS does not list it; it is then shown
    /// by its last known name, or by its id.
    #[serde(default = "yes")]
    pub connected: bool,
}

/// Describes a chosen microphone that is not connected, and the one used instead: "AirPods ·
/// not connected, using MacBook Pro Microphone".
pub fn not_connected(name: &str, used: Option<&str>) -> String {
    match used {
        Some(used) => format!("{name} · not connected, using {used}"),
        None => format!("{name} · not connected"),
    }
}

/// A model `utter models` lists.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub label: String,
    pub detail: String,
    #[cfg_attr(feature = "specta", specta(type = specta_typescript::Number))]
    pub size_mb: f64,
    /// Whether it is on this computer: downloaded, or a copy found elsewhere (`found_at`).
    pub installed: bool,
    /// Whether the one here is an earlier package, which `models.pull` replaces.
    #[serde(default)]
    pub update: bool,
    /// Whether it can be downloaded now; `false` for one not published yet.
    #[serde(default = "yes")]
    pub downloadable: bool,
    /// A copy found outside the models folder, imported when it is used.
    #[serde(default)]
    pub found_at: Option<String>,
    /// Whether settings.toml's `model` names it.
    pub chosen: bool,
    /// `speech` (dictation's model, chosen in settings.toml), `speech detection` and `speaker
    /// separation` (meetings'), `meeting words`, `meeting summary` or `cleanup`.
    pub purpose: String,
}

/// What `models.suggest` answers: the speech model to start with, before one is chosen, and the
/// cleanup model.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSuggestion {
    /// Its id in `utter models list`.
    pub id: String,
    pub label: String,
    /// Why it suits, in words: "Utter's own, for Hindi and English together".
    pub why: String,
    /// The recommended cleanup model's id; `None` until the published list was fetched once.
    #[serde(default)]
    pub cleanup: Option<String>,
}

/// Serde default for boolean fields older apps did not send: true.
fn yes() -> bool {
    true
}

/// What `models.catalog` and `models.reload` answer.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelsCatalog {
    /// When the published list was last fetched, in milliseconds since 1970; `None` before the
    /// first fetch.
    pub fetched_ms: Option<f64>,
    /// The cleanup models added in Settings, in the order they were added.
    pub added: Vec<AddedCleanupModel>,
    /// How the helper can run an added model, in the order offered.
    pub runtimes: Vec<ModelChoice>,
    /// The prompts an added model can have been trained on, in the order offered.
    pub prompts: Vec<ModelChoice>,
}

/// A cleanup model added in Settings, as settings.toml keeps it.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddedCleanupModel {
    pub id: String,
    pub name: String,
    pub detail: String,
    /// Its file's name in the models folder.
    pub file: String,
    #[cfg_attr(feature = "specta", specta(type = specta_typescript::Number))]
    pub size_mb: f64,
    /// A [`ModelChoice`]'s `name` from `runtimes`.
    pub runtime: String,
    /// A [`ModelChoice`]'s `name` from `prompts`.
    pub prompt: String,
    /// Its drafter's file name in the models folder, if it has one.
    pub drafter: Option<String>,
    /// Whether another model, added or published, uses the same drafter file.
    #[serde(default)]
    pub drafter_shared: bool,
}

/// A runtime or prompt an added model can have: its name in settings.toml, its label, and one
/// line on what it is.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelChoice {
    pub name: String,
    pub label: String,
    pub about: String,
}

/// What `models.inspect` answers: a model file's name, size and SHA-256.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelFile {
    pub path: String,
    pub file: String,
    #[cfg_attr(feature = "specta", specta(type = specta_typescript::Number))]
    pub size_mb: f64,
    pub sha256: String,
}

/// Progress of a model download.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PullProgress {
    #[cfg_attr(feature = "specta", specta(type = specta_typescript::Number))]
    pub done_mb: f64,
    #[cfg_attr(feature = "specta", specta(type = specta_typescript::Number))]
    pub total_mb: f64,
}

/// One line of `utter doctor`.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    /// What was found, in plain words, as the window shows it.
    pub detail: String,
    /// The `utter` command that fixes it, shown by the terminal after the detail; the window
    /// has its own buttons instead.
    pub hint: Option<String>,
    /// Whether dictation cannot work until this is fixed, as [`mark_blocking`] decides, so
    /// every page counts the same things to fix.
    pub blocks_dictation: bool,
}

impl Check {
    pub fn new(name: &str, ok: bool, detail: impl Into<String>) -> Self {
        Self {
            name: name.to_owned(),
            ok,
            detail: detail.into(),
            ..Self::default()
        }
    }

    /// Adds the `utter` command that fixes it.
    #[must_use]
    pub fn hinted(self, hint: impl Into<String>) -> Self {
        Self {
            hint: Some(hint.into()),
            ..self
        }
    }

    /// The detail and the fixing command, as the terminal shows them.
    pub fn said(&self) -> String {
        match &self.hint {
            Some(hint) => format!("{}; {hint}", self.detail),
            None => self.detail.clone(),
        }
    }
}

/// The doctor checks dictation needs to pass, in the order a first run meets them.
pub const NEEDED_FOR_DICTATION: [&str; 5] = [
    "microphone access",
    "accessibility",
    "speech model",
    "shortcuts",
    "microphone",
];

/// Marks each failing check that dictation needs as blocking. A failing `shortcuts` check is
/// not marked while Accessibility (which shortcuts need) fails, so one fix is counted once.
pub fn mark_blocking(checks: &mut [Check]) {
    let accessibility = checks
        .iter()
        .any(|check| check.name == "accessibility" && !check.ok);
    for check in checks {
        check.blocks_dictation = !check.ok
            && NEEDED_FOR_DICTATION.contains(&check.name.as_str())
            && !(accessibility && check.name == "shortcuts");
    }
}

/// How many things to fix before dictation works: the checks [`mark_blocking`] marked.
pub fn to_fix(checks: &[Check]) -> usize {
    checks.iter().filter(|check| check.blocks_dictation).count()
}

/// The summary line for the checks, also used as Setup's heading in the window.
pub fn fix_line(to_fix: usize) -> String {
    match to_fix {
        0 => "Ready to dictate.".to_owned(),
        1 => "1 thing to fix.".to_owned(),
        n => format!("{n} things to fix."),
    }
}

/// What `key.set`, `key.rm` and `key.status` answer.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyDone {
    pub provider: String,
    /// The address the key is stored under.
    pub address: String,
    pub saved: bool,
}

/// What `config.set` answers: the key and its value as the file now holds it.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigSet {
    pub key: String,
    /// `None` when the setting is now empty and left out of the file.
    #[cfg_attr(feature = "specta", specta(type = Option<specta_typescript::Unknown>))]
    pub value: Option<Value>,
}

/// What `debug.log` answers: the log file, the lines read, and where to read on from.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogTail {
    pub file: String,
    pub lines: Vec<String>,
    /// The byte the next `debug.log` reads after.
    #[cfg_attr(feature = "specta", specta(type = specta_typescript::Number))]
    pub offset: u64,
}

/// What a setting takes, as `config.choices` answers.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingChoices {
    pub key: String,
    /// The values offered in a list, beside which some settings take others (a hold key
    /// pressed, a model file); `None` for a switch, a number or typed text.
    pub choices: Option<Vec<String>>,
    /// What it takes, as `utter config set` prints it: `on | off`, `fast | accurate`.
    pub takes: String,
    /// Its value until it is changed, as `config.get` answers it; `None` for one left empty.
    #[cfg_attr(feature = "specta", specta(type = Option<specta_typescript::Unknown>))]
    pub default: Option<Value>,
}

/// How far Claude Code or Claude Desktop reaches Utter, as `agents.list` answers.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLink {
    /// `Claude Code` or `Claude Desktop`.
    pub name: String,
    /// `on` (everywhere), `some folders`, `off`, or `absent` (not on this computer).
    pub link: String,
}

/// What `config.replace` answers: the parts of the new text that were not used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigReplace {
    pub problems: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_accessibility_is_one_thing_to_fix_not_two() {
        let mut checks = vec![
            Check::new("accessibility", false, "not allowed"),
            Check::new("shortcuts", false, "not listening"),
            Check::new("calendars", false, "not allowed"),
            Check::new("speech model", true, "nemotron"),
        ];
        mark_blocking(&mut checks);
        assert_eq!(to_fix(&checks), 1);
        assert!(
            !checks[2].blocks_dictation,
            "calendars do not stop a dictation"
        );
        checks[0].ok = true;
        mark_blocking(&mut checks);
        assert_eq!(to_fix(&checks), 1);
        assert!(checks[1].blocks_dictation);
    }

    #[test]
    fn the_terminal_shows_the_command_after_the_words() {
        let check = Check::new("speech model", false, "x is not downloaded")
            .hinted("`utter models pull x`");
        assert_eq!(check.said(), "x is not downloaded; `utter models pull x`");
        assert_eq!(Check::new("log", true, "here").said(), "here");
    }

    #[test]
    fn requests_read_as_the_guide_writes_them() {
        let request: Request = serde_json::from_str(
            r#"{"v":39,"cmd":"config.set","args":{"key":"language","value":"en"}}"#,
        )
        .expect("reads");
        assert_eq!(
            request.command,
            Command::ConfigSet {
                key: "language".into(),
                value: "en".into()
            }
        );
        let status = serde_json::to_string(&Request::new(Command::Status)).expect("writes");
        assert_eq!(status, r#"{"v":39,"cmd":"status"}"#);
        let pull = serde_json::to_string(&Request::new(Command::ModelsPull {
            id: "m".into(),
            onboarding: false,
        }))
        .expect("writes");
        assert_eq!(pull, r#"{"v":39,"cmd":"models.pull","args":{"id":"m"}}"#);
        let start = serde_json::to_string(&Request::new(Command::MeetingStart {
            follows: true,
            title: None,
        }))
        .expect("writes");
        assert_eq!(
            start,
            r#"{"v":39,"cmd":"meeting.start","args":{"follows":true}}"#
        );
        // A start named after a calendar event carries its title.
        let named: Request = serde_json::from_str(
            r#"{"v":39,"cmd":"meeting.start","args":{"title":"Weekly sync"}}"#,
        )
        .expect("reads");
        assert_eq!(
            named.command,
            Command::MeetingStart {
                follows: false,
                title: Some("Weekly sync".into())
            }
        );
        // A note without the optional `event` field still reads.
        let note: Request =
            serde_json::from_str(r#"{"v":39,"cmd":"meeting.note","args":{"text":"agenda"}}"#)
                .expect("reads");
        assert_eq!(
            note.command,
            Command::MeetingNote {
                text: "agenda".into(),
                event: None
            }
        );
        let next = serde_json::to_string(&Request::new(Command::CalendarNext)).expect("writes");
        assert_eq!(next, r#"{"v":39,"cmd":"calendar.next"}"#);
        // A speaker named.
        let name: Request = serde_json::from_str(
            r#"{"v":39,"cmd":"meeting.name","args":{"id":null,"label":2,"name":"Asha"}}"#,
        )
        .expect("reads");
        assert_eq!(
            name.command,
            Command::MeetingName {
                id: None,
                label: 2,
                name: "Asha".into()
            }
        );
    }

    #[test]
    fn replies_leave_out_what_they_do_not_carry() {
        let done = serde_json::to_string(&Reply::done(1)).expect("writes");
        assert_eq!(done, r#"{"v":39,"ok":true,"data":1}"#);
        let failed =
            serde_json::to_string(&Reply::failed(ErrorKind::Failed, "no")).expect("writes");
        assert_eq!(
            failed,
            r#"{"v":39,"ok":false,"kind":"failed","error":"no"}"#
        );
    }
}
