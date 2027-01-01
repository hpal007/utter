# The command line: `utter` and the app

## Purpose

How Utter runs in the background with the overlay, a window and a command of
its own: the design, the process, the socket between them, the
commands, the config file, the first run, and the pitfalls.

## The design

The app:

- Utter runs as a background process. The dictation overlay shows only while
  something goes on; a window opens from the menu bar icon (a tray
  icon on Windows), when Utter is launched again (Finder, Spotlight, a second
  launch on Windows) and at launch while a dictation could not start. It
  has Dictation and Meetings under a tab bar and Settings, with Writing in it,
  over them; `utter` opens it on any of them (`window.open`, `setup` for Settings), and on the debug window. It asks Utter through
  `ask`, which takes this socket's
  requests and answers them with the same code, so the window and `utter`
  never disagree. The icon's menu asks through the same code too.
- Settings are in `settings.toml`, edited by hand or with `utter config`.
  Shortcuts are written as key names.
- One command talks to the running process over a local socket. Plain text by
  default, `--json` for scripts.
- A dictation shows as a circle that rises from the bottom of the screen and,
  with TinyASR-Utter set to English only, opens into a pill with the words as
  they are spoken; a recording meeting as the same circle with its time in it, and nothing shows
  while nothing goes on. Messages and questions come in a banner of Utter's own at the top right.
- `dictation_sounds` (on by default) plays a short sound once the microphone
  listens and another once it has closed. A dictation thrown away plays no
  second sound.
- `check_for_updates` (on by default) asks GitHub at launch and once a day
  whether a newer release is out; the menu bar and Settings then say so.
  Nothing is downloaded, and the request carries nothing of yours.
- `ask_to_record_calls` (on by default) offers a call for recording in the
  banner when a call app or a browser meeting room takes the microphone. On
  Windows a browser meeting is found by its window's title, so only Google
  Meet, in the tab in front. While it is on, a recording started during a call,
  from the offer, the menu bar, the window, `utter meeting start` or the MCP
  tool, stops when the call ends, as does one started by joining from the
  calendar. One started with no call in progress runs until it is
  stopped, whatever calls come and go.
- `delete_meeting_audio_after` and `delete_dictation_audio_after` (`never`
  by default, or `thirty_days`) delete audio older than that for good, at
  launch, once a day and when either changes: a meeting's two halves (its
  record notes `audioDeletedAt`; a meeting recording, transcribed or having
  its summary written is skipped), and a dictation's recording in History.
  The words stay; `meeting.audio` and Transcribe again then refuse, saying why.
- Models are picked one by one: `model` for dictation and `meeting_model`
  for meetings, each on its own, then `cleanup` with `cleanup_model` and
  `meeting_summary`. Before a speech model is chosen, Utter suggests its
  own, TinyASR-Utter (`utter_common::suggest`). It never picks one on its own.
- `cleanup_model` (none until chosen; also read from the old key
  `cleanup_model_file`) is `utter-dictation-cleanup`, the recommended cleanup
  model, or the id of another the list on Hugging Face offers (`utter models
  list`), or a GGUF file's path.
- `meeting_model` (none until chosen) reads a meeting's words after the call;
  `meeting_summary` (`off`, `cloud` or `gemma-4-e4b`) writes its title,
  summary and action items at the cleanup's cloud provider or with
  Gemma 4 E4B on this Mac, once `utter models pull gemma-4-e4b` has
  downloaded it.
- The overlay is plain TypeScript, no framework.
- No full-screen terminal interface: the pages are the window's, and `utter`
  alone opens it. On a meeting's write-up a click on a name names a far-side
  speaker as `meeting.name` does, from the names offered (those invited) or one
  typed.
- People use Utter from the window; the `utter` command is for scripts and
  power users.

The command:

- The command is `utter`, a binary of its own (`crates/utter-cli`), with no
  Tauri, webview, audio or speech code. The app is Utter, the crate
  `utter-app`. Its bundle id is `com.harishchandrapal.utterx`, kept from an
  earlier name because a new id would make macOS ask for every permission
  again and would move every data folder.
- Why not one binary: the app is a Windows GUI program (`main.rs`,
  `windows_subsystem = "windows"`), which has no console to print to, and
  `cmd.exe` does not wait for it; every run of the app binary is a second
  launch to the single-instance plugin; and a lookup would load Tauri,
  sherpa-onnx and the audio code to print one line.
- Anything that needs the app's own identity (permissions, the keychain) or
  its state goes through the socket; the CLI reads only plain files itself.

The plumbing:

- `utter` parses its arguments with `clap` 4.6.10 and `derive`.
- The socket is `interprocess` 2.4.11 on both OSes, blocking, no `tokio`
  feature: a named pipe with an owner-only security descriptor on Windows, a
  Unix socket in the user's private temp folder on the Mac.
- Settings are `settings.toml`, snake_case, read with `toml` 1.2.3 and written
  with `toml_edit` 0.25.21 so comments survive.
- An edit made by hand is seen by the file's modified time and size, every 2 s
  and before each request; no `notify`.
- `utter` rides in the Mac bundle's `Contents/MacOS/` as a Tauri external
  binary, signed with it, and is put on the PATH by a symlink in
  `~/.local/bin` the README names; on Windows it sits next to `utter-app.exe`
  and the installer adds it.
- Shortcuts are written by key name under `[shortcuts]`, as the recorder would
  record those keys.
- `utter` sends an API key only after the app answers `hello` with the token
  in this account's `socket-token` file; every line from the app
  carries that token, and `utter` believes no line without it.

## The shape

```
 utter (CLI, short-lived) ──socket──►  Utter (background, Tauri)
                                          ├─ hotkeys, audio, speech, cleanup, delivery
                                          ├─ History, dictionary, meetings
                                          ├─ permissions and the keychain (its own identity)
                                          ├─ overlay windows, and the window
                                          │    whose `ask` runs these same answers
                                          └─ settings.toml (owner of writes)
```

`crates/utter-common` holds what both programs share: the settings model
(`specta` is a feature only the app turns on), `settings.toml` reading and
writing (`settings/file.rs`), the folders and socket address (`paths.rs`), the
protocol (`protocol.rs`) and the socket (`socket.rs`). The app keeps a thin
`settings.rs` (the store in memory, the OS's default keys) and `control.rs`
(the socket server, the apply step, the edit watcher); `answers.rs` answers
the requests about History, the dictionary, meetings and the stats `utter debug` shows.

### The process

- One background process: the Tauri app, with the overlay's windows, the window and the
  debug window while they are open, and the note pop-up. On the Mac it is a signed bundle
  (`LSUIElement`), so Accessibility and the microphone grant stick
  ([packaging.md](packaging.md)). It is an Accessory app from launch, with
  Tauri's default menu off, and a Regular one with a Dock icon and
  menus only while the window or the debug window is open.
- `utter start` launches it if it is not running; `utter stop` asks it to
  quit, as Quit in the window's menu does. Launch at login is the OS's own state, not a
  settings field: `utter login on|off|status`.
- **On the Mac, `start` goes through Launch Services** (`open` on the bundle),
  never by running `Contents/MacOS/utter-app` from the shell. Started from a
  shell, the Mac counts the terminal as the app asking, and Accessibility and
  the microphone are granted to the terminal, not to Utter.
- The CLI belongs to the bundle it sits in: it takes the identifier (and so
  the data folder and socket) from that bundle's `Info.plist`, following its
  own symlink, else `UTTER_IDENTIFIER`, else the release app's. So a dev
  bundle's `utter` talks to `Utter Dev` and a release one to `Utter`.
  Outside a bundle (a dev build in `target/`) `utter start` says to open the
  app; everything else works. On Windows it starts the `utter-app.exe` next to it.
- The single-instance plugin turns a second launch into the window opening in
  the running copy. Its socket on macOS is in `/tmp`, shared by every user of the
  computer, so the app also holds a lock on `running.lock` in the user's own data
  folder (`one_copy.rs`), and a copy that cannot take it ends before it opens a file.

### The link between `utter` and the process

- A local socket through `interprocess`. Mac: `<identifier>.sock` in
  the user's private temp folder (`confstr(_CS_DARWIN_USER_TEMP_DIR)`, mode
  0700), about 50 bytes; the data folder's path would already take 91 of
  `sun_path`'s 104. The app refuses a folder others can open and a path past
  `sun_path`. Windows: the pipe `\\.\pipe\<identifier>.<USERNAME>` (pipe names
  are shared by every user of the computer), the name's characters other than
  ASCII letters, digits, `-` and `_` written `.<hex>.`, so every user name gets
  its own pipe; DACL `D:P(A;;GA;;;OW)`. No other user can connect. Pipes have no
  read timeouts, so `utter` waits for each reply line on a thread of its own.
- One request, one reply, newline-delimited JSON:
  `{"v":39,"cmd":"config.set","args":{"key":"language","value":"en"}}` →
  `{"ok":true,"data":...}` or `{"ok":false,"error":"..."}`. Long jobs (a model
  download) stream progress lines until a final reply. `v` is the protocol
  version (`protocol::VERSION`); on a mismatch the app answers with its own and
  `utter` says to restart Utter. Every line from the app carries `"token"`,
  the one in its `socket-token` file.
- Each connection is answered on its own thread, with 10 s timeouts and a
  1 MiB line limit. `utter` waits as long as a download takes, 60 s for the
  doctor and a key (they ask the provider), 10 s otherwise.
- When nothing answers, `utter` says so and names `utter start`. Commands that
  need no running process read plain files directly: `config get`,
  `config path`, `debug log`, and `doctor`'s file checks (the model file, the
  config reads).
- **Permissions and keys are the app's.** `AXIsProcessTrusted` and the
  microphone check report the calling process's own grants
  (`permissions/macos.rs`), so `doctor` asks the app for them; with the app
  not running it says so instead of guessing. `key set` sends the key over the
  socket and the app stores it, so the keychain entry is the app's (stored by
  the CLI, the Mac may ask before the app can read it).

The requests, by area (`utter_common::protocol::Command`):

| Area | Requests |
|---|---|
| The app | `status`, `stop`, `hello`, `config.set`, `config.get` (every setting, each shortcut as the key in effect, for the window), `config.choices` (what each takes and its default, for the window), `config.replace`, `login.status`, `login.set`, `update.status` and `update.open` (the newer release and its page, for the window), `claude.login` (Terminal, or a console window on Windows, opened on `claude auth login`, for summaries on the Claude plan once its sign-in expired), `window.open {page}` (the window on a page, or the debug window; a page it does not have is refused), `agents.list`, `agents.connect {name}` (Claude Code or Claude Desktop through `utter mcp`) |
| Day notes | `note.get {date?}` and `note.add {text, date?}` (`today`, `yesterday` or `YYYY-MM-DD`; today when none; a `DayNote {date, today, text}`), `note.set {date, text, was}` (the whole note, typed over it as it `was`: a line added since is kept under it; empty deletes its file), `note.open` (the pop-up on today's note) |
| Settings | `mics`, `keys.capture`, `models.list`, `models.pull` (progress `{done_mb,total_mb}` every 250 ms; `utter` going away cancels it, keeping the partial file to resume; with `onboarding` it goes on and the model is put in use once it is in), `models.stop {id}` (Settings' Stop: ends that pull and deletes what it downloaded), `models.rm`, `models.cloud`, `models.suggest` (the speech model to start with, `{id,label,why}`, and the recommended cleanup model's id, `cleanup`), `doctor {open, only}` (`only`: that check's permission alone), `key.set`, `key.rm`, `key.status` (whether one is saved; never the key), `calendar.accounts`, `calendar.connect {provider}` and `calendar.disconnect {provider}` (Windows: Google Calendar and Outlook signed in to in the browser, answered once it comes back; disconnect also stops a sign-in waiting) |
| History | `history.list`, `show`, `rm`, `clear`, `export`, `retry`, `clean_again`, `audio`, `copy` |
| Words | `words.list`, `add`, `rm`, `snippet_add`, `snippet_rm`, `import`, `export` |
| Meetings | `meeting.status` (with `nextNotes`), `start {follows}`, `stop`, `list`, `show`, `writeup {id}` (a meeting written up as the window shows it), `transcribe`, `live {levels}`, `note`, `note_for {id}`, `note_undo`, `name {id, label, name}` (a far-side speaker named, an empty name takes it off; answers the write-up) |
| The rest | `stats`, `debug.overlay`, `debug.notice`, `debug.corrections`, `debug.log {after}` (the log's lines after a byte, for the debug window) |

The `--json` output is the app's camelCase types, with a local `recorded` time
added to History rows.

### Commands

| Command | Does |
|---|---|
| `utter` | Opens the window: on Meetings while a meeting records, else Dictation. `utter --page dictation\|meeting\|writing\|setup` opens it on a page, `--page onboarding` the first run's steps (`words` is Writing too, a section of Settings), and `--page meetings` on the list of meetings even while one records (the menu bar's "All meetings"). With `--json`: the help |
| `utter start` / `stop` / `status` | Runs, quits, and reports: running or not, model loaded, mic, cleanup engine, the log file, last error |
| `utter login on` / `off` / `status` | Launch at login |
| `utter doctor` | Every permission's state (Calendars too, for the next meeting in the menu bar; on Windows each calendar account's sign-in), mic, speech model file (with none chosen, the one that suits this computer and why), cleanup model or provider reachable; for a missing permission, opens that System Settings or Windows Settings page |
| `utter config get [key]` / `set key [value]` / `edit` / `path` | Reads and writes `settings.toml`; `get` writes what each setting takes after `#`, `set` with no value prints what the setting takes; `edit` opens `$EDITOR` and validates on save |
| `utter keys` | Lists the key names this OS accepts |
| `utter keys capture` | Records the next shortcut pressed and prints its name |
| `utter mics` | Lists microphones and their ids, marking the one dictation and meetings use, the built-in one and the system default, and the one chosen while it is not connected, with the one used instead |
| `utter models list` / `pull <id>` / `rm <id>` | Speech, VAD, speaker, cleanup and summary models, with sizes and a progress line while downloading |
| `utter models cloud` | The cloud provider's models, asked with the stored key; `*` marks `cloud_model` |
| `utter key set <provider>` / `rm` | Reads the API key from stdin and hands it to the app for the keychain |
| `utter history browse [-n N]` | The window on Dictation; with `--json` or not in a terminal, the newest `N` listed |
| `utter history list [-n N]` / `search <text>` / `show <id>` / `rm <id>` / `clear` / `export` | History; `show` prints heard, cleaned and delivered text, the changes, timings, and the recording's path; `export` writes the training dataset |
| `utter history retry <id>` / `clean-again <id>` | Hears the recording again with the chosen model and cleans it; cleans the words as heard again. Not offered on rewrite and transform rows from older versions |
| `utter history play <id>` / `copy <id>` | A dictation's actions: the recording played in the terminal (`afplay`, or .NET's `SoundPlayer` on Windows), the words on the clipboard |
| `utter words list` / `add` / `rm` / `snippet-add` / `snippet-rm` / `import` / `export` | The dictionary and snippets; `import` and `export` use the Words export format |
| `utter meeting start` / `stop` / `status` / `list` / `show` / `transcribe` / `live` | Meetings; `status` names a call holding the microphone; the transcript and summary are written as Markdown next to the record, `show` prints it, `transcribe` makes it again; `live` opens the window on Meetings, which follows the recording, its lines as they are said, notes and Stop, then its write-up |
| `utter meeting speakers [id]` / `name <number> <name…> [--meeting id]` / `name <number> --clear` | A meeting's speakers numbered, with their time, and who was invited; a far-side speaker named, or their name taken off |
| `utter meeting file <folder…> [--series] [--meeting id]` / `file --clear` / `file --no-series` | A meeting (the newest without `--meeting`) filed in a folder, a new name making the folder; `--series` sends later meetings of its calendar series there too (alone, into the folder it is in) (refused for a meeting not recorded in a calendar event); `--clear` takes it out of its folder; `--no-series` sends its series into no folder. `list` and `show` name a meeting's folder |
| `utter meeting ask <question>` | While a meeting records: answers the question from what has been said so far (its live lines, each with its time and side), on the model chosen for meeting summaries, naming the times it used; when the call is too long for the model (Gemma on this computer, past about 20 to 30 minutes), it reads the newest lines that fit and says from when. One question at a time; nothing is saved. Refused when no meeting records or no summary model is chosen |
| `utter meeting gists` | Run once: a gist (the line under a meeting's title in the list, which the summary writes beside its points) for each meeting summarized before the summary wrote one, from its saved title and key points, never the transcript, on Gemma on this computer whatever summary model is chosen; waits until all are written and says how many were, how many replies were not a gist (run it again for those) and how many were left because they were being written up. Refused when Gemma is not downloaded |
| `utter meeting tasks` | Run once: each action item of a meeting summarized before tasks said who does them and by when, rewritten from its saved key points and action items, never the transcript, on Gemma on this computer whatever summary model is chosen, into its task, who does it (You, a name or Speaker N) and the day it is due when the item says one (worked out from the meeting's day, never guessed); a ticked item stays as it is. Waits until all are done and says in how many meetings they were rewritten, how many replies did not give every task back (run it again for those) and how many were left because they were being written up. Refused when Gemma is not downloaded |
| `utter folders` / `rename <name> <new name…>` / `delete <name…>` | The meeting folders A to Z with their meetings and series; a folder renamed, its meetings staying in it; a folder deleted, its series rules with it, saying how many meetings were left with no folder. Names match ignoring case |
| `utter note [DATE]`, `utter note add <text> [--date DATE]`, `utter note open` | A day's note (today without a date; `today`, `yesterday` or `YYYY-MM-DD`) printed as written, a line added at its end, or the ⌥S pop-up opened on today's |
| `utter mcp [--dictations] [--writes]` | An MCP server on stdin and stdout for an agent on this computer: `list_meetings` (each meeting's gist, how many of its tasks are open, and its folder by name), `get_meeting` (its tasks by owner, each ticked or not with its due day; its transcript 300 lines at a time with `transcript`), `meeting_status`, `ask_meeting` (as `utter meeting ask`), `upcoming_meetings`, `list_words`, `get_note`, and with `--dictations` `search_dictations` and `get_dictation`; each asks the app as the commands here do, and Utter not running is the tool's answer; with `--writes` also `add_word`, `add_meeting_note`, `add_note` (a line at the end of a day's note), `name_speaker`, `start_meeting`, `stop_meeting` and `rewrite_meeting`, none that deletes. `claude mcp add utter -- utter mcp` adds it to Claude Code; the window's Settings (Connect, under Connections) adds it with `--writes` to Claude Code for every folder (through `claude mcp add --scope user`) and to Claude Desktop (in its `claude_desktop_config.json`, read when it starts). Once the app is updated under a running `utter mcp` and refuses it for an older protocol, it runs the `utter` now at its own path in its place (Unix `exec`, same stdin and stdout), which retries the call and tells the client its tools changed; it does so once per version, so a file still the old one gives the refusal |
| `utter debug` | The debug window: the stats (words, dictations, pace, apps, and latency per stage with p50, p90 and samples) over the log followed while you dictate or record: local times, the gap since the line before, each dictation and meeting marked, filters, search, scrolling back; `r` reads the stats again. With `--json` or not in a terminal it prints the stats |
| `utter debug overlay [on\|off]` / `notice <name>` | Shows a dictation's circle with made-up levels and words for ten seconds, held and then locked, or one of its banners |
| `utter debug corrections` | How correction watches ended and the apps no longer watched |
| `utter debug log [-n N] [-f]` | The end of the app's log file, read from the file, so it works with Utter stopped; `-f` follows it |

Every read takes `--json`. Exit codes: 0 done, 1 failed, 2 wrong arguments
(clap's own), 3 not running.

- **Ids.** `utter history show|rm|retry|clean-again` take an id or its start
  (the list's first eight characters).
- **Plain output fits the terminal.** Text breaks between words, never wider
  than 100 columns; a row's later lines stay under its text; a command in
  backticks stays on one line where it fits, and a long path breaks after a
  `/`. On a terminal that takes colour (not with `NO_COLOR`), `✓`, `✗` and the
  commands are in colour, the commands without their backticks. To a pipe each
  line stays whole and plain, for grep; `--json` is for scripts. clap wraps
  `--help` the same way (`wrap_help`).
- **No confirmations in the app.** Nothing in the app asks in a dialog
  (delete, clear, an export folder, an import file); the `utter` command is the
  ask: `history clear` asks on the terminal unless `--yes`, and with no
  terminal and no `--yes` it refuses. `models rm` deletes without asking and
  leaves the choice alone; `models pull` leaves it alone too and names the
  `config set` that chooses it.
- **Words** add or edit by the word itself (a word already there is edited);
  `rm` and `snippet-rm` take the word or command, or the id. `import` reads the
  file in `utter` and sends its text; `export` prints the file, or writes it.
- **`utter doctor`** checks microphone access, Accessibility, the shortcuts
  listening, the microphone, the speech model, cleanup (the local file, or the
  provider answering with the stored key), settings.toml and the log; it asks
  for a permission never asked and opens the settings page of a denied one
  (`--no-open` only reports). Each check prints `✓` or `✗`, each part of what
  it found on a line of its own, then "Ready to dictate and record." or how
  many things to fix. Exit 0 when all pass, 1 otherwise, 3 with Utter stopped
  (then it reports what the files say).
- **`utter key set <provider>`** reads the key from stdin with the terminal's
  echo off (on Windows `SetConsoleMode` without `ENABLE_ECHO_INPUT`, in
  `utter_common::console`; the hint to pipe the key in shows only where echo
  cannot be turned off), checks `hello`'s token, and the app checks
  the key at the provider before keeping it under the provider's address.
  `custom` uses `cloud_base_url`, so it needs `cloud_provider = "custom"` first.

### The log

`utter.log` in `paths::log_dir` (Tauri's `app_log_dir` rule,
`~/Library/Logs/<identifier>` on the Mac), from a second `tracing` layer
writing to `utter_common::log::RotatingFile` (2 MiB, then `utter.log.1`).
`utter status` prints its path, `utter doctor` checks it (with
Utter stopped, the last run's file), and `utter debug log [-n N] [--follow]`
reads it from the file; `--json` gives `{file, lines}` and does not go with
`--follow`. The debug window (`src/main/debug.ts`) follows the same file
through `debug.log`, under the stats; it parses tracing-subscriber's `fmt`
lines (`<time>  <LEVEL> <target>: <message> <key>=<value>…`, `logs.ts`).

### The config file

- `settings.toml` lives in Tauri's `app_config_dir()` for the identifier
  (`~/Library/Application Support/<identifier>` on the Mac,
  `%APPDATA%\<identifier>` on Windows), beside the `socket-token` file. `utter`
  finds the same folder without Tauri through `dirs` (`paths::config_dir`);
  a test checks the two agree (no `appDirectoriesOverride` in any
  `tauri.*.conf.json`, the identifiers equal).
- A file that does not read is copied aside whole and never written over. The process is the only program
  that writes it: `config set` goes through the socket; `config edit`
  validates and then asks the process to reload.
- Keys and enum values are snake_case (`cleanup_engine = "local"`). A new file lists only
  settings changed from their defaults, under a short header; `utter config
  get` lists them all. A write changes only the values that differ and keeps
  comments, order and unknown keys. Settings the app no longer has
  read without a problem and are dropped at its next write. The
  settings and shortcut roles Utter no longer has (`rewrite`, `[[transforms]]`,
  `live_preview`, `resting_pill`, `terminal`, `paste_again` and the rest) are
  listed in `RETIRED` and `RETIRED_ROLES` in `settings/file.rs`: a file that
  has them reads quietly, is not copied aside, and loses them at its next
  write.
- **`config set`.** The value is read as a TOML value (`200`, `true`,
  `{ kind = "primary" }`), else as text; `on`/`off` work for switches; an empty
  value sets the default. The app checks it (model in the catalog, language
  offered, provider known, address normalized, shortcut refusals) and refuses
  with the reason; a new provider brings its address and models unless the
  same change names them.
- **`config edit`.** With Utter running, the person edits a copy; values
  that do not read offer another edit; the text is sent whole with the copy as
  it was opened (`config.replace`), and the app applies only the settings the
  edit changed, so one changed meanwhile (the overlay moved, a setting changed
  in the window) keeps its new value; it writes the text, putting back any value
  it did not use or that changed meanwhile. With Utter stopped, the file itself
  is edited.
- **A hand edit while the process runs:** the process checks the file's
  modified time and size (on each request and every 2 s) and reloads. It
  remembers its own last write, so it does not reload that. A value that does
  not read or check out keeps its old value (not its default: the file is
  already in use), is logged and shows in `utter status`; the file is left as
  written.
- **One apply step.** Some changes do more than write a field: a new model
  tells dictation (`Command::ModelChanged`), a cleanup change stops the
  cleanup helper and an engine change clears a matching second choice,
  a shortcut change rebinds the hotkeys, and a model id not in the
  catalog is refused. A `config set`, a `config edit` and a reload after a hand
  edit all go through one function that checks the new settings, compares
  them with the old, and does what each changed field needs. The custom
  prompts' rules (trimmed, dated when they change, empty going back to the
  built-in one) are there too.
- **Key names.** Shortcuts are written as text under `[shortcuts]`
  (`hold = "Right Option"`, `toggle = "Ctrl+Right Alt"`); Hold and Toggle
  are the only roles. `utter config set hold "Right Option"` takes a
  role alone or `shortcuts.hold`. `utter_core::shortcuts::key_names` (`parse`, `name`,
  `all_names`) converts both ways, tested for every key on both OSes. Glyph
  keys are words (`Return`, `Tab`, `Backspace`, `Left Arrow`); `Keypad +` is
  `Keypad Plus`, as `+` joins keys. Old files with key codes still read.
- A terminal cannot see a bare modifier press (Right Alt, Right Option), so
  "press the key you want" cannot run in the terminal. `utter keys capture`
  asks the process's own keyboard hook to record the next shortcut and prints
  its name; shortcuts are off until Return or Escape, `utter` going away, or
  30 s.
- Secrets never go in the file; API keys stay in the keychain (`keyring`).

### First run

Opening Utter the first time opens the window with Settings over it,
which does the steps below with buttons. From a terminal:

1. Install. On the Mac, put `utter` on the PATH once:
   `ln -s "/Applications/Utter.app/Contents/MacOS/utter" ~/.local/bin/utter`
   (the Dev bundle: `~/Applications/Utter Dev.app`). Then `utter start`.
2. `utter doctor`: grant what it names (on the Mac, Accessibility and the
   microphone; it opens the page).
3. `utter doctor` names the speech model that suits this computer and why;
   `utter models pull <id>`, then `utter config set model <id>` (and
   `meeting_model` for meetings).
4. Optional: `utter config set hold "Right Option"`, cleanup settings,
   `utter key set groq`.
5. Hold the key and speak.

Dictation's notices name the command that fixes them (`utter models pull
<id>`); a denied microphone opens the OS's page.

### The overlay

- Plain TypeScript, no framework: a page each for the circle
  (`CircleState`, `CircleSound`, `CircleWords`) and the banner (`BannerState`), drawn from those events
  ([frontend.md](frontend.md)). The window recipe is in [tauri.md](tauri.md)
  ("The recording overlay").
- Neither shows while nothing goes on. Whether Utter is
  ready, loading, paused or has a problem is `readiness.rs`, which the menu
  bar's first line reads.
- It lets clicks through except on a call's offer and a stopped meeting's
  Keep or Discard, and
  is left out of screen sharing and recordings: Tauri's `content_protected`, which tao turns into a
  window sharing type of none on the Mac and `SetWindowDisplayAffinity` on
  Windows.

## Pitfalls

- A Tauri app with no windows must not quit when none is open; `lib.rs`
  prevents an exit with no code (`RunEvent::ExitRequested { code: None }`),
  keep that. `utter stop` exits with a code.
- The socket must refuse other users (a private folder on the Mac, a pipe
  security descriptor on Windows).
- `config set` and a hand edit at the same moment: the process is the only
  program that writes, and a hand edit that does not read is kept aside,
  never overwritten.
- Launching the app from the shell on the Mac moves its permissions to the
  terminal; always `open` the bundle.
- Permission checks and keychain writes made by the CLI are the CLI's (or the
  terminal's), not the app's; ask the app.
- The CLI and app are separate builds; the protocol version catches a stale
  one after an update.

## Read more

- [tauri.md](tauri.md) for the overlay window's recipe;
  [os-integration.md](os-integration.md) for hotkeys and permissions;
  [packaging.md](packaging.md) for the bundle and permissions.
