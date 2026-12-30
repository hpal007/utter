//! The circle that shows while Utter records. A dictation's rises from the bottom edge of the screen
//! under the pointer, its bars following the voice, grey while the key is held and white once the
//! recording is locked, and lets every click through. A recording meeting's stays up with the time it
//! has run under its bars: a click opens the live transcript, and dragged, it stays where it was
//! dropped. A dictation comes before a meeting, whose circle comes back after it. One window for both;
//! the page (`src/circle/`) moves the circle inside it.

use crate::floating;
use crate::settings::{OverlayPlace, SettingsStore};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, Runtime};
use tauri_specta::Event;

pub const LABEL: &str = "circle";
/// The window: the pill the circle opens into at its widest and its shadow across, and up from the screen's bottom edge past the
/// tallest Dock.
const WIDTH: f64 = 496.0;
const HEIGHT: f64 = 260.0;
/// The circle's own size (`src/circle/shape.ts`).
const SIZE: f64 = 48.0;
/// The circle's least distance from the edges of the screen's usable area.
const EDGE_GAP: f64 = 16.0;
/// Room above the circle at its highest: its bounce and its shadow.
const HEADROOM: f64 = 28.0;
/// How long the circle takes to drop off the screen, after which its window hides.
const LEAVE: Duration = Duration::from_millis(500);
/// How often the pointer is looked at while a meeting's circle, which takes clicks, shows; and
/// otherwise.
const POINTER_POLL: Duration = Duration::from_millis(50);
const IDLE_POLL: Duration = Duration::from_millis(200);
/// How far the pointer moves, in points, before a press is a drag, not a click.
const DRAG_SLOP: f64 = 4.0;
/// How often a drag moves the window, and the longest one is followed.
const DRAG_POLL: Duration = Duration::from_millis(16);
const MAX_DRAG_TIME: Duration = Duration::from_secs(60);

/// What the circle records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum Look {
    /// A dictation while its key is held.
    Held,
    /// A dictation no key is held for.
    Locked,
    Meeting,
}

/// The circle drawn: up or on its way out, what it records, and how it comes: `rises` from the
/// screen's edge, or grows in the place it was dropped. `base` is how far its bottom sits from the
/// window's, in points. A new `arrival` is a new place, where it comes in afresh.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
#[serde(rename_all = "camelCase")]
pub struct CircleState {
    pub up: bool,
    pub look: Look,
    pub rises: bool,
    pub base: f64,
    pub arrival: u32,
}

/// The newest levels, 0.0..=1.0: you, and the call in a meeting (a dictation's is the same
/// twice); and how long a meeting has run, "12:04".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
#[serde(rename_all = "camelCase")]
pub struct CircleSound {
    pub you: f32,
    pub them: f32,
    pub clock: String,
}

/// The newest words of a dictation while it is spoken, which the circle opens into a pill for; `first`
/// is how many came before them. Each time all of them, as the newest may change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
#[serde(rename_all = "camelCase")]
pub struct CircleWords {
    pub first: u32,
    pub words: Vec<String>,
}

/// Where the circle is: its top-left, in points from the main display's, and the window's in
/// [`floating::pointer`]'s units.
#[derive(Debug, Clone, Copy)]
struct Placed {
    circle: (f64, f64),
    window: (f64, f64),
}

struct Circle {
    /// A dictation recording: its level, and whether it is locked.
    dictation: Option<(f32, bool)>,
    meeting: Option<CircleSound>,
    shown: Option<Look>,
    /// When the circle last started on its way out.
    left: Option<Instant>,
    /// Counts each time it comes or goes, so a hide only hides the circle it was for.
    moves: u64,
    drawn: CircleState,
    placed: Option<Placed>,
}

static CIRCLE: Mutex<Circle> = Mutex::new(Circle {
    dictation: None,
    meeting: None,
    shown: None,
    left: None,
    moves: 0,
    drawn: CircleState {
        up: false,
        look: Look::Held,
        rises: true,
        base: EDGE_GAP,
        arrival: 0,
    },
    placed: None,
});
/// Whether a press on the circle is being followed.
static DRAGGING: AtomicBool = AtomicBool::new(false);

fn lock() -> MutexGuard<'static, Circle> {
    CIRCLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Creates the hidden window. Called once from `setup`, on the main thread.
pub fn create<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    floating::create(app, LABEL, "circle.html", (WIDTH, HEIGHT))?;
    watch_pointer(app.clone());
    Ok(())
}

/// Shows a dictation recording at a level, locked or not; `None` once it is over. Any thread.
pub fn dictation<R: Runtime>(app: &AppHandle<R>, recording: Option<(f32, bool)>) {
    let drawn = {
        let mut circle = lock();
        circle.dictation = recording;
        refresh(app, &mut circle)
    };
    if let Some(moves) = drawn {
        redraw(app, moves);
    }
}

/// Shows the words of the dictation recording, if one still is. Any thread.
pub fn words<R: Runtime>(app: &AppHandle<R>, words: &CircleWords) {
    let circle = lock();
    if circle.dictation.is_some()
        && let Err(error) = words.emit_to(app, LABEL)
    {
        tracing::warn!(%error, "the circle's words not sent");
    }
}

/// Shows a meeting recording; `None` once none does. Any thread.
pub fn meeting<R: Runtime>(app: &AppHandle<R>, recording: Option<CircleSound>) {
    let drawn = {
        let mut circle = lock();
        circle.meeting = recording;
        refresh(app, &mut circle)
    };
    if let Some(moves) = drawn {
        redraw(app, moves);
    }
}

/// Moves a meeting's circle when its place was put back in Settings. Any thread.
pub fn settings_changed<R: Runtime>(app: &AppHandle<R>) {
    let (shown, moves) = {
        let circle = lock();
        (circle.shown, circle.moves)
    };
    if shown == Some(Look::Meeting) && !DRAGGING.load(Ordering::SeqCst) {
        draw(app, moves);
    }
}

/// What shows for what records: a dictation before a meeting.
fn wanted(dictation: Option<(f32, bool)>, meeting: bool) -> Option<Look> {
    match dictation {
        Some((_, true)) => Some(Look::Locked),
        Some((_, false)) => Some(Look::Held),
        None => meeting.then_some(Look::Meeting),
    }
}

/// Sends the newest levels and settles what shows; its count of moves when that changed, for
/// [`redraw`] once the lock is let go: on the main thread, drawing runs at once and takes it again.
fn refresh<R: Runtime>(app: &AppHandle<R>, circle: &mut Circle) -> Option<u64> {
    let mut next = wanted(circle.dictation, circle.meeting.is_some());
    if next == Some(Look::Meeting) && circle.shown != next && dropped_place(app).is_some() {
        // It comes back somewhere else: the dictation's circle leaves first. The meeting's next
        // level, in a moment, brings it.
        let leaving = circle.left.is_some_and(|at| at.elapsed() < LEAVE);
        if circle.shown.is_some() || leaving {
            next = None;
        }
    }
    let sound = match (next, circle.dictation, &circle.meeting) {
        (Some(Look::Meeting), _, Some(meeting)) => Some(meeting.clone()),
        (Some(_), Some((level, _)), _) => Some(CircleSound {
            you: level,
            them: level,
            clock: String::new(),
        }),
        _ => None,
    };
    if let Some(sound) = sound
        && let Err(error) = sound.emit_to(app, LABEL)
    {
        tracing::warn!(%error, "the circle's levels not sent");
    }
    if circle.shown == next {
        return None;
    }
    circle.shown = next;
    circle.moves += 1;
    if next.is_none() {
        circle.left = Some(Instant::now());
    }
    Some(circle.moves)
}

/// Draws the circle, and hides its window once it has left, unless it came back meanwhile.
fn redraw<R: Runtime>(app: &AppHandle<R>, moves: u64) {
    draw(app, moves);
    if lock().shown.is_some() {
        return;
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(LEAVE);
        let app = handle.clone();
        let hidden = handle.run_on_main_thread(move || {
            if lock().moves == moves {
                floating::hide(&app, LABEL);
            }
        });
        if let Err(error) = hidden {
            tracing::warn!(%error, "the circle not hidden");
        }
    });
}

/// Has the main thread place and draw what shows, unless it changed again since `moves`.
fn draw<R: Runtime>(app: &AppHandle<R>, moves: u64) {
    let handle = app.clone();
    let drawn = app.run_on_main_thread(move || {
        let mut circle = lock();
        if circle.moves != moves {
            return;
        }
        if let Some(look) = circle.shown {
            circle.drawn.look = look;
            place(&handle, &mut circle);
        }
        circle.drawn.up = circle.shown.is_some();
        send(&handle, &circle.drawn);
        if circle.drawn.up {
            floating::show(&handle, LABEL);
        }
    });
    if let Err(error) = drawn {
        tracing::warn!(%error, "the circle not drawn");
    }
}

fn send<R: Runtime>(app: &AppHandle<R>, state: &CircleState) {
    if let Err(error) = state.emit_to(app, LABEL) {
        tracing::warn!(%error, "the circle's state not sent");
    }
}

/// Where a meeting's circle was dropped; `None` for the bottom middle.
fn dropped_place<R: Runtime>(app: &AppHandle<R>) -> Option<OverlayPlace> {
    app.try_state::<Arc<SettingsStore>>()?.get().overlay_place
}

/// Puts the window where the circle it shows belongs, on the screen under the pointer, unless it is
/// there. Main thread.
fn place<R: Runtime>(app: &AppHandle<R>, circle: &mut Circle) {
    let (Some(window), Some(monitor)) =
        (app.get_webview_window(LABEL), floating::pointer_screen(app))
    else {
        tracing::warn!("no screen for the circle");
        return;
    };
    let area = floating::area_in_points(&monitor);
    let dropped = (circle.drawn.look == Look::Meeting)
        .then(|| dropped_place(app))
        .flatten();
    let (at, base) = match dropped {
        Some(place) => (dropped_at(area, place), (HEIGHT - SIZE) / 2.0),
        None => at_the_edge(area, floating::bottom_in_points(&monitor)),
    };
    let there = circle.placed.is_some_and(|placed| {
        (placed.circle.0 - at.0).abs() < 0.5 && (placed.circle.1 - at.1).abs() < 0.5
    });
    if there {
        return;
    }
    let position = floating::position_on(&monitor, window_at(at, base));
    if let Err(error) = window.set_position(position) {
        tracing::warn!(%error, "the circle not placed");
        return;
    }
    circle.placed = Some(Placed {
        circle: at,
        window: floating::in_units(position),
    });
    circle.drawn.base = base;
    circle.drawn.rises = dropped.is_none();
    circle.drawn.arrival = circle.drawn.arrival.wrapping_add(1);
}

/// The window's top-left with the circle's at `at` and its bottom `base` above the window's.
fn window_at((x, y): (f64, f64), base: f64) -> (f64, f64) {
    (x - (WIDTH - SIZE) / 2.0, y + SIZE + base - HEIGHT)
}

/// The circle's top-left at the bottom middle of a screen whose usable area is `area` (left, top,
/// width, height) and whose bottom edge is at `bottom`, and its distance from that edge, where its
/// window stands: [`EDGE_GAP`] above the usable area, so above the Dock, and never past the window's
/// top.
fn at_the_edge(area: (f64, f64, f64, f64), bottom: f64) -> ((f64, f64), f64) {
    let (left, top, width, height) = area;
    let base = ((bottom - (top + height)).max(0.0) + EDGE_GAP).min(HEIGHT - SIZE - HEADROOM);
    ((left + (width - SIZE) / 2.0, bottom - base - SIZE), base)
}

/// The circle's top-left dropped at `place` in a usable area: its middle at its share across and its
/// nearer edge at its share down, kept [`EDGE_GAP`] inside the area.
fn dropped_at(area: (f64, f64, f64, f64), place: OverlayPlace) -> (f64, f64) {
    let (left, top, width, height) = area;
    let whole = f64::from(OverlayPlace::WHOLE);
    let x = left + width * f64::from(place.x) / whole - SIZE / 2.0;
    let edge = top + height * f64::from(place.y) / whole;
    let y = if place.in_upper_half() {
        edge
    } else {
        edge - SIZE
    };
    let within = |at: f64, from: f64, room: f64| {
        let least = from + EDGE_GAP;
        at.clamp(least, (from + room - EDGE_GAP - SIZE).max(least))
    };
    (within(x, left, width), within(y, top, height))
}

/// The place of a circle dropped with its top-left at `at`, as [`dropped_at`] reads it.
fn place_of(area: (f64, f64, f64, f64), at: (f64, f64)) -> OverlayPlace {
    let (left, top, width, height) = area;
    let middle = (at.0 + SIZE / 2.0, at.1 + SIZE / 2.0);
    let upper = middle.1 < top + height / 2.0;
    let edge = if upper { at.1 } else { at.1 + SIZE };
    let share = |at: f64, from: f64, across: f64| {
        let share = ((at - from) / across * f64::from(OverlayPlace::WHOLE)).round();
        share.clamp(0.0, f64::from(OverlayPlace::WHOLE)) as u16
    };
    OverlayPlace {
        x: share(middle.0, left, width),
        y: share(edge, top, height),
    }
}

/// Takes clicks while the pointer is on a meeting's circle and lets them through otherwise. Runs for
/// the app's life.
fn watch_pointer<R: Runtime>(app: AppHandle<R>) {
    std::thread::spawn(move || {
        let mut over = false;
        loop {
            let (meeting, placed, base) = {
                let circle = lock();
                (
                    circle.shown == Some(Look::Meeting),
                    circle.placed,
                    circle.drawn.base,
                )
            };
            let now = meeting
                && placed
                    .zip(floating::pointer())
                    .zip(floating::units_per_point(&app, LABEL))
                    .is_some_and(|((placed, (x, y)), scale)| {
                        let (left, top) = placed.window;
                        on_circle(((x - left) / scale, (y - top) / scale), base)
                    });
            if now != over {
                over = now;
                floating::let_clicks_through(&app, LABEL, !over);
            }
            std::thread::sleep(if meeting { POINTER_POLL } else { IDLE_POLL });
        }
    });
}

/// Whether a point of the window is on the circle, its bottom `base` above the window's.
fn on_circle((x, y): (f64, f64), base: f64) -> bool {
    (x - WIDTH / 2.0).hypot(y - (HEIGHT - base - SIZE / 2.0)) <= SIZE / 2.0
}

/// A press on a meeting's circle: while the button is held it follows the pointer, and dropped, it
/// stays there, which `overlay_place` keeps; one that does not move opens the live transcript.
#[tauri::command]
pub async fn circle_press(app: AppHandle) -> Result<(), String> {
    if lock().shown != Some(Look::Meeting) {
        return Ok(());
    }
    let handle = app.clone();
    DRAGGING.store(true, Ordering::SeqCst);
    let moved = tauri::async_runtime::spawn_blocking(move || drag(&handle))
        .await
        .map_err(|error| error.to_string());
    DRAGGING.store(false, Ordering::SeqCst);
    if moved? {
        return Ok(());
    }
    crate::main_window::open_asked(&app, "meeting".into())
}

/// Moves the circle with the pointer while the button is held; whether it moved.
fn drag(app: &AppHandle) -> bool {
    let placed = lock().placed;
    let (Some(placed), Some(start), Some(scale)) = (
        placed,
        floating::pointer(),
        floating::units_per_point(app, LABEL),
    ) else {
        return false;
    };
    let origin = placed.window;
    let held = || utter_platform::pointer::left_button_down() == Some(true);
    let began = Instant::now();
    let mut at = None;
    while held() && began.elapsed() < MAX_DRAG_TIME {
        // A dictation takes the window.
        if lock().shown != Some(Look::Meeting) {
            return true;
        }
        std::thread::sleep(DRAG_POLL);
        let Some(now) = floating::pointer() else {
            continue;
        };
        let (dx, dy) = (now.0 - start.0, now.1 - start.1);
        if at.is_none() && dx.hypot(dy) < DRAG_SLOP * scale {
            continue;
        }
        let next = (origin.0 + dx, origin.1 + dy);
        at = Some(next);
        move_window(app, floating::position_at(next));
    }
    let Some(at) = at else {
        return false;
    };
    settle(app, at, scale);
    true
}

fn move_window(app: &AppHandle, position: tauri::Position) {
    let handle = app.clone();
    let moved = app.run_on_main_thread(move || {
        if let Some(window) = handle.get_webview_window(LABEL)
            && let Err(error) = window.set_position(position)
        {
            tracing::warn!(%error, "the circle not moved");
        }
    });
    if let Err(error) = moved {
        tracing::warn!(%error, "the circle not moved");
    }
}

/// Keeps the circle whose window was dropped at `at`, `scale` units to a point, on the screen under
/// its middle, and saves its place.
fn settle(app: &AppHandle, at: (f64, f64), scale: f64) {
    let base = lock().drawn.base;
    let left = at.0 + (WIDTH - SIZE) / 2.0 * scale;
    let top = at.1 + (HEIGHT - base - SIZE) * scale;
    let half = SIZE / 2.0 * scale;
    let Some(monitor) = app
        .monitor_from_point(left + half, top + half)
        .ok()
        .flatten()
        .or_else(|| app.primary_monitor().ok().flatten())
    else {
        return;
    };
    let points = floating::units_per_point_on(&monitor);
    let area = floating::area_in_points(&monitor);
    let place = place_of(area, (left / points, top / points));
    let circle_at = dropped_at(area, place);
    let position = floating::position_on(&monitor, window_at(circle_at, base));
    {
        let mut circle = lock();
        circle.placed = Some(Placed {
            circle: circle_at,
            window: floating::in_units(position),
        });
        circle.drawn.rises = false;
        send(app, &circle.drawn);
    }
    move_window(app, position);
    tracing::info!(x = place.x, y = place.y, "the circle was dragged");
    let store = app.state::<Arc<SettingsStore>>();
    if let Err(error) =
        crate::control::update_settings(&store, |settings| settings.overlay_place = Some(place))
    {
        tracing::warn!(%error, "the circle's new place not saved");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dictation_shows_before_a_meeting() {
        assert_eq!(wanted(None, false), None);
        assert_eq!(wanted(None, true), Some(Look::Meeting));
        assert_eq!(wanted(Some((0.5, false)), true), Some(Look::Held));
        assert_eq!(wanted(Some((0.5, true)), true), Some(Look::Locked));
    }

    #[test]
    fn the_circle_sits_above_the_dock_in_a_window_on_the_screens_edge() {
        // A 1000 by 800 screen with a 25 pt menu bar, first with no Dock, then with a 70 pt one.
        let (at, base) = at_the_edge((0.0, 25.0, 1000.0, 775.0), 800.0);
        assert_eq!(at, (476.0, 800.0 - EDGE_GAP - SIZE));
        assert_eq!(window_at(at, base), (500.0 - WIDTH / 2.0, 800.0 - HEIGHT));
        let (at, base) = at_the_edge((0.0, 25.0, 1000.0, 705.0), 800.0);
        assert_eq!(base, 70.0 + EDGE_GAP);
        assert_eq!(window_at(at, base).1, 800.0 - HEIGHT);
    }

    #[test]
    fn the_circle_stays_whole_in_its_window_over_the_tallest_dock() {
        let (_, base) = at_the_edge((0.0, 25.0, 1000.0, 400.0), 800.0);
        assert_eq!(base + SIZE + HEADROOM, HEIGHT);
    }

    #[test]
    fn a_dropped_circle_stays_where_it_was_dropped_and_on_its_screen() {
        let area = (0.0, 25.0, 1000.0, 775.0);
        for at in [(200.0, 100.0), (700.0, 600.0)] {
            let (x, y) = dropped_at(area, place_of(area, at));
            // To a thousandth of the screen.
            assert!((x - at.0).abs() < 1.0 && (y - at.1).abs() < 1.0, "{at:?}");
        }
        let corner = dropped_at(area, place_of(area, (990.0, 790.0)));
        assert_eq!(corner, (1000.0 - 64.0, 800.0 - 64.0));
    }

    #[test]
    fn only_the_circle_itself_takes_clicks() {
        let middle = (WIDTH / 2.0, HEIGHT - 16.0 - SIZE / 2.0);
        assert!(on_circle(middle, 16.0));
        assert!(!on_circle((middle.0 + 20.0, middle.1 + 20.0), 16.0));
    }
}
