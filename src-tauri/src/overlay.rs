//! The recording overlay: a window created hidden at launch that never takes focus from the
//! person's text field (reference/guides/tauri.md, "The recording overlay"). It shows dictation
//! status, notices, a call's offer and a recording meeting, rests as a small pill of tiny U's while
//! nothing goes on (or hides, with `resting_pill` off), and is left out of screen captures and
//! sharing.

use crate::meeting::Refused;
use crate::settings::{Appearance, OverlayPlace, Settings, SettingsExt, SettingsStore};
use serde::{Deserialize, Serialize};
use std::mem::Discriminant;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, Runtime, State};
use tauri_specta::Event;
use utter_common::protocol::Fix;
use utter_core::dictation::{cleanup_timeout, recording_clock};
use utter_core::shortcuts::Role;
use utter_platform::permissions::{self, PermissionKind};

pub const LABEL: &str = "overlay";
/// The widest capsule (a notice) and the tallest (a five-line notice). The window is these plus the shadow margin on every side, one size for
/// every state (`capsule.ts`).
const CARD_WIDTH: f64 = 420.0;
const CARD_HEIGHT: f64 = 11.0 + 5.0 * 18.0 + 13.0;
const SHADOW_MARGIN: f64 = 28.0;
const WIDTH: f64 = CARD_WIDTH + 2.0 * SHADOW_MARGIN;
const HEIGHT: f64 = CARD_HEIGHT + 2.0 * SHADOW_MARGIN;
/// Space between the capsule and the nearest edges of the screen's usable area.
const EDGE_GAP: f64 = 14.0;
/// How long the capsule fades before the window hides.
const FADE: Duration = Duration::from_millis(260);
/// How long a call is offered before the offer goes, recording nothing.
pub const CALL_OFFER_TIME: Duration = Duration::from_secs(25);
/// How often [`tell`] looks whether the overlay is free.
const FREE_POLL: Duration = Duration::from_millis(250);
/// The longest a notice stays up to be read.
const MAX_NOTICE_TIME: Duration = Duration::from_secs(10);
/// How long a notice that opens its fix stays, unless clicked or replaced first.
const NOTICE_WITH_FIX_TIME: Duration = Duration::from_secs(30);
/// How long a failed click on the overlay is said for, at least.
const CLICK_FAILURE_NOTICE_TIME: Duration = Duration::from_secs(4);
/// Reading speed a notice's time allows for, after its first second.
const READING_WORDS_PER_SECOND: f64 = 3.0;
/// How often the recording meeting's pill takes its clock and levels: 20 times a second, as a
/// dictation's meter does; and how often a meeting starting is looked for while none records.
const MEETING_PILL_INTERVAL: Duration = Duration::from_millis(50);
const MEETING_WATCH_INTERVAL: Duration = Duration::from_millis(300);
/// How often the pointer is checked while the overlay takes clicks, when the pointer is within
/// `NEAR_DISTANCE` of the panel.
const POINTER_POLL_NEAR: Duration = Duration::from_millis(50);
/// How often the pointer is checked otherwise.
const POINTER_POLL_FAR: Duration = Duration::from_millis(200);
/// How long the pointer stays on the resting pill before it says its key, so one passing over
/// changes nothing.
const HINT_AFTER: Duration = Duration::from_millis(120);
/// How often the resting pill looks whether the pointer is on another screen, or the screen's
/// usable area changed.
const FOLLOW_INTERVAL: Duration = Duration::from_secs(1);
/// How far from the panel, in points, the pointer is checked at the full rate.
const NEAR_DISTANCE: f64 = 150.0;
/// Room around the panel that still counts as over it, in points.
const POINTER_SLACK: f64 = 4.0;

/// The settings the overlay draws with: its look and the capsule's place. Sent to every window
/// after every settings change, so the window and the note pop-up follow the theme too.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
#[serde(rename_all = "camelCase")]
pub struct OverlayLook {
    pub appearance: Appearance,
    /// The overlay floats in the screen's upper half, so it sits against the window's top edge
    /// and grows down; else against its bottom edge, growing up.
    pub top: bool,
    /// The overlay sits on a side or in the middle (`OverlayPlace::stands`), so a dictation's
    /// and a meeting's pill stand up; everything else lies flat wherever it is.
    pub standing: bool,
}

impl OverlayLook {
    /// The look for `settings`, at the place the overlay shows now (`shown_place`).
    fn of(settings: &Settings) -> Self {
        let place = shown_place(settings.overlay_place);
        Self {
            appearance: settings.appearance,
            top: place.is_some_and(OverlayPlace::in_upper_half),
            standing: place.is_some_and(OverlayPlace::stands),
        }
    }
}

/// Where the overlay shows now: where it was put (`placed`), or the bottom middle while a call's
/// offer shows, which always sits there.
fn shown_place(placed: Option<OverlayPlace>) -> Option<OverlayPlace> {
    placed.filter(|_| !FIXED.load(Ordering::SeqCst))
}

/// The overlay's look and place, as the settings say.
#[tauri::command]
pub async fn overlay_look(settings: State<'_, Arc<SettingsStore>>) -> Result<OverlayLook, String> {
    Ok(OverlayLook::of(&settings.get()))
}

/// The OS's theme for an appearance: none follows the system.
fn theme(appearance: Appearance) -> Option<tauri::Theme> {
    match appearance {
        Appearance::System => None,
        Appearance::Light => Some(tauri::Theme::Light),
        Appearance::Dark => Some(tauri::Theme::Dark),
    }
}

/// Puts the app's theme in line with the settings and tells every window the look: from Settings,
/// `utter config set` or a hand edit of settings.toml alike. Also called once at launch.
pub fn settings_changed(app: &AppHandle, settings: &Settings) {
    app.set_theme(theme(settings.appearance));
    let look = OverlayLook::of(settings);
    if let Err(error) = look.emit(app) {
        tracing::warn!(%error, "the look not sent");
    }
    // On its own thread: this one holds the settings, which showing the overlay reads.
    let handle = app.clone();
    std::thread::spawn(move || {
        let _changing = STATE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let ready = resting(&handle.state::<Arc<SettingsStore>>().get());
        let changed = {
            let mut kept = READY.lock().unwrap_or_else(PoisonError::into_inner);
            let changed = *kept != ready;
            *kept = ready;
            changed
        };
        if changed && IDLE.load(Ordering::SeqCst) {
            change(&handle, OverlayState::Hidden);
        }
    });
}

/// The pill shown while nothing goes on, with the key that dictates: the one held, else the one
/// pressed. `None` when the settings turn it off.
fn resting(settings: &Settings) -> Option<OverlayState> {
    let key = |role| settings.key_in_effect(role).filter(|key| key != "off");
    let held = key(Role::Hold);
    settings.resting_pill.then(|| OverlayState::Resting {
        hold: held.is_some(),
        key: held.or_else(|| key(Role::Toggle)),
        pointed: false,
    })
}

/// The page is listening: it gets what rests now, sent before it could hear it.
#[tauri::command]
pub async fn overlay_ready(app: AppHandle) -> Result<(), String> {
    let _changing = STATE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    if IDLE.load(Ordering::SeqCst) {
        change(&app, OverlayState::Hidden);
    }
    Ok(())
}

/// What the overlay shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
#[serde(tag = "phase", rename_all = "camelCase")]
pub enum OverlayState {
    Hidden,
    /// Nothing goes on: a small pill of tiny U's. With the pointer on it (`pointed`) it says the key
    /// that dictates, held (`hold`) or pressed; `None` with neither set or for a key with no name.
    Resting {
        key: Option<String>,
        hold: bool,
        pointed: bool,
    },
    /// `level` is 0.0..=1.0; `clock` is how long the recording has run, "0:07"; `hands_free` when
    /// no key is held for it (the Toggle key, or a double tap), so the pill offers ✕ and ✓.
    Listening {
        level: f32,
        clock: String,
        hands_free: bool,
    },
    /// `note` says a slow cleanup is still going.
    Transcribing {
        note: Option<String>,
    },
    /// Something said in a few words; `kind` picks its mark. With `opens`, a click on it opens
    /// that page of the window (`main_window::open_on`), where the problem is fixed.
    Notice {
        kind: NoticeKind,
        headline: String,
        detail: String,
        opens: Option<String>,
    },
    /// A call was noticed: Record, a cross and a ring that runs out in [`CALL_OFFER_TIME`].
    CallOffer {
        name: String,
    },
    /// A meeting did not start: `why`, a cross and the button that sees to it. Up until it is
    /// pressed, a meeting records, or the call ends ([`meeting_refused`]).
    MeetingRefused {
        why: String,
        fix: Fix,
    },
    /// A meeting records: how long, "12:04", and each side's level, 0.0..=1.0, you (the
    /// microphone) and them (the call). Shown whenever nothing else is; a click on it opens the
    /// live transcript.
    Meeting {
        clock: String,
        you: f32,
        them: f32,
    },
    /// The meeting `id` stopped short or silent: "Short meeting · 0:12" (`headline` · `clock`),
    /// Keep and Discard (`meeting_keep`).
    KeepMeeting {
        id: String,
        headline: String,
        clock: String,
    },
}

/// What a notice tells: a problem's headline is drawn in the late colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum NoticeKind {
    /// Something went as hoped: a word was learned.
    Done,
    /// Something to know that needs nothing: a meeting stopped, another microphone is used.
    News,
    /// Something went wrong, and usually what to do about it.
    Problem,
}

/// Which message `state` is: a dictation's steps, listening to transcribing, are one, so the pill
/// stays on its screen while the pointer moves; every other kind is its own.
fn message(state: &OverlayState) -> Discriminant<OverlayState> {
    match state {
        OverlayState::Listening { .. } | OverlayState::Transcribing { .. } => {
            std::mem::discriminant(&OverlayState::Transcribing { note: None })
        }
        other => std::mem::discriminant(other),
    }
}

impl OverlayState {
    /// Listening at `level`, `seconds` into the recording.
    pub fn listening(level: f32, seconds: f64, hands_free: bool) -> Self {
        Self::Listening {
            level,
            clock: recording_clock::text(recording_clock::elapsed_seconds(0.0, seconds)),
            hands_free,
        }
    }
}

/// Whether the overlay is shown or about to be (false from the start of its fade).
static VISIBLE: AtomicBool = AtomicBool::new(false);
/// Whether the pointer on the panel is the overlay's, to click or drag it, not the app's under it.
static INTERACTIVE: AtomicBool = AtomicBool::new(false);
/// The notice shown, if one is: `Some` of the page it opens when clicked, if it opens one.
static NOTICE_OPENS: Mutex<Option<Option<String>>> = Mutex::new(None);
/// Whether the window takes clicks now: the pointer is over the panel.
static POINTER_OVER: AtomicBool = AtomicBool::new(false);
/// The panel's width, height, corner radius and distance from the window's edges in points, as
/// the webview last reported them.
static PANEL_SHAPE: Mutex<(f64, f64, f64, f64)> = Mutex::new((0.0, 0.0, 0.0, SHADOW_MARGIN));
/// Whether a call's offer is shown.
static OFFERING: AtomicBool = AtomicBool::new(false);
/// Whether a meeting's refusal is shown.
static REFUSING: AtomicBool = AtomicBool::new(false);
/// The recording refused last, for its Try again.
static REFUSED: Mutex<Option<Wanted>> = Mutex::new(None);
/// Whether a dictation shows: loading, recording or finishing.
static DICTATING: AtomicBool = AtomicBool::new(false);
/// What the overlay asks now, which ⌥↩ and ⌥⎋ answer; `None` while it asks nothing.
static ASKED: Mutex<Option<Asked>> = Mutex::new(None);
/// The meeting whose Keep or Discard is shown, if any.
static KEEP_ASKED: Mutex<Option<String>> = Mutex::new(None);
/// Whether a dictation's recording is shown, so its meter may update it.
static LISTENING: AtomicBool = AtomicBool::new(false);
/// Whether nothing is going on: the overlay hidden, at rest or showing the recording meeting.
static IDLE: AtomicBool = AtomicBool::new(true);
/// The recording meeting's pill, shown in place of nothing (`watch_meeting`); `None` while no
/// meeting records.
static MEETING: Mutex<Option<OverlayState>> = Mutex::new(None);
/// The resting pill, shown in place of nothing while no meeting records ([`resting`]); `None`
/// when turned off.
static READY: Mutex<Option<OverlayState>> = Mutex::new(None);
/// Whether the resting pill shows, and whether it shows its key.
static RESTS: AtomicBool = AtomicBool::new(false);
static POINTED: AtomicBool = AtomicBool::new(false);
/// Whether the overlay is being dragged.
static DRAGGED: AtomicBool = AtomicBool::new(false);
/// Whether the meeting's pill shows.
static MEETING_SHOWN: AtomicBool = AtomicBool::new(false);
/// Whether what shows sits at the bottom middle wherever the overlay was put: a call's offer.
static FIXED: AtomicBool = AtomicBool::new(false);
/// Bumped on every show, so a hide after the fade only hides the capsule it faded.
static SHOW_COUNT: AtomicU64 = AtomicU64::new(0);
/// Bumped on every change, so a delayed hide only hides the state it was asked for.
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// Held while the state changes, so "unless something else was shown meanwhile" is checked and
/// acted on in one step.
static STATE_LOCK: Mutex<()> = Mutex::new(());
/// The message shown, for placing each new one on the pointer's screen; `None` while hidden.
static SHOWN_MESSAGE: Mutex<Option<Discriminant<OverlayState>>> = Mutex::new(None);
/// Where the overlay was last placed, from the main display's top-left in [`pointer`]'s units;
/// `None` before it is placed.
static PLACED_AT: Mutex<Option<(f64, f64)>> = Mutex::new(None);

#[cfg(target_os = "macos")]
tauri_nspanel::tauri_panel! {
    panel!(OverlayPanel {
        config: {
            can_become_key_window: false,
            is_floating_panel: true
        }
    })
}

/// Creates the hidden overlay window. Called once from `setup`, on the main thread.
pub fn create<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let url = tauri::WebviewUrl::App("overlay.html".into());
    // Named for the window lists the OS shows.
    let title = format!("{} overlay", app.package_info().name);

    #[cfg(target_os = "macos")]
    {
        use tauri_nspanel::{CollectionBehavior, PanelBuilder, PanelLevel, StyleMask};
        let size = tauri::Size::Logical(tauri::LogicalSize::new(WIDTH, HEIGHT));
        let panel = PanelBuilder::<_, OverlayPanel<R>>::new(app, LABEL)
            .url(url)
            .title(title)
            .size(size)
            .level(PanelLevel::Status)
            .has_shadow(false)
            .transparent(true)
            .no_activate(true)
            .ignores_mouse_events(true)
            .style_mask(StyleMask::empty().borderless().nonactivating_panel())
            // Borderless before it becomes a panel: removing a title bar from a window WebKit
            // already observes aborts the launch.
            .with_window(|w| {
                w.decorations(false)
                    .transparent(true)
                    .focusable(false)
                    .content_protected(true)
                    // A click on the panel reaches the page without making Utter active.
                    .accept_first_mouse(true)
            })
            .collection_behavior(
                CollectionBehavior::new()
                    .can_join_all_spaces()
                    .full_screen_auxiliary(),
            )
            .build()?;
        panel.hide();
    }

    #[cfg(not(target_os = "macos"))]
    {
        let window = tauri::WebviewWindowBuilder::new(app, LABEL, url)
            .title(title)
            .inner_size(WIDTH, HEIGHT)
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .resizable(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .focusable(false)
            .focused(false)
            .visible(false)
            .content_protected(true)
            .build()?;
        window.set_ignore_cursor_events(true)?;
        #[cfg(windows)]
        utter_platform::window::make_overlay(window.hwnd()?.0 as isize);
    }
    watch_pointer(app.clone());
    watch_meeting(app.clone());
    Ok(())
}

/// Lets clicks on the overlay through to the app under it, or takes them.
fn let_clicks_through<R: Runtime>(
    window: &tauri::WebviewWindow<R>,
    through: bool,
) -> tauri::Result<()> {
    #[cfg(windows)]
    utter_platform::window::let_clicks_through(window.hwnd()?.0 as isize, through);
    #[cfg(not(windows))]
    window.set_ignore_cursor_events(through)?;
    Ok(())
}

/// Follows the pointer while the overlay takes clicks: the window takes them only while the
/// pointer is over the panel. The pointer is read less often while it is far from the panel.
/// Runs for the app's life.
fn watch_pointer<R: Runtime>(app: AppHandle<R>) {
    std::thread::spawn(move || {
        let mut wait = POINTER_POLL_FAR;
        let mut came_on: Option<Instant> = None;
        let mut followed = Instant::now();
        loop {
            std::thread::sleep(wait);
            let taking = VISIBLE.load(Ordering::SeqCst) && INTERACTIVE.load(Ordering::SeqCst);
            let (over, distance) = taking
                .then(|| pointer().and_then(|at| pointer_on_panel(&app, at)))
                .flatten()
                .unwrap_or((false, f64::INFINITY));
            wait = if distance > NEAR_DISTANCE {
                POINTER_POLL_FAR
            } else {
                POINTER_POLL_NEAR
            };
            came_on = over.then(|| came_on.unwrap_or_else(Instant::now));
            point_at_resting(&app, came_on.is_some_and(|at| at.elapsed() >= HINT_AFTER));
            if followed.elapsed() >= FOLLOW_INTERVAL {
                followed = Instant::now();
                if !over {
                    follow_screen(&app);
                }
            }
            if POINTER_OVER.swap(over, Ordering::SeqCst) == over {
                continue;
            }
            let handle = app.clone();
            let switched = app.run_on_main_thread(move || {
                if let Some(window) = handle.get_webview_window(LABEL)
                    && let Err(error) = let_clicks_through(&window, !over)
                {
                    tracing::warn!(%error, "overlay clicks not switched");
                }
            });
            if let Err(error) = switched {
                tracing::warn!(%error, "overlay clicks not switched");
            }
        }
    });
}

/// Shows the resting pill's key while the pointer is on it (`on`), if it is the resting pill that
/// shows.
fn point_at_resting<R: Runtime>(app: &AppHandle<R>, on: bool) {
    let differs = || RESTS.load(Ordering::SeqCst) && POINTED.load(Ordering::SeqCst) != on;
    if !differs() {
        return;
    }
    let _changing = STATE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let ready = READY.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if differs()
        && let Some(OverlayState::Resting { key, hold, .. }) = ready
    {
        change(
            app,
            OverlayState::Resting {
                key,
                hold,
                pointed: on,
            },
        );
    }
}

/// Moves the resting pill to its place on the pointer's screen, when that is another screen or
/// the screen's usable area changed (the Dock came or went).
fn follow_screen<R: Runtime>(app: &AppHandle<R>) {
    if !RESTS.load(Ordering::SeqCst) || DRAGGED.load(Ordering::SeqCst) {
        return;
    }
    if let Some(monitor) = pointer_screen(app) {
        place_on(app, &monitor);
    }
}

/// Keeps the recording meeting's pill current, 20 times a second while one records: shown when
/// nothing else is, updated in place while it shows, taken down when the meeting stops. Runs for
/// the app's life.
fn watch_meeting<R: Runtime>(app: AppHandle<R>) {
    std::thread::spawn(move || {
        loop {
            let live = app
                .try_state::<Arc<crate::meeting::Meetings>>()
                .and_then(|meetings| meetings.live());
            let pill = live.map(|live| OverlayState::Meeting {
                clock: recording_clock::text(recording_clock::elapsed_seconds(0.0, live.seconds)),
                you: live.you,
                them: live.them,
            });
            let recording = pill.is_some();
            {
                let _changing = STATE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
                (*MEETING.lock().unwrap_or_else(PoisonError::into_inner)).clone_from(&pill);
                match pill {
                    Some(pill) if MEETING_SHOWN.load(Ordering::SeqCst) => {
                        if let Err(error) = pill.emit_to(&app, LABEL) {
                            tracing::warn!(%error, "the meeting's pill not sent");
                        }
                    }
                    // Nothing shows: the pill comes up.
                    Some(_) if IDLE.load(Ordering::SeqCst) => {
                        change(&app, OverlayState::Hidden);
                    }
                    None if MEETING_SHOWN.load(Ordering::SeqCst) => {
                        change(&app, OverlayState::Hidden);
                    }
                    _ => {}
                }
            }
            std::thread::sleep(if recording {
                MEETING_PILL_INTERVAL
            } else {
                MEETING_WATCH_INTERVAL
            });
        }
    });
}

/// The pointer in the units the OS lays out screens in: points on the Mac, pixels on Windows.
/// Any thread.
fn pointer() -> Option<(f64, f64)> {
    utter_platform::pointer::location()
}

/// How many of [`pointer`]'s units a point is on the overlay's display: 1 on the Mac, the
/// display's scale on Windows.
fn units_per_point<R: Runtime>(app: &AppHandle<R>) -> Option<f64> {
    if cfg!(target_os = "macos") {
        return Some(1.0);
    }
    app.get_webview_window(LABEL)?.scale_factor().ok()
}

/// [`units_per_point`] on `monitor`.
fn units_per_point_on(monitor: &tauri::Monitor) -> f64 {
    if cfg!(target_os = "macos") {
        1.0
    } else {
        monitor.scale_factor()
    }
}

/// A window position at `(x, y)` in [`pointer`]'s units.
fn position_at((x, y): (f64, f64)) -> tauri::Position {
    if cfg!(target_os = "macos") {
        tauri::Position::Logical(tauri::LogicalPosition::new(x, y))
    } else {
        tauri::Position::Physical(tauri::PhysicalPosition::new(
            x.round() as i32,
            y.round() as i32,
        ))
    }
}

/// Whether the pointer, at `(pointer_x, pointer_y)`, is within the panel as the webview last drew
/// it, and how far it is from the panel in points; `None` before the overlay is placed.
fn pointer_on_panel<R: Runtime>(
    app: &AppHandle<R>,
    (pointer_x, pointer_y): (f64, f64),
) -> Option<(bool, f64)> {
    let (left, top) = (*PLACED_AT.lock().unwrap_or_else(PoisonError::into_inner))?;
    let scale = units_per_point(app)?;
    // The panel is in points.
    let (x, y) = ((pointer_x - left) / scale, (pointer_y - top) / scale);
    let (width, height, _, margin) = *PANEL_SHAPE.lock().ok()?;
    let (left, top) = panel_origin(upper_half(app), width, height, margin);
    let over = x >= left - POINTER_SLACK
        && x <= left + width + POINTER_SLACK
        && y >= top - POINTER_SLACK
        && y <= top + height + POINTER_SLACK;
    let off_x = (left - x).max(x - left - width).max(0.0);
    let off_y = (top - y).max(y - top - height).max(0.0);
    Some((over, off_x.hypot(off_y)))
}

/// Shows `state`, showing the window or fading the capsule out and then hiding it as needed. Any
/// thread.
pub fn set<R: Runtime>(app: &AppHandle<R>, state: OverlayState) {
    let _changing = STATE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    change(app, state);
}

/// Updates a dictation's recording to `state` (a new level and clock) only while one is shown,
/// so a meter running on its own thread never brings it back over what came after it.
pub fn set_listening<R: Runtime>(app: &AppHandle<R>, state: OverlayState) {
    let _changing = STATE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    if LISTENING.load(Ordering::SeqCst) {
        change(app, state);
    }
}

/// Shows `state` only when nothing was shown since `generation`; the new generation when shown.
fn set_unless_moved<R: Runtime>(
    app: &AppHandle<R>,
    state: OverlayState,
    generation: u64,
) -> Option<u64> {
    let _changing = STATE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    (GENERATION.load(Ordering::SeqCst) == generation).then(|| change(app, state))
}

/// [`set`]'s work, with `STATE_LOCK` held; returns the new generation. Nothing to show is the
/// recording meeting's pill while one records, else the resting pill unless it is turned off.
fn change<R: Runtime>(app: &AppHandle<R>, state: OverlayState) -> u64 {
    let state = match state {
        OverlayState::Hidden => {
            let kept = |pill: &Mutex<Option<OverlayState>>| {
                pill.lock().unwrap_or_else(PoisonError::into_inner).clone()
            };
            kept(&MEETING)
                .or_else(|| kept(&READY))
                .unwrap_or(OverlayState::Hidden)
        }
        state => state,
    };
    let rests = matches!(state, OverlayState::Resting { .. });
    RESTS.store(rests, Ordering::SeqCst);
    POINTED.store(
        matches!(state, OverlayState::Resting { pointed: true, .. }),
        Ordering::SeqCst,
    );
    let meeting = matches!(state, OverlayState::Meeting { .. });
    MEETING_SHOWN.store(meeting, Ordering::SeqCst);
    // A call's offer sits at the bottom middle: the page hears the look for it before the state.
    let fixed = matches!(state, OverlayState::CallOffer { .. });
    if FIXED.swap(fixed, Ordering::SeqCst) != fixed
        && let Some(settings) = app.try_state::<Arc<SettingsStore>>()
        && let Err(error) = OverlayLook::of(&settings.get()).emit(app)
    {
        tracing::warn!(%error, "the look not sent");
    }
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    OFFERING.store(
        matches!(state, OverlayState::CallOffer { .. }),
        Ordering::SeqCst,
    );
    REFUSING.store(
        matches!(state, OverlayState::MeetingRefused { .. }),
        Ordering::SeqCst,
    );
    LISTENING.store(
        matches!(state, OverlayState::Listening { .. }),
        Ordering::SeqCst,
    );
    DICTATING.store(
        matches!(
            state,
            OverlayState::Listening { .. } | OverlayState::Transcribing { .. }
        ),
        Ordering::SeqCst,
    );
    let hidden = state == OverlayState::Hidden;
    let new_message = {
        let mut shown = SHOWN_MESSAGE.lock().unwrap_or_else(PoisonError::into_inner);
        let message = (!hidden).then(|| message(&state));
        let new = message.is_some() && *shown != message;
        *shown = message;
        new
    };
    // The meeting's pill and the resting one give way to anything, as nothing would.
    IDLE.store(hidden || meeting || rests, Ordering::SeqCst);
    let asked = Asked::of(&state);
    let opens = match &state {
        OverlayState::Notice { opens, .. } => Some(opens.clone()),
        _ => None,
    };
    // A notice takes a click: one that opens its fix opens it, any other goes away; the meeting's
    // pill opens the live transcript; the resting pill is dragged; a refusal has its buttons.
    let refused = REFUSING.load(Ordering::SeqCst);
    INTERACTIVE.store(
        asked.is_some() || opens.is_some() || refused || meeting || rests,
        Ordering::SeqCst,
    );
    *NOTICE_OPENS.lock().unwrap_or_else(PoisonError::into_inner) = opens;
    utter_platform::hotkey::set_answer_keys_consumed(asked.is_some());
    *ASKED.lock().unwrap_or_else(PoisonError::into_inner) = asked;
    *KEEP_ASKED.lock().unwrap_or_else(PoisonError::into_inner) = match &state {
        OverlayState::KeepMeeting { id, .. } => Some(id.clone()),
        _ => None,
    };
    if let Err(error) = state.emit_to(app, LABEL) {
        tracing::warn!(%error, "overlay state not sent");
    }
    if hidden != VISIBLE.load(Ordering::SeqCst) {
        // Already shown: a new message moves to the pointer's screen; the same one stays put.
        if new_message {
            let handle = app.clone();
            let placed = app.run_on_main_thread(move || {
                if let Some(window) = handle.get_webview_window(LABEL) {
                    place(&handle, &window);
                }
            });
            if let Err(error) = placed {
                tracing::warn!(%error, "overlay not moved to the pointer's screen");
            }
        }
        return generation;
    }
    VISIBLE.store(!hidden, Ordering::SeqCst);
    let handle = app.clone();
    let changed = if hidden {
        let shows = SHOW_COUNT.load(Ordering::SeqCst);
        std::thread::spawn(move || {
            std::thread::sleep(FADE);
            if SHOW_COUNT.load(Ordering::SeqCst) == shows && !VISIBLE.load(Ordering::SeqCst) {
                let app = handle.clone();
                if let Err(error) = handle.run_on_main_thread(move || hide_now(&app)) {
                    tracing::warn!(%error, "overlay not hidden");
                }
            }
        });
        Ok(())
    } else {
        SHOW_COUNT.fetch_add(1, Ordering::SeqCst);
        app.run_on_main_thread(move || show_now(&handle))
    };
    if let Err(error) = changed {
        tracing::warn!(%error, "overlay visibility not changed");
    }
    generation
}

/// The webview reports the panel it draws, in points, so the pointer is tested against it and
/// the window kept on screen: its size, corner radius and `margin` from the window's edges.
#[tauri::command]
pub async fn overlay_capsule(
    width: f64,
    height: f64,
    radius: f64,
    margin: f64,
    app: AppHandle,
) -> Result<(), String> {
    if let Ok(mut panel) = PANEL_SHAPE.lock() {
        *panel = (
            width.clamp(1.0, CARD_WIDTH),
            height.clamp(1.0, CARD_HEIGHT),
            radius.max(0.0),
            margin.clamp(0.0, SHADOW_MARGIN),
        );
    }
    if VISIBLE.load(Ordering::SeqCst) {
        keep_on_screen(&app);
    }
    Ok(())
}

/// Whether the overlay floats in the screen's upper half where it shows now.
fn upper_half<R: Runtime>(app: &AppHandle<R>) -> bool {
    shown_place(app.state::<Arc<SettingsStore>>().get().overlay_place)
        .is_some_and(OverlayPlace::in_upper_half)
}

/// How far the pointer moves, in points, before a press on the overlay is a drag, not a click.
const DRAG_SLOP: f64 = 4.0;
/// How often a drag moves the window.
const DRAG_POLL: Duration = Duration::from_millis(16);
/// The longest a drag is followed.
const MAX_DRAG_TIME: Duration = Duration::from_secs(60);
/// A press on the overlay: while the button is held, the window follows the pointer; dropped,
/// it stays there, which `overlay_place` then keeps. True when the press moved it, false for a
/// click.
#[tauri::command]
pub async fn overlay_drag(app: AppHandle) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || drag(&app))
        .await
        .map_err(|error| error.to_string())
}

fn drag(app: &AppHandle) -> bool {
    // A call's offer stays at the bottom middle: a press on it is a click.
    if FIXED.load(Ordering::SeqCst) {
        return false;
    }
    let placed = *PLACED_AT.lock().unwrap_or_else(PoisonError::into_inner);
    let (Some(origin), Some(start), Some(scale)) = (placed, pointer(), units_per_point(app)) else {
        return false;
    };
    let held = || utter_platform::pointer::left_button_down() == Some(true);
    if !held() {
        return false;
    }
    DRAGGED.store(true, Ordering::SeqCst);
    let began = Instant::now();
    let mut at: Option<(f64, f64)> = None;
    while held() && began.elapsed() < MAX_DRAG_TIME {
        std::thread::sleep(DRAG_POLL);
        let Some(now) = pointer() else { continue };
        let (dx, dy) = (now.0 - start.0, now.1 - start.1);
        if at.is_none() && dx.hypot(dy) < DRAG_SLOP * scale {
            continue;
        }
        let next = (origin.0 + dx, origin.1 + dy);
        at = Some(next);
        move_to(app, position_at(next));
    }
    let moved = at.is_some();
    if let Some(at) = at {
        settle(app, at);
    }
    DRAGGED.store(false, Ordering::SeqCst);
    moved
}

/// Moves the overlay window to `position` and keeps where it went.
fn move_to<R: Runtime>(app: &AppHandle<R>, position: tauri::Position) {
    let Some(window) = app.get_webview_window(LABEL) else {
        return;
    };
    let moved = app.run_on_main_thread(move || {
        if window.set_position(position).is_ok() {
            remember_placed(position);
        }
    });
    if let Err(error) = moved {
        tracing::warn!(%error, "the overlay not moved");
    }
}

/// Keeps where the dropped overlay, its window at `at`, now sits as `overlay_place`:
/// its middle across, and its edge nearest the screen's edge down (the top edge in the upper half,
/// the bottom one in the lower), as shares of the usable area of the screen under its middle.
/// Then places it there, kept on that screen, against the edge it now grows from.
fn settle(app: &AppHandle, at: (f64, f64)) {
    let store = app.state::<Arc<SettingsStore>>();
    let was_top = store
        .get()
        .overlay_place
        .is_some_and(OverlayPlace::in_upper_half);
    let (width, height, _, margin) = *PANEL_SHAPE.lock().unwrap_or_else(PoisonError::into_inner);
    let (left, top) = panel_origin(was_top, width, height, margin);
    // The panel in the desktop's units, as `at` is.
    let Some(scale) = units_per_point(app) else {
        return;
    };
    let (width, height) = (width * scale, height * scale);
    let (panel_left, panel_top) = (at.0 + left * scale, at.1 + top * scale);
    let middle = (panel_left + width / 2.0, panel_top + height / 2.0);
    let monitor = app
        .monitor_from_point(middle.0, middle.1)
        .ok()
        .flatten()
        .or_else(|| app.primary_monitor().ok().flatten());
    let Some(monitor) = monitor else {
        return;
    };
    let points = units_per_point_on(&monitor);
    let (area_left, area_top, area_width, area_height) = area_in_points(&monitor);
    let (area_left, area_top) = (area_left * points, area_top * points);
    let (area_width, area_height) = (area_width * points, area_height * points);
    let in_upper_half = middle.1 < area_top + area_height / 2.0;
    let edge = if in_upper_half {
        panel_top
    } else {
        panel_top + height
    };
    let share = |at: f64, from: f64, across: f64| {
        let share = ((at - from) / across * f64::from(OverlayPlace::WHOLE)).round();
        share.clamp(0.0, f64::from(OverlayPlace::WHOLE)) as u16
    };
    let place = OverlayPlace {
        x: share(middle.0, area_left, area_width),
        y: share(edge, area_top, area_height),
    };
    tracing::info!(x = place.x, y = place.y, "the overlay was dragged");
    if let Err(error) =
        crate::control::update_settings(&store, |settings| settings.overlay_place = Some(place))
    {
        tracing::warn!(%error, "the overlay's new place not saved");
    }
    move_to(app, placement(&monitor, Some(place)));
}

/// Moves the shown overlay back within its screen when its panel grew past the screen's edge (a
/// wide notice near a side), keeping the place it was dropped.
fn keep_on_screen<R: Runtime>(app: &AppHandle<R>) {
    let Some(window) = app.get_webview_window(LABEL) else {
        return;
    };
    if let Some(monitor) = window.current_monitor().ok().flatten() {
        place_on(app, &monitor);
    }
}

/// Moves the shown overlay to its place on `monitor`, unless it is there.
fn place_on<R: Runtime>(app: &AppHandle<R>, monitor: &tauri::Monitor) {
    let position = placement(
        monitor,
        shown_place(app.state::<Arc<SettingsStore>>().get().overlay_place),
    );
    let placed = *PLACED_AT.lock().unwrap_or_else(PoisonError::into_inner);
    let (at_x, at_y) = in_units(position);
    let unchanged = placed.is_some_and(|(x, y)| (at_x - x).abs() < 0.5 && (at_y - y).abs() < 0.5);
    if !unchanged {
        move_to(app, position);
    }
}

/// Shows "transcribing", then at 3 s and again at 9 s says the work is still going, unless the
/// overlay has moved on meanwhile.
pub fn transcribing<R: Runtime>(app: &AppHandle<R>) {
    let mut generation = {
        let _changing = STATE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        change(app, OverlayState::Transcribing { note: None })
    };
    let handle = app.clone();
    std::thread::spawn(move || {
        let mut elapsed = 0.0;
        for at in [
            cleanup_timeout::STILL_WORKING_AFTER,
            cleanup_timeout::TAKING_LONGER_AFTER,
        ] {
            std::thread::sleep(Duration::from_secs_f64(at - elapsed));
            elapsed = at;
            let note = cleanup_timeout::cue(at).map(str::to_owned);
            match set_unless_moved(&handle, OverlayState::Transcribing { note }, generation) {
                Some(next) => generation = next,
                None => return,
            }
        }
    });
}

/// Whether nothing goes on, so a call may be offered.
pub fn idle() -> bool {
    IDLE.load(Ordering::SeqCst)
}

/// Offers the call `name` for recording, the offer going after [`CALL_OFFER_TIME`] unless
/// something else was shown meanwhile. Any thread.
pub fn offer_call<R: Runtime>(app: &AppHandle<R>, name: &str) {
    let generation = {
        let _changing = STATE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        change(
            app,
            OverlayState::CallOffer {
                name: name.to_owned(),
            },
        )
    };
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(CALL_OFFER_TIME);
        set_unless_moved(&handle, OverlayState::Hidden, generation);
    });
}

/// Takes a call's offer down if it is showing: recorded, declined, or the call ended.
pub fn withdraw_call_offer<R: Runtime>(app: &AppHandle<R>) {
    if OFFERING.load(Ordering::SeqCst) {
        set(app, OverlayState::Hidden);
    }
}

/// A click on a notice: hides it, and opens the page that fixes it when it names one.
#[tauri::command]
pub async fn overlay_notice_click(app: AppHandle) -> Result<(), String> {
    let Some(opens) = NOTICE_OPENS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
    else {
        return Ok(());
    };
    set(&app, OverlayState::Hidden);
    let Some(page) = opens else {
        return Ok(());
    };
    crate::main_window::open_asked(&app, page)
}

/// A click on the meeting's pill: the live transcript.
#[tauri::command]
pub async fn overlay_meeting_open(app: AppHandle) -> Result<(), String> {
    crate::main_window::open_on(&app, "meeting");
    Ok(())
}

/// A click on Record in a call's offer.
#[tauri::command]
pub async fn overlay_call_record(app: AppHandle) -> Result<(), String> {
    utter_platform::context::return_keyboard();
    tauri::async_runtime::spawn_blocking(move || record_call(&app))
        .await
        .map_err(|e| e.to_string())
        .and_then(|recorded| recorded)
}

/// A click on the cross in a call's offer: declines the call.
#[tauri::command]
pub async fn overlay_call_decline(
    calls: State<'_, Arc<crate::calls::Calls>>,
    app: AppHandle,
) -> Result<(), String> {
    utter_platform::context::return_keyboard();
    calls.decline(&app);
    Ok(())
}

/// A question the overlay shows, with its buttons.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    /// Record this call, or not.
    Call,
    /// Keep the meeting `id`, or discard it.
    Keep(String),
    /// Type the hands-free dictation, or throw it away.
    Dictation,
}

impl Asked {
    fn of(state: &OverlayState) -> Option<Self> {
        match state {
            OverlayState::CallOffer { .. } => Some(Self::Call),
            OverlayState::KeepMeeting { id, .. } => Some(Self::Keep(id.clone())),
            OverlayState::Listening {
                hands_free: true, ..
            } => Some(Self::Dictation),
            _ => None,
        }
    }
}

/// ⌥↩ (`yes`) or ⌥⎋ answering what the overlay asks, as its buttons would: records or declines
/// a call, keeps or discards a short meeting, types or throws away a hands-free dictation. The
/// key went to no app, so the keyboard needs no handing back.
pub fn answer(app: &AppHandle, yes: bool) {
    let asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner).clone();
    tracing::info!(?asked, yes, "the overlay answered by key");
    match asked {
        None => {}
        Some(Asked::Call) => {
            let app = app.clone();
            std::thread::spawn(move || {
                if yes {
                    let _ = record_call(&app);
                } else {
                    app.state::<Arc<crate::calls::Calls>>().decline(&app);
                }
            });
        }
        Some(Asked::Keep(id)) => {
            let app = app.clone();
            let answer = if yes {
                crate::meeting_keep::Answer::Keep
            } else {
                crate::meeting_keep::Answer::Discard
            };
            std::thread::spawn(move || crate::meeting_keep::answer(&app, &id, answer));
        }
        Some(Asked::Dictation) => answer_dictation(app, yes),
    }
}

/// Types the hands-free dictation (`yes`) or throws it away.
fn answer_dictation(app: &AppHandle, yes: bool) {
    let command = if yes {
        crate::dictation::Command::Finish
    } else {
        crate::dictation::Command::Throw
    };
    app.state::<crate::dictation::Dictation>().send(command);
}

/// A click on ✓ in a hands-free dictation: stops it and types the words.
#[tauri::command]
pub async fn overlay_dictation_finish(app: AppHandle) -> Result<(), String> {
    utter_platform::context::return_keyboard();
    answer_dictation(&app, true);
    Ok(())
}

/// A click on ✕ in a hands-free dictation: throws it away.
#[tauri::command]
pub async fn overlay_dictation_discard(app: AppHandle) -> Result<(), String> {
    utter_platform::context::return_keyboard();
    answer_dictation(&app, false);
    Ok(())
}

/// Records the call offered, saying in the overlay when it could not start.
fn record_call(app: &AppHandle) -> Result<(), String> {
    let calls = Arc::clone(&app.state::<Arc<crate::calls::Calls>>());
    calls.record(app).map_err(|refused| {
        let why = refused.why.clone();
        // In place of the offer, which would otherwise count down as if the call recorded.
        meeting_refused(app, refused, Wanted::default());
        why
    })
}

/// A recording asked for: its title when it was given one, and whether it joined a call by its
/// link, with whose end it stops.
#[derive(Debug, Clone, Default)]
pub struct Wanted {
    pub title: Option<String>,
    pub joined: bool,
}

/// Says that the meeting `wanted` did not start and why, with the button that sees to it. It stays
/// while the call is on; with no call to end it, [`NOTICE_WITH_FIX_TIME`]. A refusal nothing sees
/// to is a notice. Over a dictation it waits. Blocking.
pub fn meeting_refused(app: &AppHandle, refused: Refused, wanted: Wanted) {
    const HEADLINE: &str = "The meeting did not start.";
    tracing::warn!(why = %refused.why, fix = ?refused.fix, "a meeting did not start");
    let Some(fix) = refused.fix else {
        let notice = OverlayState::Notice {
            kind: NoticeKind::Problem,
            headline: HEADLINE.into(),
            detail: refused.why,
            opens: None,
        };
        tell(app, notice, CLICK_FAILURE_NOTICE_TIME);
        return;
    };
    *REFUSED.lock().unwrap_or_else(PoisonError::into_inner) = Some(wanted);
    let state = OverlayState::MeetingRefused {
        why: refused.why,
        fix,
    };
    let generation = loop {
        {
            let _changing = STATE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
            if !dictating() {
                break change(app, state);
            }
        }
        std::thread::sleep(FREE_POLL);
    };
    // Asked once it shows, so a call that ends from here on takes it down (`Calls::scan`).
    if app.state::<Arc<crate::calls::Calls>>().current().is_none() {
        let handle = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(NOTICE_WITH_FIX_TIME);
            set_unless_moved(&handle, OverlayState::Hidden, generation);
        });
    }
}

/// Takes a meeting's refusal down if it is showing: a meeting records, or the call ended.
pub fn withdraw_refusal<R: Runtime>(app: &AppHandle<R>) {
    if REFUSING.load(Ordering::SeqCst) {
        set(app, OverlayState::Hidden);
    }
}

/// A click on ✕ in a meeting's refusal.
#[tauri::command]
pub async fn overlay_refusal_close(app: AppHandle) -> Result<(), String> {
    utter_platform::context::return_keyboard();
    withdraw_refusal(&app);
    Ok(())
}

/// A click on the button in a meeting's refusal: the OS's microphone page, after which the call is
/// offered again, or another try.
#[tauri::command]
pub async fn overlay_refusal_fix(fix: Fix, app: AppHandle) -> Result<(), String> {
    utter_platform::context::return_keyboard();
    withdraw_refusal(&app);
    tauri::async_runtime::spawn_blocking(move || match fix {
        Fix::AllowMicrophone => {
            permissions::open_settings(PermissionKind::Microphone);
            app.state::<Arc<crate::calls::Calls>>().offer_once_allowed();
        }
        Fix::TryAgain => {
            let wanted = REFUSED
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
                .unwrap_or_default();
            match crate::meeting::start(&app, wanted.title.clone()) {
                Ok(_) if wanted.joined => {
                    app.state::<Arc<crate::calls::Calls>>()
                        .stops_with_the_call();
                }
                Ok(_) => {}
                Err(refused) => meeting_refused(&app, refused, wanted),
            }
        }
    })
    .await
    .map_err(|error| error.to_string())
}

/// Whether a dictation shows, which a stopped meeting's question waits for.
pub fn dictating() -> bool {
    DICTATING.load(Ordering::SeqCst)
}

/// Asks Keep or Discard (`state`, a [`OverlayState::KeepMeeting`]) until it is answered or its
/// time runs out, which `meeting_keep` times. Any thread.
pub fn ask_keep<R: Runtime>(app: &AppHandle<R>, state: OverlayState) {
    set(app, state);
}

/// Takes the meeting `id`'s Keep or Discard down if it is showing: answered, or its time ran out.
pub fn withdraw_keep_question<R: Runtime>(app: &AppHandle<R>, id: &str) {
    let _changing = STATE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let showing = KEEP_ASKED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_deref()
        == Some(id);
    if showing {
        change(app, OverlayState::Hidden);
    }
}

/// A click on Keep in a stopped meeting's question: it is written up.
#[tauri::command]
pub async fn overlay_meeting_keep(id: String, app: AppHandle) -> Result<(), String> {
    answer_keep(app, id, crate::meeting_keep::Answer::Keep).await
}

/// A click on Discard in a stopped meeting's question: it goes to the Trash.
#[tauri::command]
pub async fn overlay_meeting_discard(id: String, app: AppHandle) -> Result<(), String> {
    answer_keep(app, id, crate::meeting_keep::Answer::Discard).await
}

async fn answer_keep(
    app: AppHandle,
    id: String,
    answer: crate::meeting_keep::Answer,
) -> Result<(), String> {
    utter_platform::context::return_keyboard();
    tauri::async_runtime::spawn_blocking(move || {
        crate::meeting_keep::answer(&app, &id, answer);
    })
    .await
    .map_err(|error| error.to_string())
}

/// Shows `state` for `delay`, a notice for as long as it takes to read if that is longer, then
/// hides it unless something else was shown meanwhile. The hide is tied to this state's own
/// generation, so a state another thread shows between the two is never the one hidden.
pub fn show_for<R: Runtime>(app: &AppHandle<R>, state: OverlayState, delay: Duration) {
    show_when(app, state, delay, || true);
}

/// [`show_for`] for news from outside a dictation. While one shows, it waits until the overlay is
/// free again: over the pill of a hands-free dictation it would take away the buttons that end it.
pub fn tell<R: Runtime>(app: &AppHandle<R>, state: OverlayState, delay: Duration) {
    if show_when(app, state.clone(), delay, || !dictating()) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        while !show_when(&app, state.clone(), delay, idle) {
            std::thread::sleep(FREE_POLL);
        }
    });
}

/// [`show_for`]'s work if `free` says so, asked in the same step as the state changes; whether it
/// did.
fn show_when<R: Runtime>(
    app: &AppHandle<R>,
    state: OverlayState,
    delay: Duration,
    free: impl FnOnce() -> bool,
) -> bool {
    let delay = match &state {
        OverlayState::Notice { opens: Some(_), .. } => delay.max(NOTICE_WITH_FIX_TIME),
        OverlayState::Notice {
            headline, detail, ..
        } => delay.max(reading_time(headline, detail)),
        _ => delay,
    };
    let generation = {
        let _changing = STATE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        if !free() {
            return false;
        }
        change(app, state)
    };
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        set_unless_moved(&handle, OverlayState::Hidden, generation);
    });
    true
}

/// How long a notice takes to read: a second, then a second for every three words, at most
/// [`MAX_NOTICE_TIME`].
fn reading_time(headline: &str, detail: &str) -> Duration {
    let words = headline.split_whitespace().count() + detail.split_whitespace().count();
    Duration::from_secs_f64(1.0 + words as f64 / READING_WORDS_PER_SECOND).min(MAX_NOTICE_TIME)
}

/// Where the panel of `width` × `height` sits in the overlay window, centred across and `margin`
/// from its top edge when `top`, else from its bottom edge, in points from the window's top-left.
fn panel_origin(top: bool, width: f64, height: f64, margin: f64) -> (f64, f64) {
    let left = (WIDTH - width) / 2.0;
    let top = if top {
        margin
    } else {
        HEIGHT - margin - height
    };
    (left, top)
}

/// Places the overlay on the screen under the pointer, where the settings say, then shows it.
fn show_now<R: Runtime>(app: &AppHandle<R>) {
    let Some(window) = app.get_webview_window(LABEL) else {
        return;
    };
    place(app, &window);
    #[cfg(target_os = "macos")]
    {
        use tauri_nspanel::ManagerExt;
        match app.get_webview_panel(LABEL) {
            Ok(panel) => panel.show(),
            Err(error) => tracing::warn!(?error, "overlay panel missing"),
        }
    }
    #[cfg(windows)]
    match window.hwnd() {
        Ok(hwnd) => utter_platform::window::show_without_activating(hwnd.0 as isize),
        Err(error) => tracing::warn!(%error, "overlay handle missing"),
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = window.show();
}

/// Places the overlay on the screen under the pointer, where the settings say.
fn place<R: Runtime>(app: &AppHandle<R>, window: &tauri::WebviewWindow<R>) {
    let settings = app.state::<Arc<SettingsStore>>().get();
    match pointer_screen(app) {
        Some(monitor) => {
            let position = placement(&monitor, shown_place(settings.overlay_place));
            if window.set_position(position).is_ok() {
                remember_placed(position);
            }
        }
        None => tracing::warn!("no screen for the overlay"),
    }
}

/// `position` in [`pointer`]'s units, which [`position_at`] and [`placement`] make it in.
fn in_units(position: tauri::Position) -> (f64, f64) {
    match position {
        tauri::Position::Logical(at) => (at.x, at.y),
        tauri::Position::Physical(at) => (f64::from(at.x), f64::from(at.y)),
    }
}

/// Keeps where the overlay was placed, for the pointer check and a drag.
fn remember_placed(position: tauri::Position) {
    *PLACED_AT.lock().unwrap_or_else(PoisonError::into_inner) = Some(in_units(position));
}

fn hide_now<R: Runtime>(app: &AppHandle<R>) {
    #[cfg(target_os = "macos")]
    {
        use tauri_nspanel::ManagerExt;
        if let Ok(panel) = app.get_webview_panel(LABEL) {
            panel.hide();
        }
    }
    #[cfg(windows)]
    if let Some(hwnd) = app
        .get_webview_window(LABEL)
        .and_then(|window| window.hwnd().ok())
    {
        utter_platform::window::hide(hwnd.0 as isize);
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.hide();
    }
}

/// The screen under the pointer.
fn pointer_screen<R: Runtime>(app: &AppHandle<R>) -> Option<tauri::Monitor> {
    let (x, y) = pointer()?;
    app.monitor_from_point(x, y).ok().flatten()
}

/// `monitor`'s usable area in points: left, top, width, height.
fn area_in_points(monitor: &tauri::Monitor) -> (f64, f64, f64, f64) {
    let area = monitor.work_area();
    let scale = monitor.scale_factor();
    (
        f64::from(area.position.x) / scale,
        f64::from(area.position.y) / scale,
        f64::from(area.size.width) / scale,
        f64::from(area.size.height) / scale,
    )
}

/// The window's position, in points, on a usable area of `area` (left, top, width, height) for
/// `place`: the panel's middle at its share across and its nearer edge at its share down, else
/// (none set) the bottom middle `EDGE_GAP` above the bottom edge. The panel, `panel_width` wide,
/// stays at least `EDGE_GAP` inside the area.
fn window_origin(
    area: (f64, f64, f64, f64),
    place: Option<OverlayPlace>,
    panel_width: f64,
) -> (f64, f64) {
    let (left, top, width, height) = area;
    let whole = f64::from(OverlayPlace::WHOLE);
    let (middle, edge, upper) = match place {
        Some(place) => (
            left + width * f64::from(place.x) / whole,
            top + height * f64::from(place.y) / whole,
            place.in_upper_half(),
        ),
        None => (left + width / 2.0, top + height - EDGE_GAP, false),
    };
    let half = panel_width / 2.0 + EDGE_GAP;
    let middle = middle.clamp(left + half, (left + width - half).max(left + half));
    let edge = edge.clamp(top + EDGE_GAP, top + height - EDGE_GAP);
    let margin = SHADOW_MARGIN;
    let y = if upper {
        edge - margin
    } else {
        edge - (HEIGHT - margin)
    };
    (middle - WIDTH / 2.0, y)
}

/// The window's position on `monitor` for `place` ([`window_origin`]): in points on the Mac,
/// where tao reads a window's pixels at the scale of the screen it is on now, not the one it moves
/// to; in pixels elsewhere.
fn placement(monitor: &tauri::Monitor, place: Option<OverlayPlace>) -> tauri::Position {
    let (width, ..) = *PANEL_SHAPE.lock().unwrap_or_else(PoisonError::into_inner);
    let (x, y) = window_origin(area_in_points(monitor), place, width);
    let scale = units_per_point_on(monitor);
    position_at((x * scale, y * scale))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dictation_is_one_message_and_a_notice_after_it_a_new_one() {
        let dictation = message(&OverlayState::Transcribing { note: None });
        let listening = OverlayState::listening(0.5, 3.0, false);
        assert_eq!(message(&listening), dictation);
        let notice = OverlayState::Notice {
            kind: NoticeKind::Problem,
            headline: "Nothing heard".into(),
            detail: String::new(),
            opens: None,
        };
        assert_ne!(message(&notice), dictation);
    }

    #[test]
    fn the_resting_pill_names_the_key_that_dictates_and_can_be_turned_off() {
        let mut settings = Settings::default();
        let Some(OverlayState::Resting {
            key: Some(held),
            hold: true,
            pointed: false,
        }) = resting(&settings)
        else {
            panic!("it rests with the default hold key");
        };
        assert_eq!(settings.key_in_effect(Role::Hold), Some(held));
        settings.resting_pill = false;
        assert_eq!(resting(&settings), None);
    }

    #[test]
    fn the_panel_sits_its_margin_from_the_edge_it_grows_from() {
        let (width, height) = (88.0, 28.0);
        let (left, top) = panel_origin(false, width, height, 10.0);
        assert_eq!(left, (WIDTH - width) / 2.0);
        assert_eq!(top, HEIGHT - 10.0 - height);
        let (_, top) = panel_origin(true, width, height, 24.0);
        assert_eq!(top, 24.0);
    }

    #[test]
    fn the_overlay_floats_where_it_was_dropped_and_stays_on_its_screen() {
        let area = (0.0, 25.0, 1000.0, 800.0);
        let middle = |(x, _): (f64, f64)| x + WIDTH / 2.0;
        // None set: the bottom middle, its bottom edge EDGE_GAP above the area's.
        let (x, y) = window_origin(area, None, 88.0);
        assert_eq!(middle((x, y)), 500.0);
        assert_eq!(y + HEIGHT - SHADOW_MARGIN, 25.0 + 800.0 - EDGE_GAP);
        // Dropped in the upper half: its top edge where it was dropped, growing down.
        let up = OverlayPlace { x: 250, y: 100 };
        let (x, y) = window_origin(area, Some(up), 88.0);
        assert_eq!(middle((x, y)), 250.0);
        assert_eq!(y + SHADOW_MARGIN, 25.0 + 80.0);
        // In a corner, the panel stays EDGE_GAP inside the area.
        let corner = OverlayPlace { x: 0, y: 1000 };
        let (x, y) = window_origin(area, Some(corner), 88.0);
        assert_eq!(middle((x, y)), 44.0 + EDGE_GAP);
        assert_eq!(y + HEIGHT - SHADOW_MARGIN, 25.0 + 800.0 - EDGE_GAP);
    }

    #[test]
    fn a_notice_stays_as_long_as_it_takes_to_read() {
        // Six words: the three seconds a dictation's notice is shown anyway.
        assert_eq!(
            reading_time("Nothing heard", "No words were recognised."),
            Duration::from_secs(3)
        );
        assert_eq!(
            reading_time(
                "Using MacBook Pro Microphone",
                "The microphone you chose, Asha\u{2019}s AirPods, is not connected. Utter goes back to it once it is."
            ),
            Duration::from_secs(8)
        );
        assert_eq!(reading_time(&"word ".repeat(100), ""), MAX_NOTICE_TIME);
    }
}
