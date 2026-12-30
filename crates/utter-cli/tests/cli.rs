//! `utter` run as a program against a stand-in for the app: the same socket, protocol and
//! settings file, with the app's apply step reduced to writing the file. What the real app does
//! with a change is not covered here (reference/guides/cli.md).

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{Arc, Mutex};
use utter_common::paths;
use utter_common::protocol::{self, Command, ErrorKind, Reply, Status};
use utter_common::settings::file::{self, SettingsFile};
use utter_common::socket::{self, Answer, Progress};

/// A config folder and identifier of the test's own, removed at the end.
struct Place {
    identifier: String,
    home: PathBuf,
}

impl Place {
    fn new(name: &str) -> Self {
        let identifier = format!("test.utter-cli.{name}.{}", std::process::id());
        let home = std::env::temp_dir().join(&identifier);
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).expect("home");
        Self { identifier, home }
    }

    /// `dirs::config_dir()` under the test's home: `$HOME/Library/Application Support` on the
    /// Mac, `$XDG_CONFIG_HOME` elsewhere.
    fn config_dir(&self) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.home
                .join("Library/Application Support")
                .join(&self.identifier)
        } else {
            self.home.join(&self.identifier)
        }
    }

    /// The app's log folder under the test's home (`paths::log_dir`'s rule).
    fn log_dir(&self) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.home.join("Library/Logs").join(&self.identifier)
        } else {
            self.home.join(&self.identifier).join("logs")
        }
    }

    fn utter(&self, args: &[&str]) -> Output {
        self.utter_with_input(args, "")
    }

    fn utter_with_input(&self, args: &[&str], input: &str) -> Output {
        use std::io::Write;
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_utter"))
            .args(args)
            .env(paths::IDENTIFIER_VAR, &self.identifier)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", &self.home)
            .env("XDG_DATA_HOME", &self.home)
            .env_remove("VISUAL")
            .env_remove("EDITOR")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("utter runs");
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(input.as_bytes());
        }
        child.wait_with_output().expect("utter ends")
    }

    /// Serves the socket as the app would, writing `config.set`'s changes to the file; its lines
    /// carry `token`, written to the token file when `honest`.
    fn serve_as(&self, token: &str, honest: bool) {
        let address = paths::socket_address(&self.identifier).expect("address");
        let listener = socket::listen(&address).expect("listens");
        let (file, _) = SettingsFile::open(&self.config_dir());
        let file = Arc::new(Mutex::new(file));
        let dir = self.config_dir();
        if honest {
            std::fs::create_dir_all(&dir).expect("config dir");
            std::fs::write(socket::token_path(&dir), token).expect("token");
        }
        let token = token.to_owned();
        std::thread::spawn(move || {
            socket::serve(listener, token, move |command, progress| {
                stand_in(&dir, &file, command, progress)
            });
        });
    }

    fn serve(&self) {
        self.serve_as("t0ken", true);
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
        // The socket, and its folder only where it is the test's own (on the Mac it is the
        // user's temp folder).
        if let Ok(paths::Address::Path(path)) = paths::socket_address(&self.identifier) {
            let _ = std::fs::remove_file(&path);
            if let Some(dir) = path.parent()
                && dir
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(&self.identifier))
            {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }
}

fn stand_in(
    dir: &Path,
    file: &Mutex<SettingsFile>,
    command: Command,
    progress: &mut Progress<'_>,
) -> Answer {
    let mut file = file
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match command {
        Command::Status => Reply::done(Status {
            version: "0.0.1".into(),
            pid: std::process::id(),
            settings_file: file.path().display().to_string(),
            log_file: None,
            model: None,
            model_installed: false,
            language: SettingsFile::peek(dir).settings.language,
            microphone: None,
            microphone_shown: None,
            cleanup: "off".into(),
            listening: true,
            problems: Vec::new(),
        })
        .into(),
        Command::ConfigSet { key, value } => {
            let old = SettingsFile::peek(dir).settings;
            match file::with_value(&old, &key, &value) {
                Ok(next) => {
                    file.write(&next).expect("write");
                    let value = file::to_file_form(&next).get(&key).cloned();
                    Reply::done(protocol::ConfigSet { key, value }).into()
                }
                Err(why) => Reply::failed(ErrorKind::Failed, why).into(),
            }
        }
        Command::Hello => Reply::done(()).into(),
        Command::KeySet { provider, key } => {
            if key != "sk-test" {
                return Reply::failed(ErrorKind::Failed, "groq did not accept the key").into();
            }
            Reply::done(protocol::KeyDone {
                provider,
                address: "https://api.groq.com/openai/v1".into(),
                saved: true,
            })
            .into()
        }
        Command::ModelsPull { id, .. } => {
            for done in [300.0, 600.0] {
                progress
                    .send(protocol::PullProgress {
                        done_mb: done,
                        total_mb: 600.0,
                    })
                    .expect("sent");
            }
            Reply::done(Some(protocol::Model {
                id,
                label: "Nemotron".into(),
                detail: "".into(),
                size_mb: 600.0,
                installed: true,
                update: false,
                downloadable: true,
                found_at: None,
                chosen: false,
                purpose: "speech".into(),
            }))
            .into()
        }
        Command::HistoryList { query, limit } => {
            let rows = [serde_json::json!({
                "id": "A1B2C3D4-0000-4000-8000-000000000001",
                "recorded": "2026-10-14 09:30",
                "text": format!("Hello from the stand-in {query}"),
                "app": "TextEdit",
                "failure": null,
            })];
            Reply::done(&rows[..rows.len().min(limit.unwrap_or(9) as usize)]).into()
        }
        Command::HistoryAudio { id } => Reply::done(protocol::Recording { id, path: None }).into(),
        Command::HistoryCopy { id } => Reply::done(protocol::HistoryText {
            id,
            text: "Send it to Priya.".into(),
        })
        .into(),
        Command::DebugCorrections => Reply::done(protocol::CorrectionCounts {
            reasons: vec![
                protocol::ReasonCount {
                    reason: "noCorrectionInWindow".into(),
                    count: 12,
                },
                protocol::ReasonCount {
                    reason: "learned".into(),
                    count: 2,
                },
            ],
            not_watched: vec!["com.apple.Terminal".into()],
        })
        .into(),
        Command::WordsList { .. } => Reply::done(serde_json::json!({
            "words": [{ "word": "Kubernetes", "write": null, "learned": false, "useCount": 3 }],
            "snippets": [{ "command": "my address", "payload": "1 Main Street" }],
            "totalWords": 1,
            "totalSnippets": 1,
            "notice": null,
        }))
        .into(),
        Command::MeetingShow { id } => {
            if id
                .as_deref()
                .is_some_and(|id| !"2026-10-15T10-00-00Z-AB12".starts_with(id))
            {
                return Reply::failed(ErrorKind::Failed, "No meeting \u{201C}x\u{201D}").into();
            }
            Reply::done(protocol::Meeting {
                id: "2026-10-15T10-00-00Z-AB12".into(),
                record: serde_json::json!({ "id": "2026-10-15T10-00-00Z-AB12", "status": "done" }),
                markdown: "# Release plan\n\n## Transcript\n\n[00:00] **You:** Hi.\n".into(),
                folder: None,
            })
            .into()
        }
        Command::HistoryClear => panic!("cleared without asking"),
        _ => Reply::failed(ErrorKind::Failed, "not in the stand-in").into(),
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn with_nothing_running_utter_says_so_with_exit_3() {
    let place = Place::new("idle");
    let status = place.utter(&["status"]);
    assert_eq!(status.status.code(), Some(3));
    assert!(text(&status.stderr).contains("utter start"));
    let json = place.utter(&["status", "--json"]);
    assert_eq!(json.status.code(), Some(3));
    assert!(text(&json.stdout).contains("\"running\": false"));
    assert_eq!(place.utter(&["stop"]).status.code(), Some(3));
    assert_eq!(
        place
            .utter(&["config", "set", "language", "en"])
            .status
            .code(),
        Some(3)
    );
}

#[test]
fn config_set_without_a_value_says_what_the_setting_takes() {
    let place = Place::new("takes");
    let out = place.utter(&["config", "set", "appearance"]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("appearance takes system | light | dark"),
        "{text}"
    );
    assert!(text.contains("now: system"), "{text}");
}

#[test]
fn wrong_arguments_exit_with_2() {
    let place = Place::new("args");
    assert_eq!(place.utter(&["dance"]).status.code(), Some(2));
    assert_eq!(place.utter(&["--page", "nowhere"]).status.code(), Some(2));
    // A page the window has is taken, and asked of the app, which is not running here.
    assert_eq!(place.utter(&["--page", "dictation"]).status.code(), Some(3));
    assert_eq!(
        place
            .utter(&["config", "set", "hold_shotcut"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        place
            .utter(&["config", "get", "hold_shotcut"])
            .status
            .code(),
        Some(2)
    );
}

/// The old variable name `UTTER_X_IDENTIFIER` is still read and names the app.
#[test]
fn the_old_identifier_variable_still_names_the_app() {
    let place = Place::new("old-var");
    let path = std::process::Command::new(env!("CARGO_BIN_EXE_utter"))
        .args(["config", "path"])
        .env_remove(paths::IDENTIFIER_VAR)
        .env(paths::OLD_IDENTIFIER_VAR, &place.identifier)
        .env("HOME", &place.home)
        .env("XDG_CONFIG_HOME", &place.home)
        .output()
        .expect("utter runs");
    assert_eq!(path.status.code(), Some(0));
    let expected = place.config_dir().join("settings.toml");
    assert_eq!(text(&path.stdout).trim(), expected.display().to_string());
}

#[test]
fn config_reads_the_file_without_the_app() {
    let place = Place::new("files");
    let path = place.utter(&["config", "path"]);
    assert_eq!(path.status.code(), Some(0));
    let expected = place.config_dir().join("settings.toml");
    assert_eq!(text(&path.stdout).trim(), expected.display().to_string());
    std::fs::create_dir_all(place.config_dir()).expect("config dir");
    std::fs::write(
        &expected,
        "language = \"en\"\n# mine\nstart_delay_ms = 200\n",
    )
    .expect("write");
    let one = place.utter(&["config", "get", "language"]);
    assert_eq!(text(&one.stdout), "en\n");
    let all = place.utter(&["config", "get"]);
    assert!(text(&all.stdout).contains("start_delay_ms = 200"));
    assert!(text(&all.stdout).contains("press_enter_command = true"));
    let json = place.utter(&["config", "get", "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&json.stdout).expect("json");
    assert_eq!(value["language"], "en");
}

#[test]
fn utter_talks_to_a_running_app() {
    let place = Place::new("running");
    std::fs::create_dir_all(place.config_dir()).expect("config dir");
    std::fs::write(
        place.config_dir().join("settings.toml"),
        "# my settings\nmodel = \"nemotron-3.5-1120ms\" # chosen\n",
    )
    .expect("write");
    place.serve();
    let status = place.utter(&["status"]);
    assert_eq!(status.status.code(), Some(0), "{}", text(&status.stderr));
    assert!(text(&status.stdout).contains("is running"));
    let json: serde_json::Value =
        serde_json::from_slice(&place.utter(&["status", "--json"]).stdout).expect("json");
    assert_eq!(json["running"], true);

    let set = place.utter(&["config", "set", "language", "en"]);
    assert_eq!(set.status.code(), Some(0), "{}", text(&set.stderr));
    assert_eq!(text(&set.stdout), "language = en\n");
    let written = std::fs::read_to_string(place.config_dir().join("settings.toml")).expect("read");
    assert_eq!(
        written,
        "# my settings\nmodel = \"nemotron-3.5-1120ms\" # chosen\nlanguage = \"en\"\n"
    );
    let refused = place.utter(&["config", "set", "cleanup", "maybe"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(text(&refused.stderr).contains("cleanup"));
    let started = place.utter(&["start"]);
    assert_eq!(started.status.code(), Some(0));
    assert!(text(&started.stdout).contains("already running"));
}

#[test]
fn keys_lists_names_that_set_reads() {
    let place = Place::new("keys");
    let keys = place.utter(&["keys"]);
    assert_eq!(keys.status.code(), Some(0));
    let out = text(&keys.stdout);
    assert!(out.contains("Right Option") || out.contains("Right Alt"));
    assert!(out.contains("\nF5\n"));
    let json: Vec<String> =
        serde_json::from_slice(&place.utter(&["keys", "--json"]).stdout).expect("json");
    assert!(json.iter().any(|k| k == "Space"));
}

#[test]
fn shortcuts_are_set_by_name_and_read_back() {
    let place = Place::new("shortcuts");
    std::fs::create_dir_all(place.config_dir()).expect("config dir");
    place.serve();
    let set = place.utter(&["config", "set", "hold", "Right Option"]);
    assert_eq!(set.status.code(), Some(0), "{}", text(&set.stderr));
    let written = std::fs::read_to_string(place.config_dir().join("settings.toml")).expect("read");
    assert!(written.contains("[shortcuts]"), "{written}");
    let get = place.utter(&["config", "get", "shortcuts.hold"]);
    assert_eq!(text(&get.stdout), "Right Option\n");
    let bad = place.utter(&["config", "set", "hold", "Right Opshun"]);
    assert_eq!(bad.status.code(), Some(1));
    assert!(text(&bad.stderr).contains("utter keys"));
}

#[test]
fn a_model_pull_streams_its_progress_to_the_end() {
    let place = Place::new("pull");
    place.serve();
    let pull = place.utter(&["models", "pull", "nemotron-3.5-1120ms"]);
    assert_eq!(pull.status.code(), Some(0), "{}", text(&pull.stderr));
    assert!(text(&pull.stdout).contains("utter config set model nemotron-3.5-1120ms"));
    let json: serde_json::Value =
        serde_json::from_slice(&place.utter(&["models", "pull", "m", "--json"]).stdout)
            .expect("json");
    assert_eq!(json["installed"], true);
}

#[test]
fn a_key_goes_only_to_this_accounts_app() {
    let place = Place::new("key");
    place.serve();
    let kept = place.utter_with_input(&["key", "set", "groq"], "sk-test\n");
    assert_eq!(kept.status.code(), Some(0), "{}", text(&kept.stderr));
    assert!(text(&kept.stdout).contains("kept"));
    let refused = place.utter_with_input(&["key", "set", "groq"], "sk-wrong\n");
    assert_eq!(refused.status.code(), Some(1));
    let empty = place.utter_with_input(&["key", "set", "groq"], "\n");
    assert_eq!(empty.status.code(), Some(1));

    // A socket whose token does not match the file: another account's, so nothing is sent.
    let other = Place::new("impostor");
    std::fs::create_dir_all(other.config_dir()).expect("config dir");
    std::fs::write(socket::token_path(&other.config_dir()), "mine").expect("token");
    other.serve_as("theirs", false);
    let sent = other.utter_with_input(&["key", "set", "groq"], "sk-test\n");
    assert_eq!(sent.status.code(), Some(1));
    assert!(text(&sent.stderr).contains("not this account's"));
    assert!(text(&sent.stderr).contains("the key is not sent"));

    // Nor is anything it answers believed.
    let status = other.utter(&["status"]);
    assert_eq!(status.status.code(), Some(1));
    assert!(text(&status.stderr).contains("not this account's"));
    assert!(!text(&status.stdout).contains("running"));
}

#[test]
fn the_doctor_without_the_app_reads_the_files_and_exits_3() {
    let place = Place::new("doctor");
    let doctor = place.utter(&["doctor"]);
    assert_eq!(doctor.status.code(), Some(3));
    assert!(text(&doctor.stdout).contains("utter start"));
    assert_eq!(place.utter(&["mics"]).status.code(), Some(3));
    assert_eq!(place.utter(&["models", "list"]).status.code(), Some(3));
    assert_eq!(place.utter(&["login", "status"]).status.code(), Some(3));
}

#[test]
fn history_and_words_print_the_apps_answers() {
    let place = Place::new("history");
    place.serve();
    let list = place.utter(&["history", "list", "-n", "5"]);
    assert_eq!(list.status.code(), Some(0), "{}", text(&list.stderr));
    let out = text(&list.stdout);
    assert!(
        out.starts_with("A1B2C3D4  2026-10-14 09:30  TextEdit"),
        "{out}"
    );
    let json: serde_json::Value =
        serde_json::from_slice(&place.utter(&["history", "search", "x", "--json"]).stdout)
            .expect("json");
    assert_eq!(json[0]["text"], "Hello from the stand-in x");
    let words = place.utter(&["words", "list"]);
    assert!(text(&words.stdout).contains("Kubernetes  used 3"));
    assert!(text(&words.stdout).contains("\"my address\" → 1 Main Street"));
    // Not a terminal and no --yes: nothing is asked of the app.
    let clear = place.utter(&["history", "clear"]);
    assert_eq!(clear.status.code(), Some(1));
    assert!(text(&clear.stderr).contains("--yes"));
    assert_eq!(
        place.utter(&["debug", "notice", "nope"]).status.code(),
        Some(2)
    );
}

#[test]
fn a_meeting_shows_as_its_markdown() {
    let place = Place::new("meeting");
    place.serve();
    let shown = place.utter(&["meeting", "show"]);
    assert_eq!(shown.status.code(), Some(0), "{}", text(&shown.stderr));
    assert_eq!(
        text(&shown.stdout),
        "# Release plan\n\n## Transcript\n\n[00:00] **You:** Hi.\n"
    );
    let json: serde_json::Value = serde_json::from_slice(
        &place
            .utter(&["meeting", "show", "2026-10", "--json"])
            .stdout,
    )
    .expect("json");
    assert_eq!(json["record"]["status"], "done");
    let missing = place.utter(&["meeting", "show", "1999"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(text(&missing.stderr).contains("No meeting"));
}

#[test]
fn the_log_is_read_from_its_file_without_the_app() {
    let place = Place::new("log");
    let none = place.utter(&["debug", "log"]);
    assert_eq!(none.status.code(), Some(1));
    assert!(text(&none.stderr).contains("no log yet"));
    std::fs::create_dir_all(place.log_dir()).expect("log dir");
    std::fs::write(
        place.log_dir().join(utter_common::log::OLD_FILE_NAME),
        "first\n",
    )
    .expect("old log");
    std::fs::write(
        utter_common::log::file_in(&place.log_dir()),
        "second\nthird\n",
    )
    .expect("log");
    let two = place.utter(&["debug", "log", "-n", "2"]);
    assert_eq!(two.status.code(), Some(0), "{}", text(&two.stderr));
    assert_eq!(text(&two.stdout), "second\nthird\n");
    let json: serde_json::Value =
        serde_json::from_slice(&place.utter(&["debug", "log", "--json"]).stdout).expect("json");
    assert_eq!(
        json["lines"],
        serde_json::json!(["first", "second", "third"])
    );
    assert!(
        json["file"]
            .as_str()
            .unwrap_or_default()
            .ends_with("utter.log")
    );
    assert_eq!(
        place
            .utter(&["debug", "log", "--follow", "--json"])
            .status
            .code(),
        Some(2)
    );
    let doctor = place.utter(&["doctor"]);
    assert!(text(&doctor.stdout).contains("utter debug log"));
}

#[test]
fn a_rows_actions_are_asked_of_the_app() {
    let place = Place::new("actions");
    place.serve();
    let copied = place.utter(&["history", "copy", "A1B2"]);
    assert_eq!(copied.status.code(), Some(0), "{}", text(&copied.stderr));
    assert_eq!(text(&copied.stdout), "Copied: Send it to Priya.\n");
    for gone in ["undo-ai-edit", "restore-ai-edit", "correct"] {
        assert_eq!(
            place.utter(&["history", gone, "A1B2"]).status.code(),
            Some(2),
            "{gone}"
        );
    }
    let silent = place.utter(&["history", "play", "A1B2"]);
    assert_eq!(silent.status.code(), Some(1));
    assert!(text(&silent.stderr).contains("no recording"));
}

#[test]
fn the_correction_counts_print_as_the_debug_page_listed_them() {
    let place = Place::new("corrections");
    place.serve();
    let counts = place.utter(&["debug", "corrections"]);
    assert_eq!(counts.status.code(), Some(0), "{}", text(&counts.stderr));
    assert_eq!(
        text(&counts.stdout),
        "noCorrectionInWindow: 12\nlearned: 2\n\nNo longer watched: com.apple.Terminal\n"
    );
    let json: serde_json::Value =
        serde_json::from_slice(&place.utter(&["debug", "corrections", "--json"]).stdout)
            .expect("json");
    assert_eq!(json["reasons"][0]["count"], 12);
}
