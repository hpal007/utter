//! Utter's own banner: what it has to say or ask, at the top right of the screen under the pointer,
//! drawn by Utter so that no permission or Focus hides it. The newest shows. A message takes the place
//! of the message before it; a question waits under one and shows again after it, until it is
//! answered. A click on a message opens the page it names, or puts it away. The window takes clicks
//! only while the pointer is over the banner.

use crate::floating;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tauri::{AppHandle, Manager, Runtime};
use tauri_specta::Event;

pub const LABEL: &str = "banner";
/// The banner (`src/banner/Banner.css`): its width, its most lines' height and its distance from
/// the top and right of the screen's usable area; and its shadow's room to the left and below.
const CARD_WIDTH: f64 = 344.0;
const CARD_HEIGHT: f64 = 140.0;
const EDGE_GAP: f64 = 12.0;
const SHADOW_MARGIN: f64 = 28.0;
const WIDTH: f64 = SHADOW_MARGIN + CARD_WIDTH + EDGE_GAP;
const HEIGHT: f64 = EDGE_GAP + CARD_HEIGHT + SHADOW_MARGIN;
/// How long the banner takes to slide away, after which its window hides.
const LEAVE: Duration = Duration::from_millis(400);
/// The least a banner stays, and the longest one stays to be read.
const LEAST_TIME: Duration = Duration::from_secs(4);
const MOST_TIME: Duration = Duration::from_secs(10);
/// How long a banner that opens its fix stays, unless clicked or replaced first.
const WITH_FIX_TIME: Duration = Duration::from_secs(30);
/// How often the pointer is looked at while a banner shows.
const POINTER_POLL: Duration = Duration::from_millis(50);
/// Reading speed a message's time allows for, after its first second.
const READING_WORDS_PER_SECOND: f64 = 3.0;

/// What a banner says. With `opens`, a click on it opens that page of the window
/// (`main_window::open_asked`), where the problem is fixed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Words {
    pub headline: String,
    pub detail: String,
    pub opens: Option<String>,
}

/// A question's two buttons.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct Buttons {
    pub no: String,
    pub yes: String,
}

/// The banner drawn: its words and a question's buttons, or not `up` as it slides away.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
#[serde(rename_all = "camelCase")]
pub struct BannerState {
    pub up: bool,
    pub id: u32,
    pub headline: String,
    pub detail: String,
    pub buttons: Option<Buttons>,
}

/// One thing said, or asked when it has buttons.
#[derive(Debug, Clone)]
struct Said {
    id: u32,
    words: Words,
    buttons: Option<Buttons>,
}

/// What is said and asked now, the newest, which shows, last; and the last id given.
struct Banners {
    said: Vec<Said>,
    last: u32,
}

static BANNERS: Mutex<Banners> = Mutex::new(Banners {
    said: Vec::new(),
    last: 0,
});
/// Counts each change of what shows, so a hide or a pointer watch ends when it moves on.
static CHANGES: AtomicU64 = AtomicU64::new(0);
/// The banner's height as the page drew it, in points.
static CARD: Mutex<f64> = Mutex::new(0.0);
/// The window's top-left in [`floating::pointer`]'s units.
static PLACED_AT: Mutex<Option<(f64, f64)>> = Mutex::new(None);

/// Creates the hidden window. Called once from `setup`, on the main thread.
pub fn create<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    floating::create(app, LABEL, "banner.html", (WIDTH, HEIGHT))
}

fn lock() -> MutexGuard<'static, Banners> {
    BANNERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Shows `words` for as long as they take to read, or longer when a click on them opens a fix.
/// Any thread.
pub fn show<R: Runtime>(app: &AppHandle<R>, words: Words) {
    let time = if words.opens.is_some() {
        WITH_FIX_TIME
    } else {
        reading_time(&words)
    };
    let id = keep_up(app, words);
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(time);
        withdraw(&handle, id);
    });
}

/// Shows `words` until [`withdraw`] takes them down, another message replaces them, or a click puts
/// them away; which banner it is. Any thread.
pub fn keep_up<R: Runtime>(app: &AppHandle<R>, words: Words) -> u32 {
    say(app, words, None)
}

/// Asks `words` with `buttons` until [`withdraw`] takes it down; which banner it is. An answer goes to
/// `overlay::answered`. Any thread.
pub fn ask<R: Runtime>(app: &AppHandle<R>, words: Words, buttons: Buttons) -> u32 {
    say(app, words, Some(buttons))
}

fn say<R: Runtime>(app: &AppHandle<R>, words: Words, buttons: Option<Buttons>) -> u32 {
    let id = {
        let mut banners = lock();
        banners.last += 1;
        let id = banners.last;
        put(&mut banners.said, Said { id, words, buttons });
        id
    };
    changed(app);
    id
}

/// Puts `new` on top: a message in place of the one before it, over any question.
fn put(said: &mut Vec<Said>, new: Said) {
    if new.buttons.is_none() {
        said.retain(|one| one.buttons.is_some());
    }
    said.push(new);
}

/// Takes the banner `id` down. Any thread.
pub fn withdraw<R: Runtime>(app: &AppHandle<R>, id: u32) {
    let was_shown = {
        let mut banners = lock();
        let was_shown = banners.said.last().is_some_and(|one| one.id == id);
        banners.said.retain(|one| one.id != id);
        was_shown
    };
    if was_shown {
        changed(app);
    }
}

/// The banner showing now.
pub fn shown() -> Option<u32> {
    lock().said.last().map(|one| one.id)
}

/// Draws the newest banner, or slides the last one away and then hides the window.
fn changed<R: Runtime>(app: &AppHandle<R>) {
    let change = CHANGES.fetch_add(1, Ordering::SeqCst) + 1;
    crate::overlay::take_keys();
    let handle = app.clone();
    let drawn = app.run_on_main_thread(move || {
        // Changed again before it was drawn.
        if CHANGES.load(Ordering::SeqCst) != change {
            return;
        }
        let said = lock().said.last().cloned();
        let up = said.is_some();
        if up {
            place(&handle);
        }
        let state = said.map_or_else(
            || BannerState {
                up: false,
                id: 0,
                headline: String::new(),
                detail: String::new(),
                buttons: None,
            },
            |said| BannerState {
                up: true,
                id: said.id,
                headline: said.words.headline,
                detail: said.words.detail,
                buttons: said.buttons,
            },
        );
        if let Err(error) = state.emit_to(&handle, LABEL) {
            tracing::warn!(%error, "the banner not sent");
        }
        if up {
            floating::show(&handle, LABEL);
            watch_pointer(handle, change);
        } else {
            hide_after(handle, change);
        }
    });
    if let Err(error) = drawn {
        tracing::warn!(%error, "the banner not drawn");
    }
}

/// Hides the window once the banner has slid away, unless another came meanwhile.
fn hide_after<R: Runtime>(app: AppHandle<R>, change: u64) {
    std::thread::spawn(move || {
        std::thread::sleep(LEAVE);
        let handle = app.clone();
        let hidden = app.run_on_main_thread(move || {
            if CHANGES.load(Ordering::SeqCst) == change {
                floating::hide(&handle, LABEL);
            }
        });
        if let Err(error) = hidden {
            tracing::warn!(%error, "the banner not hidden");
        }
    });
}

/// Takes clicks while the pointer is over the banner and lets them through to the app under the
/// window otherwise, until `change` is no longer the last.
fn watch_pointer<R: Runtime>(app: AppHandle<R>, change: u64) {
    std::thread::spawn(move || {
        let mut over = false;
        while CHANGES.load(Ordering::SeqCst) == change {
            let now = floating::pointer().is_some_and(|at| pointer_over(&app, at));
            if now != over {
                over = now;
                floating::let_clicks_through(&app, LABEL, !over);
            }
            std::thread::sleep(POINTER_POLL);
        }
        if over {
            floating::let_clicks_through(&app, LABEL, true);
        }
    });
}

/// Whether the pointer, at `(x, y)` in its own units, is over the banner as the page drew it.
fn pointer_over<R: Runtime>(app: &AppHandle<R>, (x, y): (f64, f64)) -> bool {
    let placed = *PLACED_AT.lock().unwrap_or_else(PoisonError::into_inner);
    let (Some((left, top)), Some(scale)) = (placed, floating::units_per_point(app, LABEL)) else {
        return false;
    };
    let height = *CARD.lock().unwrap_or_else(PoisonError::into_inner);
    on_card(((x - left) / scale, (y - top) / scale), height)
}

/// Whether a point of the window is on the banner, `height` tall.
fn on_card((x, y): (f64, f64), height: f64) -> bool {
    (SHADOW_MARGIN..=SHADOW_MARGIN + CARD_WIDTH).contains(&x)
        && (EDGE_GAP..=EDGE_GAP + height).contains(&y)
}

/// Puts the window at the top right of the screen under the pointer. Main thread.
fn place<R: Runtime>(app: &AppHandle<R>) {
    let (Some(window), Some(monitor)) =
        (app.get_webview_window(LABEL), floating::pointer_screen(app))
    else {
        tracing::warn!("no screen for the banner");
        return;
    };
    let (left, top, width, _) = floating::area_in_points(&monitor);
    let position = floating::position_on(&monitor, (left + width - WIDTH, top));
    match window.set_position(position) {
        Ok(()) => {
            *PLACED_AT.lock().unwrap_or_else(PoisonError::into_inner) =
                Some(floating::in_units(position));
        }
        Err(error) => tracing::warn!(%error, "the banner not placed"),
    }
}

/// How long `words` take to read: a second, then a second for every three words.
fn reading_time(words: &Words) -> Duration {
    let count = words.headline.split_whitespace().count() + words.detail.split_whitespace().count();
    Duration::from_secs_f64(1.0 + count as f64 / READING_WORDS_PER_SECOND)
        .clamp(LEAST_TIME, MOST_TIME)
}

/// The page reports how tall it drew the banner, in points, for the pointer check.
#[tauri::command]
pub async fn banner_height(height: f64) -> Result<(), String> {
    *CARD.lock().unwrap_or_else(PoisonError::into_inner) = height.clamp(0.0, CARD_HEIGHT);
    Ok(())
}

/// A click on the message `id`: puts it away, and opens the page that fixes it when it names one.
#[tauri::command]
pub async fn banner_click(id: u32, app: AppHandle) -> Result<(), String> {
    let clicked = lock()
        .said
        .iter()
        .find(|one| one.id == id && one.buttons.is_none())
        .cloned();
    let Some(clicked) = clicked else {
        return Ok(());
    };
    withdraw(&app, id);
    match clicked.words.opens {
        Some(page) => crate::main_window::open_asked(&app, page),
        None => {
            utter_platform::context::return_keyboard();
            Ok(())
        }
    }
}

/// A click on one of the question `id`'s buttons.
#[tauri::command]
pub async fn banner_answer(id: u32, yes: bool, app: AppHandle) -> Result<(), String> {
    utter_platform::context::return_keyboard();
    tauri::async_runtime::spawn_blocking(move || crate::overlay::answered(&app, id, yes))
        .await
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_banner_itself_takes_clicks() {
        let height = 60.0;
        assert!(on_card((SHADOW_MARGIN + 1.0, EDGE_GAP + 1.0), height));
        assert!(!on_card((SHADOW_MARGIN - 1.0, EDGE_GAP + 1.0), height));
        assert!(!on_card((WIDTH - 1.0, EDGE_GAP + 1.0), height));
        assert!(!on_card(
            (SHADOW_MARGIN + 1.0, EDGE_GAP + height + 1.0),
            height
        ));
    }

    #[test]
    fn a_banner_stays_as_long_as_it_takes_to_read() {
        let words = |headline: &str, detail: &str| Words {
            headline: headline.into(),
            detail: detail.into(),
            opens: None,
        };
        assert_eq!(reading_time(&words("Nothing heard", "")), LEAST_TIME);
        assert_eq!(
            reading_time(&words("Two words", &"word ".repeat(13))),
            Duration::from_secs(6)
        );
        assert_eq!(reading_time(&words("", &"word ".repeat(100))), MOST_TIME);
    }

    #[test]
    fn a_question_waits_under_a_message_and_a_message_replaces_the_last() {
        let one = |id, asks: bool| Said {
            id,
            words: Words {
                headline: String::new(),
                detail: String::new(),
                opens: None,
            },
            buttons: asks.then(|| Buttons {
                no: "No".into(),
                yes: "Yes".into(),
            }),
        };
        let mut said = Vec::new();
        for new in [one(1, false), one(2, true), one(3, false), one(4, false)] {
            put(&mut said, new);
        }
        assert_eq!(said.iter().map(|one| one.id).collect::<Vec<_>>(), [2, 4]);
    }
}
