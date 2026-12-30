//! The `utter` setup commands: key names, shortcut capture, microphones, models, the doctor, API
//! keys and launch at login. All but `keys` ask the running app.

use crate::colours::{COMMAND, GOOD, REC, WARN};
use crate::plain_output::{Out, columns};
use crate::{App, Exit, not_running};
use serde_json::Value;
use std::io::{BufRead, IsTerminal, Write};
use std::time::Duration;
use utter_common::protocol::{
    self, Check, CloudModels, Command, KeyCaptured, KeyDone, Mic, Model, PullProgress,
};
use utter_common::settings::file::SettingsFile;
use utter_common::socket;
use utter_core::shortcuts::binding::Os;
use utter_core::shortcuts::key_names;

/// How long the doctor may take: it asks the cloud provider.
const DOCTOR_WAIT: Duration = Duration::from_secs(60);

fn this_os() -> Os {
    if cfg!(windows) { Os::Windows } else { Os::Mac }
}

/// Parses a reply's data as `T`.
fn parse_reply<T: serde::de::DeserializeOwned>(data: Option<Value>) -> Result<T, Exit> {
    serde_json::from_value(data.unwrap_or_default()).map_err(|error| {
        eprintln!("utter: Utter's answer did not read: {error}");
        Exit::Failed
    })
}

pub(crate) fn keys(app: &App) -> Exit {
    let names = key_names::all_names(this_os());
    if app.json {
        app.print_json(&serde_json::json!(names));
        return Exit::Done;
    }
    let out = Out::stdout();
    println!(
        "{}",
        out.say(
            "Join keys with +, modifiers first: \"Right Option\", \"Ctrl + Right Alt\", \"Left Cmd + K\"; \"off\" for none."
        )
    );
    println!(
        "{}\n",
        out.say("A modifier without Left or Right takes either side.")
    );
    for name in names {
        println!("{name}");
    }
    Exit::Done
}

pub(crate) fn keys_capture(app: &App) -> Exit {
    let shown = std::io::stderr().is_terminal() && !app.json;
    if shown {
        // A PC keyboard says Enter where a Mac's says Return.
        let enter = if cfg!(windows) { "Enter" } else { "Return" };
        eprintln!(
            "{}",
            Out::stderr().say(&format!(
                "Press the keys, then {enter} to keep them; Escape keeps them too, or cancels when none are shown. Shortcuts are off until then (30 s at most)."
            ))
        );
    }
    let mut on_progress = |line: Value| {
        if let (true, Ok(held)) = (shown, serde_json::from_value::<KeyCaptured>(line)) {
            eprint!("\r\x1b[K{}", held.shown.unwrap_or_default());
        }
    };
    let reply = app.ask_with(
        Command::KeysCapture,
        Some(socket::TIMEOUT),
        &mut on_progress,
    );
    if shown {
        eprintln!();
    }
    let captured: KeyCaptured = match reply {
        Ok(data) => match parse_reply(data) {
            Ok(captured) => captured,
            Err(exit) => return exit,
        },
        Err(Exit::NotRunning) => return not_running(app),
        Err(exit) => return exit,
    };
    if app.json {
        app.print_json(&serde_json::to_value(&captured).unwrap_or_default());
        return Exit::Done;
    }
    match (captured.name, captured.shown) {
        (Some(name), _) => {
            println!("{name}");
            println!(
                "\n{}",
                Out::stdout().say(&format!(
                    "Use it: `utter config set hold \"{name}\"` (or toggle)"
                ))
            );
            Exit::Done
        }
        (None, Some(shown)) => {
            eprintln!("{shown} has no name settings.toml takes; `utter keys` lists the names.");
            Exit::Failed
        }
        (None, None) => {
            eprintln!("Cancelled.");
            Exit::Failed
        }
    }
}

pub(crate) fn mics(app: &App) -> Exit {
    let mics: Vec<Mic> = match app.ask(Command::Mics) {
        Ok(data) => match parse_reply(data) {
            Ok(mics) => mics,
            Err(exit) => return exit,
        },
        Err(Exit::NotRunning) => return not_running(app),
        Err(exit) => return exit,
    };
    if app.json {
        app.print_json(&serde_json::to_value(&mics).unwrap_or_default());
        return Exit::Done;
    }
    let out = Out::stdout();
    if !mics.iter().any(|mic| mic.connected) {
        println!("No microphone is connected.");
    }
    let used = mics.iter().find(|mic| mic.chosen);
    for mic in &mics {
        if !mic.connected {
            // The chosen mic is disconnected and the built-in one is used instead.
            let shown = protocol::not_connected(&mic.name, used.map(|used| used.name.as_str()));
            println!("{shown}\n    {}", mic.id);
            continue;
        }
        let marks = [
            (mic.chosen, "used"),
            (mic.built_in, "built-in"),
            (mic.is_default, "the system default"),
        ]
        .iter()
        .filter(|(on, _)| *on)
        .map(|(_, mark)| *mark)
        .collect::<Vec<_>>();
        let marks = if marks.is_empty() {
            String::new()
        } else {
            format!("  ({})", marks.join(", "))
        };
        println!("{}{marks}\n    {}", mic.name, mic.id);
    }
    println!();
    for (what, command) in [
        ("Choose one", "utter config set microphone <id>"),
        ("The system default", "utter config set microphone system"),
        ("The built-in one", "utter config set microphone \"\""),
    ] {
        println!("{what:<20}{}", out.paint(command, COMMAND));
    }
    Exit::Done
}

/// Every model the app lists, as `utter models list` shows them.
fn fetch_models(app: &App) -> Result<Vec<Model>, Exit> {
    match app.ask(Command::ModelsList) {
        Ok(data) => parse_reply(data),
        Err(Exit::NotRunning) => Err(not_running(app)),
        Err(exit) => Err(exit),
    }
}

pub(crate) fn models_list(app: &App) -> Exit {
    let rows = match fetch_models(app) {
        Ok(rows) => rows,
        Err(exit) => return exit,
    };
    if app.json {
        app.print_json(&serde_json::to_value(&rows).unwrap_or_default());
        return Exit::Done;
    }
    let out = Out::stdout();
    let width = rows.iter().map(|m| m.id.len()).max().unwrap_or(0);
    // What is said under a model starts under its size.
    let under = " ".repeat(2 + width + 2);
    for model in &rows {
        let mark = if model.chosen { "*" } else { " " };
        let state = match (model.installed, &model.found_at, model.downloadable) {
            (true, Some(_), _) => "found",
            (true, None, _) if model.update => "update out",
            (true, None, _) => "downloaded",
            (false, _, true) => "-",
            (false, _, false) => "not yet",
        };
        let head = format!(
            "{mark} {:width$}  {:>7.0} MB  {state:10}  ",
            model.id, model.size_mb
        );
        println!(
            "{}",
            out.row(&head, &format!("{} ({})", model.label, model.purpose))
        );
        println!("{}", out.row(&under, &model.detail));
        if let Some(at) = &model.found_at {
            let found = format!(
                "On this computer at {at}; `utter models pull {}` brings it in, with no download.",
                model.id
            );
            let rows = out.rows(&found, under.len(), under.len());
            for row in out.commands(&rows) {
                println!("{under}{row}");
            }
        } else if model.update {
            let newer = format!("`utter models pull {}` gets its newer package.", model.id);
            let rows = out.rows(&newer, under.len(), under.len());
            for row in out.commands(&rows) {
                println!("{under}{row}");
            }
        } else if !model.installed && !model.downloadable {
            println!("{under}Not available to download yet.");
        }
    }
    Exit::Done
}

pub(crate) fn models_cloud(app: &App) -> Exit {
    let listed: CloudModels = match app.ask(Command::ModelsCloud) {
        Ok(data) => match parse_reply(data) {
            Ok(listed) => listed,
            Err(exit) => return exit,
        },
        Err(Exit::NotRunning) => return not_running(app),
        Err(exit) => return exit,
    };
    if app.json {
        app.print_json(&serde_json::to_value(&listed).unwrap_or_default());
        return Exit::Done;
    }
    for model in &listed.models {
        let mark = if *model == listed.chosen { "*" } else { " " };
        println!("{mark} {model}");
    }
    if !listed.chosen.is_empty() && !listed.models.contains(&listed.chosen) {
        println!(
            "\n{} does not list cloud_model \"{}\".",
            listed.provider, listed.chosen
        );
    }
    println!("\nChoose one: utter config set cloud_model <id>");
    Exit::Done
}

pub(crate) fn models_pull(app: &App, id: &str) -> Exit {
    let shown = std::io::stderr().is_terminal() && !app.json;
    let mut on_progress = |line: Value| {
        if let (true, Ok(progress)) = (shown, serde_json::from_value::<PullProgress>(line)) {
            eprint!(
                "\r{id}  {:.0} / {:.0} MB",
                progress.done_mb, progress.total_mb
            );
            let _ = std::io::stderr().flush();
        }
    };
    let result = app.ask_with(
        Command::ModelsPull {
            id: id.to_owned(),
            onboarding: false,
        },
        None,
        &mut on_progress,
    );
    if shown {
        eprintln!();
    }
    let model: Option<Model> = match result {
        Ok(data) => match parse_reply(data) {
            Ok(model) => model,
            Err(exit) => return exit,
        },
        Err(Exit::NotRunning) => return not_running(app),
        Err(exit) => return exit,
    };
    if app.json {
        app.print_json(&serde_json::to_value(&model).unwrap_or_default());
        return Exit::Done;
    }
    match model {
        Some(model) if model.purpose == "speech" && !model.chosen => {
            println!("{id} is downloaded. Use it: utter config set model {id}")
        }
        Some(model) if model.purpose == "meeting summary" && !model.chosen => {
            println!("{id} is downloaded. Use it: utter config set meeting_summary {id}")
        }
        Some(model) if model.purpose == "meeting words" && !model.chosen => {
            println!("{id} is downloaded. Use it: utter config set meeting_words_model {id}")
        }
        Some(model) if model.purpose == "cleanup" && !model.chosen => {
            println!("{id} is downloaded. Use it: utter config set cleanup_model {id}")
        }
        _ => println!("{id} is downloaded."),
    }
    Exit::Done
}

pub(crate) fn models_rm(app: &App, id: &str) -> Exit {
    let model: Option<Model> = match app.ask(Command::ModelsRm { id: id.to_owned() }) {
        Ok(data) => match parse_reply(data) {
            Ok(model) => model,
            Err(exit) => return exit,
        },
        Err(Exit::NotRunning) => return not_running(app),
        Err(exit) => return exit,
    };
    if app.json {
        app.print_json(&serde_json::to_value(&model).unwrap_or_default());
        return Exit::Done;
    }
    match model {
        Some(model) if model.chosen => {
            println!(
                "{id}'s files are deleted; it is still chosen, so dictation waits for `utter models pull {id}`."
            );
        }
        _ => println!("{id}'s files are deleted."),
    }
    Exit::Done
}

/// `utter doctor`: the app's checks; with the app stopped, what the files say, and exit 3.
pub(crate) fn doctor(app: &App, open: bool) -> Exit {
    let checks: Vec<Check> = match app.ask_with(
        Command::Doctor { open, only: None },
        Some(DOCTOR_WAIT),
        &mut |_| {},
    ) {
        Ok(data) => match parse_reply(data) {
            Ok(checks) => checks,
            Err(exit) => return exit,
        },
        Err(Exit::NotRunning) => return doctor_offline(app),
        Err(exit) => return exit,
    };
    if app.json {
        app.print_json(&serde_json::to_value(&checks).unwrap_or_default());
    } else {
        print_checks(&checks);
    }
    if checks.iter().all(|c| c.ok) {
        Exit::Done
    } else {
        Exit::Failed
    }
}

fn print_checks(checks: &[Check]) {
    print!("{}", checks_text(&Out::stdout(), checks));
}

/// The doctor's report: a mark and name per check, each `; `-separated part of its finding on
/// its own line, and a summary line.
fn checks_text(out: &Out, checks: &[Check]) -> String {
    let width = checks.iter().map(|c| columns(&c.name)).max().unwrap_or(0);
    // Parts start after "✓ name  "; a part that wraps continues two columns further in.
    let indent = 2 + width + 2;
    let mut text = String::new();
    for check in checks {
        let mark = if check.ok {
            out.paint("✓", GOOD)
        } else {
            out.paint("✗", REC)
        };
        text.push_str(&format!("{mark} {:width$}  ", check.name));
        for (index, part) in check.said().split("; ").enumerate() {
            let rows = out.commands(&out.rows(part, indent, indent + 2));
            for (row_index, row) in rows.iter().enumerate() {
                if index > 0 || row_index > 0 {
                    let further = if row_index > 0 { 2 } else { 0 };
                    text.push_str(&format!("\n{}", " ".repeat(indent + further)));
                }
                text.push_str(row);
            }
        }
        text.push('\n');
    }
    let fix = protocol::to_fix(checks);
    let said = out.paint(&protocol::fix_line(fix), if fix == 0 { GOOD } else { WARN });
    text.push_str(&format!("\n{said}\n"));
    text
}

fn doctor_offline(app: &App) -> Exit {
    let reading = SettingsFile::peek(&app.config_dir);
    let mut checks = vec![
        Check::new(
            "Utter",
            false,
            "not running: permissions, the microphone and keys are its own",
        )
        .hinted("`utter start`, then `utter doctor` again"),
    ];
    checks.push(Check::new(
        "settings.toml",
        reading.problems.is_empty(),
        if reading.problems.is_empty() {
            "reads".to_owned()
        } else {
            reading
                .problems
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ")
        },
    ));
    checks.push(match reading.settings.model.clone() {
        Some(model) => Check::new("speech model", true, model),
        None => Check::new("speech model", false, "none chosen")
            .hinted("`utter start`, then `utter doctor` suggests one"),
    });
    // The last run's log, for why it stopped.
    let log = app.log_dir.as_deref().map(utter_common::log::file_in);
    checks.push(match log {
        Some(path) if path.is_file() => Check::new("log", true, path.display().to_string())
            .hinted("`utter debug log` prints its end"),
        Some(path) => Check::new(
            "log",
            false,
            format!(
                "none yet at {}: Utter writes it while it runs",
                path.display()
            ),
        ),
        None => Check::new("log", false, "the log folder is unknown on this computer"),
    });
    protocol::mark_blocking(&mut checks);
    // Nothing is dictated while Utter is not running.
    checks[0].blocks_dictation = true;
    if app.json {
        app.print_json(&serde_json::to_value(&checks).unwrap_or_default());
    } else {
        print_checks(&checks);
    }
    Exit::NotRunning
}

/// Checks the app answering is this user's before a key is sent: the socket trusts only a reply
/// carrying the token from a file only this user can read. On Windows another account could
/// have created the pipe first, since pipe names are shared.
fn check_app_is_ours(app: &App) -> Result<(), Exit> {
    match app.ask(Command::Hello) {
        Ok(_) => Ok(()),
        Err(Exit::NotRunning) => Err(not_running(app)),
        Err(exit) => {
            eprintln!("utter: the key is not sent");
            Err(exit)
        }
    }
}

/// Reads one line from stdin, not echoed on a terminal.
fn read_key(provider: &str) -> Option<String> {
    let terminal = std::io::stdin().is_terminal();
    let quiet = terminal.then(utter_common::console::EchoOff::new).flatten();
    if terminal {
        eprint!("{provider} API key: ");
        if quiet.is_none() {
            eprint!(
                "(it shows as typed; to hide it, pipe it in: Get-Clipboard | utter key set {provider}) "
            );
        }
        let _ = std::io::stderr().flush();
    }
    let mut line = String::new();
    let read = std::io::stdin().lock().read_line(&mut line);
    if quiet.is_some() {
        drop(quiet);
        eprintln!();
    }
    read.ok()?;
    Some(line.trim().to_owned()).filter(|key| !key.is_empty())
}

pub(crate) fn key_set(app: &App, provider: &str) -> Exit {
    if let Err(exit) = check_app_is_ours(app) {
        return exit;
    }
    let Some(key) = read_key(provider) else {
        eprintln!("utter: no key given");
        return Exit::Failed;
    };
    let command = Command::KeySet {
        provider: provider.to_owned(),
        key,
    };
    // The provider is asked first; give it time.
    key_done(app, app.ask_with(command, Some(DOCTOR_WAIT), &mut |_| {}))
}

pub(crate) fn key_rm(app: &App, provider: &str) -> Exit {
    key_done(
        app,
        app.ask(Command::KeyRm {
            provider: provider.to_owned(),
        }),
    )
}

fn key_done(app: &App, result: Result<Option<Value>, Exit>) -> Exit {
    let done: KeyDone = match result {
        Ok(data) => match parse_reply(data) {
            Ok(done) => done,
            Err(exit) => return exit,
        },
        Err(Exit::NotRunning) => return not_running(app),
        Err(exit) => return exit,
    };
    if app.json {
        app.print_json(&serde_json::to_value(&done).unwrap_or_default());
    } else if done.saved {
        println!("The {} key is kept for {}.", done.provider, done.address);
    } else {
        println!("The {} key is deleted.", done.provider);
    }
    Exit::Done
}

/// `utter login`: sets launch at login (`Some`) or reports it, as the OS sees it.
pub(crate) fn login(app: &App, on: Option<bool>) -> Exit {
    let command = match on {
        Some(on) => Command::LoginSet { on },
        None => Command::LoginStatus,
    };
    let login: utter_common::protocol::Login = match app.ask(command) {
        Ok(data) => match parse_reply(data) {
            Ok(login) => login,
            Err(exit) => return exit,
        },
        Err(Exit::NotRunning) => return not_running(app),
        Err(exit) => return exit,
    };
    if app.json {
        app.print_json(&serde_json::to_value(&login).unwrap_or_default());
        return Exit::Done;
    }
    match login.state.as_str() {
        "on" => println!("Utter starts at login."),
        "off" => println!("Utter does not start at login."),
        "needs approval" if cfg!(windows) => {
            println!("Utter is switched off in Settings ▸ Apps ▸ Startup; switch it on there.")
        }
        "needs approval" => println!(
            "Utter waits for your approval in System Settings ▸ General ▸ Login Items (opened)."
        ),
        _ => {
            println!("Utter cannot start at login here (on the Mac it needs macOS 13 or later).")
        }
    }
    Exit::Done
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(name: &str, ok: bool, detail: &str) -> Check {
        Check::new(name, ok, detail)
    }

    /// Each part of a finding on its own line; a part too long for its line continues two columns
    /// further in; the summary comes last.
    #[test]
    fn the_doctor_puts_each_part_on_its_line() {
        let checks = [
            check("shortcuts", true, "listening"),
            check(
                "cleanup",
                true,
                "local, Gemma v4-rules answering; meetings use it too (`utter config set meeting_summary cloud`); kept: 3 models",
            ),
        ];
        assert_eq!(
            checks_text(&Out::terminal(62, false), &checks),
            "✓ shortcuts  listening\n\
             ✓ cleanup    local, Gemma v4-rules answering\n\
             \x20            meetings use it too\n\
             \x20              (`utter config set meeting_summary cloud`)\n\
             \x20            kept: 3 models\n\
             \n\
             Ready to dictate.\n"
        );
        // The log failing does not stop a dictation; the command comes after the words.
        let mut failing = [
            check("speech model", false, "none chosen").hinted("`utter models list`"),
            check("log", false, "none yet"),
        ];
        protocol::mark_blocking(&mut failing);
        let said = checks_text(&Out::piped(), &failing);
        assert!(
            said.starts_with("✗ speech model  none chosen\n                `utter models list`\n"),
            "{said}"
        );
        assert!(said.ends_with("\n1 thing to fix.\n"), "{said}");
    }
}
