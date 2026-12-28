//! The menu bar icon on the Mac and the tray icon on Windows: what Utter is doing, the
//! calendar's next meeting (on the Mac, picking it opens its call link and records it),
//! meeting start and stop, today's note, copying the last dictation, dictation's speech model,
//! cleanup and microphone, the last few meetings (picking one opens its page), meetings'
//! call prompt and summary, Open Utter and Settings. An
//! open menu cannot ask what it should show, so the state is read once a second and the menu
//! rebuilt on the main thread whenever it changes; a setting picked in it is saved as `utter
//! config` saves one. The Mac draws its own rows (`mac.rs`); Windows uses Tauri's tray menu
//! (`windows.rs`).

#[cfg(target_os = "macos")]
mod mac;
#[cfg(not(target_os = "macos"))]
mod windows;

use crate::calls::Calls;
use crate::commands::HistoryState;
use crate::history_actions;
use crate::main_window;
use crate::meeting::{Meetings, Refused};
use crate::overlay::{self, NoticeKind, OverlayState, Wanted};
use crate::readiness::{self, Readiness};
use crate::settings::SettingsStore;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tauri::menu::MenuEvent;
use tauri::{AppHandle, Manager};
use utter_common::protocol::{self, CalendarEvent, Command, Model, Reply};
use utter_common::settings::{CleanupEngine, MeetingSummarySource, SYSTEM_MICROPHONE};
use utter_common::socket::Progress;
use utter_platform::audio::{self, InputDevice, Microphone};

/// How often the menu's state is read.
const REFRESH_INTERVAL: Duration = Duration::from_secs(1);
/// How often the microphones, which cost more to read, are read again.
const SLOW_REFRESH_INTERVAL: Duration = Duration::from_secs(10);
/// How often the calendar is read again.
const CALENDAR_REFRESH_INTERVAL: Duration = Duration::from_secs(60);
/// How often the meetings' records are read again for Past meetings.
const MEETINGS_REFRESH_INTERVAL: Duration = Duration::from_secs(60);
/// How many finished meetings Past meetings lists.
const PAST_MEETINGS: usize = 5;

/// The most characters a meeting title in the menu keeps.
const MAX_TITLE_CHARS: usize = 40;

/// How long an item's failure shows on the overlay.
const FAILURE_NOTICE_TIME: Duration = Duration::from_secs(4);

/// What the menu shows; it is rebuilt when this changes.
#[derive(Debug, Clone, PartialEq)]
struct MenuState {
    /// Ready, paused, loading, or what to fix.
    status: Status,
    /// The calendar's next meeting.
    next: Option<NextMeeting>,
    /// The last few finished meetings, newest first.
    past: Vec<PastMeeting>,
    recording: bool,
    /// How long the meeting has recorded, "12:04", in the menu's header (the overlay's meeting
    /// pill shows it too); `None` while none does, and on Windows, where a clock would only put
    /// up a new menu each second, closing one being read.
    clock: Option<String>,
    /// The meeting recording's title, under the clock in the Mac's header; `None` while none
    /// records, or with no title.
    recording_title: Option<String>,
    /// The note pop-up's key as the Mac's symbols ("⌥S"), shown on Add to today’s note; `None` when off.
    note_key: Option<String>,
    /// The microphones to pick from: what `microphone` takes and what the menu says.
    mics: Vec<(String, String)>,
    /// The microphone settings.toml names, as its choices have it.
    mic: String,
    /// The speech models on this computer to pick for dictation: (id, name).
    speech_models: Vec<(String, String)>,
    /// The speech model `model` names.
    model: Option<String>,
    /// The cleanup models on this computer: (id, name).
    cleanup_models: Vec<(String, String)>,
    cleanup: Cleanup,
    ask_to_record_calls: bool,
    summary: MeetingSummarySource,
    /// Whether the last write-up on the Claude plan found Claude Code signed out or expired.
    claude_signed_out: bool,
    /// The newer version of Utter that is out.
    update: Option<String>,
}

/// How dictations are cleaned up.
#[derive(Debug, Clone, PartialEq)]
enum Cleanup {
    Off,
    /// By the cloud provider.
    Cloud,
    /// By a model on this computer: its id, or the file `cleanup_model` names; `None` before
    /// one is picked.
    Local(Option<String>),
}

/// What Utter is doing, as the first line says it.
#[derive(Debug, Clone, PartialEq)]
enum Status {
    /// Ready, with the key to hold as the Mac's symbols, if one is set.
    Ready(Option<String>),
    Loading,
    Paused(String),
    /// What stops a dictation, which Settings sees to.
    Problem(String),
}

/// The calendar's next meeting: on now, or when it starts ("in 12 min", "today 17:00").
#[derive(Debug, Clone, PartialEq)]
struct NextMeeting {
    /// The calendar occurrence's id, which the menu's row picks.
    id: String,
    title: String,
    when: Option<String>,
}

/// A finished meeting as Past meetings lists it.
#[derive(Debug, Clone, PartialEq)]
struct PastMeeting {
    /// The meeting's id, which its page is opened by.
    id: String,
    title: String,
    /// When it was: "Today 15:00", "Yesterday 09:30", "Mon 9 Dec".
    when: String,
    /// The summary's one line; `None` before it has one.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    gist: Option<String>,
}

/// State that costs more to read, cached between reads.
struct SlowReads {
    mics: Vec<InputDevice>,
    asked: Option<Instant>,
    /// The models `utter models list` lists, read again with a fresh read only: a settings
    /// change and the menu opening are fresh.
    models: Vec<Model>,
    /// The calendar's next meeting, read only with Calendars allowed, so no prompt shows.
    calendar: Option<CalendarEvent>,
    calendar_asked: Option<Instant>,
    /// The last few finished meetings, from their records.
    meetings: Vec<crate::meeting::MeetingRow>,
    meetings_asked: Option<Instant>,
}

/// Makes the icon and keeps its menu current.
pub fn create(app: &AppHandle) -> tauri::Result<()> {
    #[cfg(target_os = "macos")]
    mac::create(app);
    #[cfg(not(target_os = "macos"))]
    windows::create(app)?;
    watch(app.clone());
    Ok(())
}

/// Set to have the menu's state read now.
static NUDGE: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
/// Set to rebuild the menu even if its state is the same: an item that failed left its own check
/// mark changed.
static FORCE_REBUILD: AtomicBool = AtomicBool::new(false);
/// The menu to put up next; the main thread takes the newest.
static PENDING_MENU: Mutex<Option<MenuState>> = Mutex::new(None);

/// Reads the menu's state now rather than at the next tick, as after a settings change.
pub fn nudge() {
    *NUDGE.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
    NUDGE.1.notify_one();
}

/// Waits [`REFRESH_INTERVAL`], or until nudged; true when nudged.
fn wait() -> bool {
    let nudged = NUDGE.0.lock().unwrap_or_else(PoisonError::into_inner);
    let (mut nudged, _) = NUDGE
        .1
        .wait_timeout_while(nudged, REFRESH_INTERVAL, |nudged| !*nudged)
        .unwrap_or_else(PoisonError::into_inner);
    std::mem::take(&mut *nudged)
}

/// Reads the menu's state once a second and shows a new menu when it changed.
fn watch(app: AppHandle) {
    let started = std::thread::Builder::new()
        .name("utter-tray".into())
        .spawn(move || {
            let mut slow = SlowReads {
                mics: Vec::new(),
                asked: None,
                models: Vec::new(),
                calendar: None,
                calendar_asked: None,
                meetings: Vec::new(),
                meetings_asked: None,
            };
            let mut last: Option<MenuState> = None;
            let mut fresh = true;
            loop {
                if let Some(state) = read_state(&app, &mut slow, fresh)
                    && (FORCE_REBUILD.swap(false, Ordering::SeqCst)
                        || last.as_ref() != Some(&state))
                {
                    show_menu(&app, state.clone());
                    last = Some(state);
                }
                fresh = wait();
            }
        });
    if let Err(error) = started {
        tracing::warn!(%error, "the menu bar icon's menu is not kept current");
    }
}

/// The menu's state now; `fresh` also reads the cached state again.
fn read_state(app: &AppHandle, slow: &mut SlowReads, fresh: bool) -> Option<MenuState> {
    let settings = app.try_state::<Arc<SettingsStore>>()?.get();
    let meetings = app.try_state::<Arc<Meetings>>()?;
    let recording = meetings.is_recording();
    let timed = meetings.live().filter(|_| cfg!(target_os = "macos"));
    let clock = timed.as_ref().map(|live| {
        use utter_core::dictation::recording_clock;
        recording_clock::text(recording_clock::elapsed_seconds(0.0, live.seconds))
    });
    let recording_title = timed
        .as_ref()
        .map(|live| live.title.trim())
        .filter(|title| !title.is_empty())
        .map(menu_title);
    if fresh
        || slow
            .asked
            .is_none_or(|at| at.elapsed() >= SLOW_REFRESH_INTERVAL)
    {
        slow.mics = audio::input_devices().unwrap_or_else(|error| {
            tracing::warn!(%error, "the menu's microphones not listed");
            Vec::new()
        });
        slow.asked = Some(Instant::now());
    }
    if fresh {
        slow.models = crate::control::model_rows(app);
    }
    let now_ms = crate::history::now_ms();
    if fresh
        || slow
            .calendar_asked
            .is_none_or(|at| at.elapsed() >= CALENDAR_REFRESH_INTERVAL)
    {
        slow.calendar = crate::calendar::next(now_ms).events.into_iter().next();
        slow.calendar_asked = Some(Instant::now());
    }
    if fresh
        || slow
            .meetings_asked
            .is_none_or(|at| at.elapsed() >= MEETINGS_REFRESH_INTERVAL)
    {
        // Finished ones only: not one being transcribed or written up, nor one that failed. The
        // one recording is never among the rows.
        slow.meetings = meetings
            .rows()
            .into_iter()
            .filter(|row| row.status == "done")
            .take(PAST_MEETINGS)
            .collect();
        slow.meetings_asked = Some(Instant::now());
    }
    let local = utter_platform::clock::offset_seconds;
    let status = match readiness::now(app) {
        Readiness::Problem(reason) => Status::Problem(reason),
        Readiness::Loading => Status::Loading,
        Readiness::Paused(reason) => Status::Paused(reason),
        Readiness::Ready => Status::Ready(hold_key(&settings)),
    };
    let (mics, mic) = mic_choices(&slow.mics, settings.microphone.as_deref());
    // The cleanup model by its id when the catalog knows it, an older id or a file included.
    let cleanup_model = slow
        .models
        .iter()
        .find(|model| model.purpose == "cleanup" && model.chosen)
        .map(|model| model.id.clone())
        .or_else(|| settings.cleanup_model.clone());
    let cleanup = match (settings.cleanup, settings.cleanup_engine) {
        (false, _) => Cleanup::Off,
        (true, CleanupEngine::Cloud) => Cleanup::Cloud,
        (true, CleanupEngine::Local) => Cleanup::Local(cleanup_model),
    };
    let chosen_cleanup = match &cleanup {
        Cleanup::Local(model) => model.as_deref(),
        Cleanup::Off | Cleanup::Cloud => None,
    };
    Some(MenuState {
        claude_signed_out: crate::claude_login::signed_out(),
        update: crate::updates::available(&settings),
        status,
        next: slow
            .calendar
            .as_ref()
            .filter(|event| event.end_ms > now_ms)
            .map(|event| NextMeeting {
                id: event.id.clone(),
                ..next_meeting(&event.title, event.start_ms, now_ms, local)
            }),
        past: slow
            .meetings
            .iter()
            .map(|row| PastMeeting {
                id: row.id.clone(),
                title: menu_title(&row.title),
                when: past_when(row.started_ms as i64, now_ms, local),
                gist: row.gist.clone().filter(|gist| !gist.trim().is_empty()),
            })
            .collect(),
        recording,
        clock,
        recording_title,
        note_key: note_key(&settings),
        mics,
        mic,
        speech_models: model_choices(&slow.models, "speech", settings.model.as_deref()),
        model: settings.model.clone(),
        cleanup_models: model_choices(&slow.models, "cleanup", chosen_cleanup),
        cleanup,
        ask_to_record_calls: settings.ask_to_record_calls,
        summary: settings.meeting_summary,
    })
}

/// The models of `purpose` on this computer, as (id, name), and `chosen` after them if it is
/// not among them: a model not downloaded, or a file, by its file name.
fn model_choices(models: &[Model], purpose: &str, chosen: Option<&str>) -> Vec<(String, String)> {
    let of_purpose = || models.iter().filter(|model| model.purpose == purpose);
    let mut choices: Vec<(String, String)> = of_purpose()
        .filter(|model| model.installed)
        .map(|model| (model.id.clone(), model.label.clone()))
        .collect();
    if let Some(chosen) = chosen
        && !choices.iter().any(|(id, _)| id == chosen)
    {
        let name = of_purpose()
            .find(|model| model.id == chosen)
            .map(|model| model.label.clone())
            .or_else(|| {
                std::path::Path::new(chosen)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| chosen.to_owned());
        choices.push((chosen.to_owned(), name));
    }
    choices
}

/// The note pop-up's key as a Mac menu shows a key ("⌥S"); `None` when it is off.
fn note_key(settings: &crate::settings::Settings) -> Option<String> {
    use crate::settings::SettingsExt;
    settings
        .key_in_effect(utter_core::shortcuts::Role::Note)
        .filter(|key| key != utter_core::shortcuts::key_names::OFF)
        .map(|key| menu_keys(&key))
}

/// The key to hold, its modifiers as the Mac's symbols, as settings.toml names it elsewhere.
fn hold_key(settings: &crate::settings::Settings) -> Option<String> {
    use crate::settings::SettingsExt;
    settings
        .key_in_effect(utter_core::shortcuts::Role::Hold)
        .map(|key| key_symbols(&key))
}

/// A key as a Mac menu shows one, its modifiers as symbols run together ("⌥S").
fn menu_keys(name: &str) -> String {
    key_symbols(name).replace(' ', "")
}

/// A key's name with the Mac's modifier names as their symbols ("Ctrl + Right Option" is
/// "⌃ Right ⌥"); elsewhere as it is.
fn key_symbols(name: &str) -> String {
    if !cfg!(target_os = "macos") {
        return name.to_owned();
    }
    name.split(" + ")
        .map(|part| {
            part.split(' ')
                .map(|word| match word {
                    "Cmd" => "⌘",
                    "Ctrl" => "⌃",
                    "Option" => "⌥",
                    "Shift" => "⇧",
                    other => other,
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The microphones as Settings offers them (`micChoices` in `src/main/choices.ts`): the built-in
/// one, the system default, the others by name, and one named but not connected with the one
/// used instead; plus the value `microphone` has among them, empty for the built-in one. While
/// the system default is the built-in one, the two are one choice: the system default when it is
/// named, else the built-in.
fn mic_choices(devices: &[InputDevice], named: Option<&str>) -> (Vec<(String, String)>, String) {
    let built_in = devices.iter().find(|device| device.built_in);
    let fallback = devices.iter().find(|device| device.is_default);
    let value = match named {
        Some(id)
            if !devices
                .iter()
                .any(|device| device.built_in && device.id == id) =>
        {
            id.to_owned()
        }
        _ => String::new(),
    };
    let own = (
        String::new(),
        match built_in {
            Some(device) => format!("Built-in · {}", device.name),
            None if !devices.is_empty() => "Built-in · none here, so the system default".into(),
            None => "Built-in".into(),
        },
    );
    let system = (
        SYSTEM_MICROPHONE.to_owned(),
        fallback.map_or_else(
            || "System default".to_owned(),
            |device| format!("System default · {}", device.name),
        ),
    );
    let same = built_in.is_some_and(|own| fallback.is_some_and(|fallback| fallback.id == own.id));
    let mut choices = match (same, value == SYSTEM_MICROPHONE) {
        (true, true) => vec![system],
        (true, false) => vec![own],
        (false, _) => vec![own, system],
    };
    choices.extend(
        devices
            .iter()
            .filter(|device| !device.built_in)
            .map(|device| (device.id.clone(), device.name.clone())),
    );
    if !value.is_empty() && !choices.iter().any(|(choice, _)| *choice == value) {
        // The built-in one stands in for it meanwhile.
        let name = audio::last_name(&value).unwrap_or_else(|| value.clone());
        let used = Microphone::Device(&value).among(devices);
        let label = protocol::not_connected(&name, used.map(|device| device.name.as_str()));
        choices.push((value.clone(), label));
    }
    (choices, value)
}

/// The calendar's next meeting: on now, or its clock time and how soon: "17:00 · in 12 min"
/// within the hour, "17:00 · in 2 h" later today, else "09:00 · tomorrow" or the weekday,
/// "09:00 · Thu".
fn next_meeting(
    title: &str,
    start_ms: i64,
    now_ms: i64,
    local: impl Fn(i64) -> i64,
) -> NextMeeting {
    let title = menu_title(title);
    if start_ms <= now_ms {
        return NextMeeting {
            id: String::new(),
            title,
            when: None,
        };
    }
    // Rounded up, so a meeting 20 s away is "in 1 min".
    let minutes = (start_ms - now_ms + 59_999) / 60_000;
    let (day, clock) = local_time(start_ms, &local);
    let (today, _) = local_time(now_ms, &local);
    let soon = match day - today {
        _ if minutes < 60 => format!("in {minutes} min"),
        // To the nearest hour.
        0 => format!("in {} h", (minutes + 30) / 60),
        1 => "tomorrow".to_owned(),
        // 1970-01-01 was a Thursday.
        _ => WEEKDAYS[(day + 3).rem_euclid(7) as usize].to_owned(),
    };
    NextMeeting {
        id: String::new(),
        title,
        when: Some(format!("{clock} · {soon}")),
    }
}

impl NextMeeting {
    /// "Now: Weekly sync", or "Next: Weekly sync · 17:00 · in 12 min".
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    fn line(&self) -> String {
        match &self.when {
            None => format!("Now: {}", self.title),
            Some(when) => format!("Next: {} · {when}", self.title),
        }
    }
}

/// A meeting title for the menu: "Meeting" for none, cut to [`MAX_TITLE_CHARS`].
fn menu_title(title: &str) -> String {
    let title = title.trim();
    let title = if title.is_empty() { "Meeting" } else { title };
    if title.chars().count() > MAX_TITLE_CHARS {
        let kept: String = title.chars().take(MAX_TITLE_CHARS - 1).collect();
        format!("{}…", kept.trim_end())
    } else {
        title.to_owned()
    }
}

/// The day since 1970-01-01 and the clock, "09:05", at `ms` on this computer's clock; `local` is
/// the offset from UTC in seconds at a time in Unix milliseconds.
fn local_time(ms: i64, local: &impl Fn(i64) -> i64) -> (i64, String) {
    let seconds = ms.div_euclid(1000) + local(ms);
    let of_day = seconds.rem_euclid(86_400);
    (
        seconds.div_euclid(86_400),
        format!("{:02}:{:02}", of_day / 3600, of_day / 60 % 60),
    )
}

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// When a past meeting started, short: "Today 15:00", "Yesterday 09:30", else its weekday and
/// date, "Mon 9 Dec", with the year when it is not this one, "Mon 9 Dec 2025".
fn past_when(start_ms: i64, now_ms: i64, local: impl Fn(i64) -> i64) -> String {
    let (day, clock) = local_time(start_ms, &local);
    let (today, _) = local_time(now_ms, &local);
    match today - day {
        0 => format!("Today {clock}"),
        1 => format!("Yesterday {clock}"),
        _ => {
            use utter_core::time::civil_from_days;
            let (year, month, date) = civil_from_days(day);
            let weekday = WEEKDAYS[(day + 3).rem_euclid(7) as usize];
            let month = MONTHS[month as usize - 1];
            if year == civil_from_days(today).0 {
                format!("{weekday} {date} {month}")
            } else {
                format!("{weekday} {date} {month} {year}")
            }
        }
    }
}

/// Shows the menu for `state` on the main thread, which takes the newest when it runs.
fn show_menu(app: &AppHandle, state: MenuState) {
    let waiting = PENDING_MENU
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .replace(state)
        .is_some();
    if waiting {
        return;
    }
    let handle = app.clone();
    let asked = app.run_on_main_thread(move || {
        let Some(state) = PENDING_MENU
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        else {
            return;
        };
        #[cfg(target_os = "macos")]
        mac::show(&handle, &state);
        #[cfg(not(target_os = "macos"))]
        windows::show(&handle, &state);
    });
    if let Err(error) = asked {
        tracing::warn!(%error, "the menu bar icon's menu not put up");
        PENDING_MENU
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}

/// An item of Tauri's menus picked: the tray's on Windows; the Mac draws its own.
pub fn menu_event(app: &AppHandle, event: &MenuEvent) {
    #[cfg(not(target_os = "macos"))]
    windows::menu_event(app, event);
    #[cfg(target_os = "macos")]
    let _ = (app, event);
}

/// Runs the menu item `what`. Called on the main thread; anything that asks Utter runs on a
/// thread of its own.
fn act(app: &AppHandle, what: &str) {
    match what {
        "fix" | "settings" => main_window::open(app),
        "claude-login" => {
            if let Err(error) = crate::claude_login::open(app) {
                tracing::warn!(%error, "Terminal was not opened on claude auth login");
            }
        }
        "update" => {
            let app = app.clone();
            spawn(move || {
                let settings = app.state::<Arc<SettingsStore>>().get();
                if let Err(why) = crate::updates::open(&settings) {
                    failed(&app, "The download page did not open.", why);
                }
            });
        }
        // The window's Meeting page follows the one recording.
        "live" => main_window::open_on(app, "meeting"),
        // Past meetings' last entry: the window's list of them all.
        "meetings" => main_window::open_on(app, "meetings"),
        // The window as it was left, on the page last shown.
        "open" => main_window::open_on(app, main_window::LAST),
        "note" => {
            if let Err(error) = crate::note_window::show(app) {
                tracing::warn!(%error, "the note pop-up was not shown from the menu");
            }
        }
        "start" => {
            let app = app.clone();
            spawn(move || start_meeting(&app, Wanted::default()));
        }
        "stop" => ask(app, "The meeting did not stop.", || Command::MeetingStop),
        "copy-last" => copy_last(app),
        "calls" => {
            let on = app
                .try_state::<Arc<SettingsStore>>()
                .is_some_and(|store| store.get().ask_to_record_calls);
            set(
                app,
                "Ask to record calls did not change.",
                vec![("ask_to_record_calls", switch(!on))],
            );
        }
        "cleanup-off" => set(
            app,
            "Cleanup did not change.",
            vec![("cleanup", switch(false))],
        ),
        "cleanup-cloud" => set(
            app,
            "Cleanup did not change.",
            vec![
                ("cleanup_engine", "cloud".into()),
                ("cleanup", switch(true)),
            ],
        ),
        "quit" => {
            tracing::info!("quit from the menu bar icon");
            app.exit(0);
        }
        _ => {
            let Some((kind, value)) = what.split_once(':') else {
                return;
            };
            let value = value.to_owned();
            match kind {
                "mic" => set(
                    app,
                    "The microphone did not change.",
                    vec![("microphone", value)],
                ),
                // Dictation's model only: meetings keep `meeting_model`.
                "model" => set(
                    app,
                    "The speech model did not change.",
                    vec![("model", value)],
                ),
                "cleanup" => set(
                    app,
                    "Cleanup did not change.",
                    vec![
                        ("cleanup_model", value),
                        ("cleanup_engine", "local".into()),
                        ("cleanup", switch(true)),
                    ],
                ),
                "summary" => set(
                    app,
                    "The meeting summary did not change.",
                    vec![("meeting_summary", value)],
                ),
                // A past meeting's page, by its id.
                "past" => main_window::open_on(app, &format!("meeting:{value}")),
                // The next meeting, by its calendar occurrence id.
                "next" => join(app, value),
                _ => {}
            }
        }
    }
}

/// Joins the meeting `event_id` names on the calendar: opens its call link, when it has one, and
/// records it under its title, as Start meeting records. On a thread of its own, since the
/// calendar is read again.
fn join(app: &AppHandle, event_id: String) {
    const HEADLINE: &str = "The meeting did not start.";
    let app = app.clone();
    spawn(move || {
        let Some(event) = crate::calendar::find(&event_id, crate::history::now_ms()) else {
            failed(&app, HEADLINE, "It is no longer on the calendar.".into());
            return;
        };
        let joining = joining(&event);
        let mut opened = false;
        if let Some(link) = joining.link {
            match utter_platform::browser::open(link) {
                Ok(()) => opened = true,
                Err(error) => tracing::warn!(%error, "the meeting's call link was not opened"),
            }
        }
        let wanted = Wanted {
            title: joining.title.map(str::to_owned),
            joined: opened,
        };
        start_meeting(&app, wanted);
    });
}

/// Records the meeting `wanted`, or says on the overlay why it did not start and what sees to it.
fn start_meeting(app: &AppHandle, wanted: Wanted) {
    let reply = reply(
        app,
        Command::MeetingStart {
            follows: false,
            title: wanted.title.clone(),
        },
    );
    if !reply.ok {
        let refused = Refused {
            why: reply.error.unwrap_or_default(),
            fix: reply.fix,
        };
        overlay::meeting_refused(app, refused, wanted);
    } else if wanted.joined {
        // Recording a call it joined, it stops when that call ends.
        app.state::<Arc<Calls>>().stops_with_the_call();
    }
}

/// What joining a calendar event does with it.
#[derive(Debug, PartialEq)]
struct Joining<'a> {
    /// The call link to open: a web address only, so it is never taken for a file or an app.
    link: Option<&'a str>,
    /// The title to record the meeting under; `None` for an event with none.
    title: Option<&'a str>,
}

fn joining(event: &CalendarEvent) -> Joining<'_> {
    Joining {
        link: event
            .link
            .as_deref()
            .filter(|link| link.starts_with("https://") || link.starts_with("http://")),
        title: Some(event.title.trim()).filter(|title| !title.is_empty()),
    }
}

/// Puts the last dictation's words on the clipboard, on a thread of its own; a failure shows on
/// the overlay.
fn copy_last(app: &AppHandle) {
    let app = app.clone();
    spawn(move || {
        let copied = app
            .state::<HistoryState>()
            .get()
            .and_then(|history| history_actions::copy_last_dictation(&history));
        if let Err(why) = copied {
            failed(&app, "The last dictation was not copied.", why);
        }
    });
}

/// A switch's value as `utter config` takes it.
fn switch(on: bool) -> String {
    if on { "on" } else { "off" }.to_owned()
}

/// Saves `settings` (key, value) in order, as `utter config` saves them, on a thread of its
/// own; the first one refused stops the rest and shows on the overlay under `headline`.
fn set(app: &AppHandle, headline: &'static str, settings: Vec<(&'static str, String)>) {
    asks(app, headline, move || {
        settings
            .into_iter()
            .map(|(key, value)| Command::ConfigSet {
                key: key.to_owned(),
                value,
            })
            .collect()
    });
}

/// Asks Utter what `command` makes, as `utter` and the window ask it, on a thread of its own;
/// a failure shows on the overlay under `headline`.
fn ask(
    app: &AppHandle,
    headline: &'static str,
    command: impl FnOnce() -> Command + Send + 'static,
) {
    asks(app, headline, move || vec![command()]);
}

/// Asks Utter each of `commands` in order, as [`ask`] does one; the first that fails stops the
/// rest.
fn asks(
    app: &AppHandle,
    headline: &'static str,
    commands: impl FnOnce() -> Vec<Command> + Send + 'static,
) {
    let app = app.clone();
    spawn(move || {
        if let Some(why) = commands()
            .into_iter()
            .find_map(|command| answer(&app, command).err())
        {
            failed(&app, headline, why);
        }
    });
}

/// Shows a menu item's failure on the overlay: `headline`, and `why` under it.
fn failed(app: &AppHandle, headline: &str, why: String) {
    tracing::warn!(%why, headline, "a menu bar item failed");
    overlay::tell(
        app,
        OverlayState::Notice {
            kind: NoticeKind::Problem,
            headline: headline.to_owned(),
            detail: why,
            opens: None,
        },
        FAILURE_NOTICE_TIME,
    );
}

/// Runs `command` as the socket would and returns its error, if any.
fn answer(app: &AppHandle, command: Command) -> Result<(), String> {
    let reply = reply(app, command);
    if reply.ok {
        Ok(())
    } else {
        Err(reply.error.unwrap_or_default())
    }
}

/// Runs `command` as the socket would. The menu is rebuilt afterwards either way.
fn reply(app: &AppHandle, command: Command) -> Reply {
    let mut nothing = |_| Ok(());
    let answer = crate::control::answer(app, command, &mut Progress::to(&mut nothing));
    if let Some(then) = answer.then {
        then();
    }
    FORCE_REBUILD.store(true, Ordering::SeqCst);
    nudge();
    answer.reply
}

fn spawn(run: impl FnOnce() + Send + 'static) {
    if let Err(error) = std::thread::Builder::new()
        .name("utter-tray-item".into())
        .spawn(run)
    {
        tracing::warn!(%error, "a menu bar item did not run");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(title: &str, link: Option<&str>) -> CalendarEvent {
        CalendarEvent {
            id: "abc@2026".into(),
            title: title.into(),
            start_ms: 0,
            end_ms: 1,
            attendees: Vec::new(),
            link: link.map(str::to_owned),
            service: None,
            calendar: None,
        }
    }

    #[test]
    fn joining_opens_the_call_link_and_names_the_meeting() {
        let meet = event(
            " Weekly sync ",
            Some("https://meet.google.com/abc-defg-hij"),
        );
        assert_eq!(
            joining(&meet),
            Joining {
                link: Some("https://meet.google.com/abc-defg-hij"),
                title: Some("Weekly sync"),
            }
        );
        // No call link: only recorded, under its title.
        assert_eq!(
            joining(&event("Weekly sync", None)),
            Joining {
                link: None,
                title: Some("Weekly sync"),
            }
        );
        // An event with no title is recorded under the usual name; an address that is not a web
        // one is not opened.
        assert_eq!(
            joining(&event("  ", Some("/Applications/Calculator.app"))),
            Joining {
                link: None,
                title: None,
            }
        );
    }

    /// Tue 20 Oct 2026, 15:00 in India (09:30 UTC).
    const NOW: i64 = 1_792_488_600_000;

    fn india(_: i64) -> i64 {
        19_800
    }

    fn device(id: &str, name: &str, is_default: bool, built_in: bool) -> InputDevice {
        InputDevice {
            id: id.into(),
            name: name.into(),
            is_default,
            built_in,
        }
    }

    #[test]
    fn the_hold_key_shows_with_the_macs_symbols() {
        let expected = |mac: &str, other: &str| {
            if cfg!(target_os = "macos") {
                mac.to_owned()
            } else {
                other.to_owned()
            }
        };
        assert_eq!(
            key_symbols("Right Option"),
            expected("Right ⌥", "Right Option")
        );
        assert_eq!(
            key_symbols("Ctrl + Right Option"),
            expected("⌃ Right ⌥", "Ctrl + Right Option")
        );
        assert_eq!(key_symbols("Fn"), "Fn");
    }

    #[test]
    fn microphones_are_offered_as_setup_offers_them() {
        let devices = [
            device("mac", "MacBook Pro Microphone", false, true),
            device("pods", "AirPods", true, false),
        ];
        let (choices, chosen) = mic_choices(&devices, None);
        let labels: Vec<&str> = choices.iter().map(|(_, label)| label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Built-in · MacBook Pro Microphone",
                "System default · AirPods",
                "AirPods"
            ]
        );
        assert_eq!(chosen, "");
        // The built-in one named by its id is the built-in choice.
        assert_eq!(mic_choices(&devices, Some("mac")).1, "");
        assert_eq!(mic_choices(&devices, Some("system")).1, "system");
        let (choices, chosen) = mic_choices(&devices, Some("usb"));
        assert_eq!(chosen, "usb");
        // A chosen one not connected says which stands in for it.
        assert_eq!(
            choices.last().map(|(_, label)| label.as_str()),
            Some("usb · not connected, using MacBook Pro Microphone")
        );
        let (choices, _) = mic_choices(&[device("pods", "AirPods", true, false)], None);
        assert_eq!(choices[0].1, "Built-in · none here, so the system default");
        // While the built-in one is the system default, it is listed once, as the one named.
        let alone = [
            device("mac", "MacBook Pro Microphone", true, true),
            device("iphone", "iPhone Microphone", false, false),
        ];
        let labels = |named| {
            mic_choices(&alone, named)
                .0
                .into_iter()
                .map(|(_, label)| label)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            labels(None),
            ["Built-in · MacBook Pro Microphone", "iPhone Microphone"]
        );
        assert_eq!(
            labels(Some("system")),
            [
                "System default · MacBook Pro Microphone",
                "iPhone Microphone"
            ]
        );
    }

    fn model(id: &str, purpose: &str, installed: bool) -> Model {
        Model {
            id: id.into(),
            label: format!("{id} name"),
            detail: String::new(),
            size_mb: 1.0,
            installed,
            downloadable: true,
            found_at: None,
            chosen: false,
            purpose: purpose.into(),
        }
    }

    #[test]
    fn models_are_offered_when_they_are_here() {
        let models = [
            model("nemotron-en-1120ms", "speech", true),
            model("cohere-nano", "speech", false),
            model("utter-dictation-cleanup-gemma", "cleanup", true),
        ];
        let ids = |purpose, chosen| {
            model_choices(&models, purpose, chosen)
                .into_iter()
                .map(|(id, name)| format!("{id}={name}"))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids("speech", Some("nemotron-en-1120ms")),
            ["nemotron-en-1120ms=nemotron-en-1120ms name"]
        );
        // The one chosen shows even when it is not here, so the menu checks it.
        assert_eq!(
            ids("speech", Some("cohere-nano")),
            [
                "nemotron-en-1120ms=nemotron-en-1120ms name",
                "cohere-nano=cohere-nano name"
            ]
        );
        assert_eq!(
            ids("cleanup", Some("/Users/me/mine.gguf")),
            [
                "utter-dictation-cleanup-gemma=utter-dictation-cleanup-gemma name",
                "/Users/me/mine.gguf=mine.gguf"
            ]
        );
    }

    #[test]
    fn the_next_meeting_says_how_soon() {
        let now = NOW;
        let min = 60_000;
        assert_eq!(
            next_meeting("Standup", now - min, now, india).line(),
            "Now: Standup"
        );
        assert_eq!(
            next_meeting("Standup", now + 12 * min, now, india).line(),
            "Next: Standup · 15:12 · in 12 min"
        );
        assert_eq!(
            next_meeting("Standup", now + 20_000, now, india).line(),
            "Next: Standup · 15:00 · in 1 min"
        );
        assert_eq!(
            next_meeting("Review", now + 120 * min, now, india).line(),
            "Next: Review · 17:00 · in 2 h"
        );
        assert_eq!(
            next_meeting("Review", now + 18 * 60 * min, now, india).line(),
            "Next: Review · 09:00 · tomorrow"
        );
        assert_eq!(
            next_meeting("", now + 3 * 24 * 60 * min, now, india).line(),
            "Next: Meeting · 15:00 · Fri"
        );
    }

    #[test]
    fn a_past_meeting_says_when_it_was() {
        let hour = 3_600_000;
        assert_eq!(past_when(NOW, NOW, india), "Today 15:00");
        // 00:30 today, India time.
        assert_eq!(
            past_when(NOW - 14 * hour - hour / 2, NOW, india),
            "Today 00:30"
        );
        assert_eq!(past_when(NOW - 24 * hour, NOW, india), "Yesterday 15:00");
        assert_eq!(past_when(NOW - 2 * 24 * hour, NOW, india), "Sun 18 Oct");
        assert_eq!(
            past_when(NOW - 365 * 24 * hour, NOW, india),
            "Mon 20 Oct 2025"
        );
    }
}
