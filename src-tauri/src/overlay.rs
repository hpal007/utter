//! What Utter shows over other apps while it works. Recording, a dictation's or a meeting's, is the
//! circle (`circle.rs`); messages and questions are the banner (`banner.rs`). This says when each
//! comes and goes, asks the questions (a call to record, a short meeting to keep, a meeting that did
//! not start) and carries out their answers (reference/guides/tauri.md, "The recording overlay").

use crate::banner;
use crate::circle::{self, CircleSound};
use crate::meeting::Refused;
use crate::settings::{Appearance, Settings, SettingsStore};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tauri::{AppHandle, Manager, Runtime, State};
use tauri_specta::Event;
use utter_common::protocol::Fix;
use utter_core::dictation::{cleanup_timeout, recording_clock};
use utter_platform::permissions::{self, PermissionKind};

/// How long a call is offered before the offer goes, recording nothing.
pub const CALL_OFFER_TIME: Duration = Duration::from_secs(25);
/// How long a refusal stays with no call to end it, unless seen to first.
const REFUSAL_TIME: Duration = Duration::from_secs(30);
/// How often a recording meeting's circle takes its clock and levels: 20 times a second; and how
/// often a meeting starting is looked for while none records.
const MEETING_INTERVAL: Duration = Duration::from_millis(50);
const MEETING_WATCH_INTERVAL: Duration = Duration::from_millis(300);

/// The look every window draws with, sent to them all after every settings change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
#[serde(rename_all = "camelCase")]
pub struct OverlayLook {
    pub appearance: Appearance,
}

/// The look, as the settings say.
#[tauri::command]
pub async fn overlay_look(settings: State<'_, Arc<SettingsStore>>) -> Result<OverlayLook, String> {
    Ok(OverlayLook {
        appearance: settings.get().appearance,
    })
}

/// The OS's theme for an appearance: none follows the system.
fn theme(appearance: Appearance) -> Option<tauri::Theme> {
    match appearance {
        Appearance::System => None,
        Appearance::Light => Some(tauri::Theme::Light),
        Appearance::Dark => Some(tauri::Theme::Dark),
    }
}

/// Puts the app's theme in line with the settings, tells every window the look and moves the circle
/// to its place: from Settings, `utter config set` or a hand edit of settings.toml alike. Also called
/// once at launch.
pub fn settings_changed(app: &AppHandle, settings: &Settings) {
    app.set_theme(theme(settings.appearance));
    let look = OverlayLook {
        appearance: settings.appearance,
    };
    if let Err(error) = look.emit(app) {
        tracing::warn!(%error, "the look not sent");
    }
    circle::settings_changed(app);
}

/// Whether a dictation goes on: recording or being written.
static DICTATING: AtomicBool = AtomicBool::new(false);
/// Whether a dictation's recording shows, so its meter may update it.
static LISTENING: AtomicBool = AtomicBool::new(false);
/// Whether that recording is locked, so ⌥↩ and ⌥⎋ are its.
static LOCKED: AtomicBool = AtomicBool::new(false);
/// Bumped on every change, so "taking longer" is only said of the dictation it was for.
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// Held while a dictation's state changes, so it is checked and acted on in one step.
static STATE_LOCK: Mutex<()> = Mutex::new(());
/// The banner that says a dictation is taking longer than usual, while it shows.
static SLOW: Mutex<Option<u32>> = Mutex::new(None);
/// The questions asked now, each with its banner.
static ASKED: Mutex<Vec<(u32, Asked)>> = Mutex::new(Vec::new());

/// What a banner with buttons asks.
#[derive(Debug, Clone, PartialEq)]
enum Asked {
    /// Record this call, or not.
    Call,
    /// Keep the meeting with this id, or discard it.
    Keep(String),
    /// A meeting did not start: see to it, or not.
    Refused(Fix, Wanted),
}

/// Creates the hidden circle and banner. Called once from `setup`, on the main thread.
pub fn create<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    circle::create(app)?;
    banner::create(app)?;
    watch_meeting(app.clone());
    Ok(())
}

/// Keeps the recording meeting's circle current while one records. Runs for the app's life.
fn watch_meeting<R: Runtime>(app: AppHandle<R>) {
    std::thread::spawn(move || {
        let mut shown = false;
        loop {
            let live = app
                .try_state::<Arc<crate::meeting::Meetings>>()
                .and_then(|meetings| meetings.live());
            let recording = live.is_some();
            if recording || shown {
                circle::meeting(
                    &app,
                    live.map(|live| CircleSound {
                        you: live.you,
                        them: live.them,
                        clock: recording_clock::text(recording_clock::elapsed_seconds(
                            0.0,
                            live.seconds,
                        )),
                    }),
                );
            }
            shown = recording;
            std::thread::sleep(if recording {
                MEETING_INTERVAL
            } else {
                MEETING_WATCH_INTERVAL
            });
        }
    });
}

fn changing() -> MutexGuard<'static, ()> {
    STATE_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn questions() -> MutexGuard<'static, Vec<(u32, Asked)>> {
    ASKED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Shows a dictation recording: the circle rises, or takes the newest `level`, 0.0..=1.0, and
/// whether it is `hands_free` (no key is held for it: the Toggle key, or a double tap). Any thread.
pub fn listening<R: Runtime>(app: &AppHandle<R>, level: f32, hands_free: bool) {
    let _changing = changing();
    change(app, true, Some((level, hands_free)));
}

/// [`listening`] only while a recording shows, so a meter running on its own thread never brings it
/// back over what came after it.
pub fn set_listening<R: Runtime>(app: &AppHandle<R>, level: f32, hands_free: bool) {
    let _changing = changing();
    if LISTENING.load(Ordering::SeqCst) {
        change(app, true, Some((level, hands_free)));
    }
}

/// The dictation is over: typed, thrown away or failed. Any thread.
pub fn dictation_over<R: Runtime>(app: &AppHandle<R>) {
    let _changing = changing();
    change(app, false, None);
}

/// The dictation finishes: the circle drops away. When the words are still not there after
/// [`cleanup_timeout::TAKING_LONGER_AFTER`], the banner says so until they are.
pub fn writing<R: Runtime>(app: &AppHandle<R>) {
    let generation = {
        let _changing = changing();
        change(app, true, None)
    };
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs_f64(
            cleanup_timeout::TAKING_LONGER_AFTER,
        ));
        let _changing = changing();
        if GENERATION.load(Ordering::SeqCst) == generation {
            let slow = banner::keep_up(
                &handle,
                banner::Words {
                    headline: "Taking longer than usual".into(),
                    detail: "Utter is still writing your words.".into(),
                    opens: None,
                },
            );
            *SLOW.lock().unwrap_or_else(PoisonError::into_inner) = Some(slow);
        }
    });
}

/// Shows what the dictation does, with `STATE_LOCK` held; returns the new generation.
fn change<R: Runtime>(app: &AppHandle<R>, dictating: bool, recording: Option<(f32, bool)>) -> u64 {
    circle::dictation(app, recording);
    let slow = SLOW.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(slow) = slow {
        banner::withdraw(app, slow);
    }
    DICTATING.store(dictating, Ordering::SeqCst);
    LISTENING.store(recording.is_some(), Ordering::SeqCst);
    let locked = recording.is_some_and(|(_, locked)| locked);
    if LOCKED.swap(locked, Ordering::SeqCst) != locked {
        take_keys();
    }
    GENERATION.fetch_add(1, Ordering::SeqCst) + 1
}

/// Whether nothing goes on, so a call may be offered.
pub fn idle() -> bool {
    !DICTATING.load(Ordering::SeqCst) && questions().is_empty()
}

/// Asks `asked` in a banner until it is answered or withdrawn, or `time` runs out; its banner.
fn ask<R: Runtime>(
    app: &AppHandle<R>,
    asked: Asked,
    words: banner::Words,
    (no, yes): (&str, &str),
    time: Option<Duration>,
) {
    let id = banner::ask(
        app,
        words,
        banner::Buttons {
            no: no.to_owned(),
            yes: yes.to_owned(),
        },
    );
    questions().push((id, asked));
    take_keys();
    if let Some(time) = time {
        let handle = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(time);
            withdraw(&handle, |one, _| one == id);
        });
    }
}

/// Takes the questions `which` names down; the first of them.
fn withdraw<R: Runtime>(app: &AppHandle<R>, which: impl Fn(u32, &Asked) -> bool) -> Option<Asked> {
    let gone: Vec<_> = questions()
        .extract_if(.., |(id, asked)| which(*id, asked))
        .collect();
    for (id, _) in &gone {
        banner::withdraw(app, *id);
    }
    take_keys();
    gone.into_iter().next().map(|(_, asked)| asked)
}

/// The question ⌥↩ and ⌥⎋ answer: the one the banner shows now, unless it is a refusal, which has
/// only its buttons.
fn asked_by_key() -> Option<u32> {
    let shown = banner::shown()?;
    questions()
        .iter()
        .find(|(id, asked)| *id == shown && !matches!(asked, Asked::Refused(..)))
        .map(|(id, _)| *id)
}

/// Keeps ⌥↩ and ⌥⎋ from the app in front only while they answer something. The banner calls it as
/// what it shows changes.
pub fn take_keys() {
    let taken = LOCKED.load(Ordering::SeqCst) || asked_by_key().is_some();
    utter_platform::hotkey::set_answer_keys_consumed(taken);
}

/// ⌥↩ (`yes`) or ⌥⎋: types or throws away a locked dictation, else answers the question shown, as its
/// buttons would. The key went to no app, so the keyboard needs no handing back.
pub fn answer(app: &AppHandle, yes: bool) {
    if LOCKED.load(Ordering::SeqCst) {
        tracing::info!(yes, "a locked dictation ended by key");
        app.state::<crate::dictation::Dictation>().send(if yes {
            crate::dictation::Command::Finish
        } else {
            crate::dictation::Command::Throw
        });
    } else if let Some(id) = asked_by_key() {
        let app = app.clone();
        std::thread::spawn(move || answered(&app, id, yes));
    }
}

/// Carries out the answer to the question in the banner `id`, once. Blocking.
pub fn answered(app: &AppHandle, id: u32, yes: bool) {
    let Some(asked) = withdraw(app, |one, _| one == id) else {
        return;
    };
    tracing::info!(?asked, yes, "a question answered");
    let calls = || Arc::clone(&app.state::<Arc<crate::calls::Calls>>());
    match (asked, yes) {
        (Asked::Call, true) => {
            if let Err(refused) = calls().record(app) {
                meeting_refused(app, refused, Wanted::default());
            }
        }
        (Asked::Call, false) => calls().decline(app),
        (Asked::Keep(id), true) => {
            crate::meeting_keep::answer(app, &id, crate::meeting_keep::Answer::Keep);
        }
        (Asked::Keep(id), false) => {
            crate::meeting_keep::answer(app, &id, crate::meeting_keep::Answer::Discard);
        }
        (Asked::Refused(..), false) => {}
        // The OS's microphone page, after which the call is offered again.
        (Asked::Refused(Fix::AllowMicrophone, _), true) => {
            permissions::open_settings(PermissionKind::Microphone);
            calls().offer_once_allowed();
        }
        (Asked::Refused(Fix::TryAgain, wanted), true) => {
            match crate::meeting::start(app, wanted.title.clone()) {
                Ok(_) if wanted.joined => calls().stops_with_the_call(),
                Ok(_) => {}
                Err(refused) => meeting_refused(app, refused, wanted),
            }
        }
    }
}

/// Offers the call `name` for recording, for [`CALL_OFFER_TIME`]. Any thread.
pub fn offer_call<R: Runtime>(app: &AppHandle<R>, name: &str) {
    ask(
        app,
        Asked::Call,
        banner::Words {
            headline: format!("Record this {name} call?"),
            detail: String::new(),
            opens: None,
        },
        ("Not now", "Record"),
        Some(CALL_OFFER_TIME),
    );
}

/// Takes a call's offer down if it is asked: recorded, declined, or the call ended.
pub fn withdraw_call_offer<R: Runtime>(app: &AppHandle<R>) {
    withdraw(app, |_, asked| *asked == Asked::Call);
}

/// A recording asked for: its title when it was given one, and whether it joined a call by its
/// link, with whose end it stops.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wanted {
    pub title: Option<String>,
    pub joined: bool,
}

/// Says that the meeting `wanted` did not start and why, with the button that sees to it. It stays
/// while the call is on; with no call to end it, [`REFUSAL_TIME`]. A refusal nothing sees to is only
/// said.
pub fn meeting_refused(app: &AppHandle, refused: Refused, wanted: Wanted) {
    tracing::warn!(why = %refused.why, fix = ?refused.fix, "a meeting did not start");
    let words = banner::Words {
        headline: "The meeting did not start".into(),
        detail: refused.why,
        opens: None,
    };
    let Some(fix) = refused.fix else {
        banner::show(app, words);
        return;
    };
    withdraw_refusal(app);
    let on_a_call = app.state::<Arc<crate::calls::Calls>>().current().is_some();
    let yes = match fix {
        Fix::AllowMicrophone => "Allow it",
        Fix::TryAgain => "Try again",
    };
    ask(
        app,
        Asked::Refused(fix, wanted),
        words,
        ("Close", yes),
        (!on_a_call).then_some(REFUSAL_TIME),
    );
}

/// Takes a meeting's refusal down if it shows: a meeting records, or the call ended.
pub fn withdraw_refusal<R: Runtime>(app: &AppHandle<R>) {
    withdraw(app, |_, asked| matches!(asked, Asked::Refused(..)));
}

/// Asks whether to keep the meeting `id`, which was `what` ("Short meeting") and ran for `clock`,
/// until it is answered or its time runs out, which `meeting_keep` times. Any thread.
pub fn ask_keep<R: Runtime>(app: &AppHandle<R>, id: &str, what: &str, clock: &str) {
    ask(
        app,
        Asked::Keep(id.to_owned()),
        banner::Words {
            headline: format!("{what}, {clock}"),
            detail: "Keep it? Unanswered, it is kept.".into(),
            opens: None,
        },
        ("Discard", "Keep"),
        None,
    );
}

/// Takes the question about the meeting `id` down if it is asked: answered, or its time ran out.
pub fn withdraw_keep_question<R: Runtime>(app: &AppHandle<R>, id: &str) {
    withdraw(
        app,
        |_, asked| matches!(asked, Asked::Keep(one) if one == id),
    );
}
