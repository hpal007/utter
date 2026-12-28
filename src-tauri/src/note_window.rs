//! The ⌥S note pop-up: a small floating window over any app, on today's note (or the day the
//! window's Add note / Edit note picked). Showing it makes Utter the active app, as any window
//! that takes the keyboard does, so another app asking which app is in front (another dictation
//! tool pasting, a clipboard manager) gets Utter, the app with the keyboard. ⌥S, Esc and × hide
//! it and give the keyboard back to the app that was in front. It is made the first time it is
//! shown and hidden, not closed, after; it hides when it loses the keyboard. Where it was left
//! and how big are kept in `note-window.json` beside the notes as it hides, so it comes back
//! there, also after a restart, unless no screen shows that place any more. Under the note it
//! shows the notes typed in the day's meetings, read here.

use crate::meeting::Meetings;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Manager, WebviewUrl, WindowEvent};
use utter_core::meetings::notes::NoteLine;
use utter_core::time::Civil;

pub const LABEL: &str = "note";

/// The pop-up's size the first time, in points, as the design draws it.
const SIZE: (f64, f64) = (400.0, 300.0);
/// The smallest it can be made.
const MIN_SIZE: (f64, f64) = (320.0, 220.0);
/// How much of the pop-up's top bar, its drag handle, a screen must show for it to come back
/// where it was left, in points across and down: enough to grab and drag it.
const REACHABLE: (f64, f64) = (48.0, 16.0);

/// Where the pop-up was left, in points: its top-left corner and its size. Also a screen's
/// place and size, in the same points.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Frame {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Frame {
    /// Whether one of `screens` shows enough of this frame's top bar to drag it by.
    fn reachable_on(&self, screens: &[Frame]) -> bool {
        screens.iter().any(|screen| {
            let across = (self.x + self.width).min(screen.x + screen.width) - self.x.max(screen.x);
            let top_bar_bottom = self.y + REACHABLE.1;
            let down = top_bar_bottom.min(screen.y + screen.height) - self.y.max(screen.y);
            across >= REACHABLE.0 && down >= REACHABLE.1
        })
    }
}

/// Shows the pop-up on today's note, in front, with the keyboard. Any thread.
pub fn show(app: &AppHandle) -> Result<(), String> {
    show_on(app, None)
}

/// Shows the pop-up on `date`'s note (`YYYY-MM-DD`), today's when `None`. Any thread.
fn show_on(app: &AppHandle, date: Option<String>) -> Result<(), String> {
    let handle = app.clone();
    app.run_on_main_thread(move || {
        if let Err(error) = show_now(&handle, date) {
            tracing::warn!(%error, "the note pop-up was not shown");
        }
    })
    .map_err(|error| error.to_string())
}

/// Whether hiding the pop-up gives the keyboard back to another app: false when one of Utter's
/// own windows had it as the pop-up showed (Add note), so Utter stays in front.
static GIVE_BACK: AtomicBool = AtomicBool::new(true);

/// The app, for the key listener's thread, which has none: set once at launch.
static APP: std::sync::OnceLock<AppHandle> = std::sync::OnceLock::new();

/// Keeps the app for [`toggle_from_key`]. Once, at launch.
pub fn init(app: &AppHandle) {
    let _ = APP.set(app.clone());
}

/// The note key went down: [`toggle`]. On the key listener's thread.
pub fn toggle_from_key() {
    if let Some(app) = APP.get() {
        toggle(app);
    }
}

/// The note key: hides the pop-up when it is in front with the keyboard, else shows it. Any
/// thread.
pub fn toggle(app: &AppHandle) {
    let in_front = app.get_webview_window(LABEL).is_some_and(|window| {
        window.is_visible().unwrap_or(false) && window.is_focused().unwrap_or(false)
    });
    let result = if in_front { put_away(app) } else { show(app) };
    if let Err(error) = result {
        tracing::warn!(%error, "the note pop-up did not change");
    }
}

/// Hides the pop-up, as when another app took the keyboard. Any thread.
pub fn hide(app: &AppHandle) -> Result<(), String> {
    hide_then(app, false)
}

/// ⌥S, Esc and ×: hides the pop-up and gives the keyboard back to the app that was in front
/// before it showed. Any thread.
fn put_away(app: &AppHandle) -> Result<(), String> {
    hide_then(app, GIVE_BACK.load(Ordering::Relaxed))
}

fn hide_then(app: &AppHandle, give_back: bool) -> Result<(), String> {
    let handle = app.clone();
    app.run_on_main_thread(move || {
        if let Some(window) = handle.get_webview_window(LABEL) {
            if window.is_visible().unwrap_or(false) {
                keep_frame(&handle, &window);
            }
            let _ = window.hide();
        }
        // The app whose window is now in front gets the keyboard; on Windows the system gives
        // it back when the window hides.
        #[cfg(target_os = "macos")]
        if give_back {
            utter_platform::context::return_keyboard();
        }
        #[cfg(not(target_os = "macos"))]
        let _ = give_back;
    })
    .map_err(|error| error.to_string())
}

/// The pop-up's Esc and ×: hide it, its note already saved.
#[tauri::command]
pub async fn note_hide(app: AppHandle) -> Result<(), String> {
    put_away(&app)
}

/// The window's Add note and Edit note: the pop-up on that day's note, the one place notes are
/// written.
#[tauri::command]
pub async fn note_open_on(app: AppHandle, date: String) -> Result<(), String> {
    show_on(&app, Some(date))
}

fn show_now(app: &AppHandle, date: Option<String>) -> tauri::Result<()> {
    let window = match app.get_webview_window(LABEL) {
        Some(window) => window,
        None => build(app, date.as_deref())?,
    };
    // Left where no screen shows it now (one unplugged since, also before a restart): in the
    // middle of the main one instead.
    if let Some(frame) = frame_of(&window)
        && !frame.reachable_on(&screens(app))
    {
        window.center()?;
    }
    // Utter's own window had the keyboard (Add note): hiding leaves it there. Asked only when
    // the pop-up is not already the one with it, as `note.open` can show it again.
    if !window.is_focused().unwrap_or(false) {
        let ours = app
            .webview_windows()
            .values()
            .any(|other| other.label() != LABEL && other.is_focused().unwrap_or(false));
        GIVE_BACK.store(!ours, Ordering::Relaxed);
    }
    window.show()?;
    window.set_focus()?;
    // The page opens that day (today without one) and puts the cursor at the end of the note.
    tauri::Emitter::emit_to(&window, LABEL, "note-shown", date)?;
    Ok(())
}

/// Makes the pop-up on `date`'s note: the page is not listening yet for the `note-shown` that
/// follows, so the day goes in its address.
fn build(app: &AppHandle, date: Option<&str>) -> tauri::Result<tauri::WebviewWindow> {
    let frame = read_frame(app);
    let (width, height) = frame.map_or(SIZE, |frame| (frame.width, frame.height));
    let page = match date {
        Some(date) if date.chars().all(|c| c.is_ascii_digit() || c == '-') => {
            format!("note.html?date={date}")
        }
        _ => "note.html".to_owned(),
    };
    let url = WebviewUrl::App(page.into());
    let window = {
        let mut builder = tauri::WebviewWindowBuilder::new(app, LABEL, url)
            .title("Note")
            .inner_size(width, height)
            .min_inner_size(MIN_SIZE.0, MIN_SIZE.1)
            .decorations(false)
            .transparent(true)
            .shadow(true)
            .resizable(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .visible_on_all_workspaces(true)
            .visible(false);
        // The first click into it, from another app, puts the cursor where it lands.
        #[cfg(target_os = "macos")]
        {
            builder = builder.accept_first_mouse(true);
        }
        builder = match frame {
            Some(frame) => builder.position(frame.x, frame.y),
            None => builder.center(),
        };
        builder.build()?
    };
    #[cfg(windows)]
    crate::main_window::ignore_lone_alt(&window);
    // Over another app's full-screen space too, as ⌥S is pressed there.
    #[cfg(target_os = "macos")]
    utter_platform::window::show_over_full_screen(window.ns_window()?);
    let handle = app.clone();
    window.on_window_event(move |event| {
        // Another app came forward: the note hides, already saved by the page.
        if let WindowEvent::Focused(false) = event
            && let Err(error) = hide(&handle)
        {
            tracing::warn!(%error, "the note pop-up did not hide");
        }
    });
    Ok(window)
}

/// Where the pop-up's place and size are kept.
fn frame_file(app: &AppHandle) -> Option<PathBuf> {
    app.path()
        .app_local_data_dir()
        .ok()
        .map(|dir| dir.join("note-window.json"))
}

fn read_frame(app: &AppHandle) -> Option<Frame> {
    let text = std::fs::read_to_string(frame_file(app)?).ok()?;
    serde_json::from_str(&text).ok()
}

/// The screens connected now, each as the points it covers.
fn screens(app: &AppHandle) -> Vec<Frame> {
    let monitors = app.available_monitors().unwrap_or_else(|error| {
        tracing::warn!(%error, "the screens could not be listed");
        Vec::new()
    });
    monitors
        .iter()
        .map(|monitor| {
            let scale = monitor.scale_factor();
            let at = monitor.position().to_logical::<f64>(scale);
            let size = monitor.size().to_logical::<f64>(scale);
            Frame {
                x: at.x,
                y: at.y,
                width: size.width,
                height: size.height,
            }
        })
        .collect()
}

/// Where `window` is now and how big, in points.
fn frame_of(window: &tauri::WebviewWindow) -> Option<Frame> {
    let scale = window.scale_factor().ok()?;
    let at = window.outer_position().ok()?.to_logical::<f64>(scale);
    let size = window.inner_size().ok()?.to_logical::<f64>(scale);
    Some(Frame {
        x: at.x,
        y: at.y,
        width: size.width,
        height: size.height,
    })
}

/// Keeps where the pop-up is now and how big, as it hides. Written to a temporary file then
/// renamed over the kept one, so a crash mid-write never leaves half a frame.
fn keep_frame(app: &AppHandle, window: &tauri::WebviewWindow) {
    let (Some(frame), Some(file)) = (frame_of(window), frame_file(app)) else {
        return;
    };
    if read_frame(app) == Some(frame) {
        return;
    }
    let Ok(text) = serde_json::to_string(&frame) else {
        return;
    };
    let temp = file.with_extension("json.saving");
    let written = std::fs::write(&temp, text).and_then(|()| std::fs::rename(&temp, &file));
    if let Err(error) = written {
        tracing::warn!(%error, "the note pop-up's place was not kept");
    }
}

/// A meeting of the day the pop-up shows, with the notes typed in it.
#[derive(Debug, Clone, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DayMeetingNotes {
    pub id: String,
    pub title: String,
    /// "16:08", the local time it started.
    pub time: String,
    /// Its notes, trimmed, none empty.
    pub notes: Vec<String>,
}

/// The meetings that started on `date` (`YYYY-MM-DD`, this computer's local day) and have
/// notes, newest first: what the pop-up shows under the day note. Only their notes are read,
/// not their write-ups.
#[tauri::command]
pub async fn note_meeting_notes(
    app: AppHandle,
    date: String,
) -> Result<Vec<DayMeetingNotes>, String> {
    let meetings = Arc::clone(&app.state::<Arc<Meetings>>());
    tauri::async_runtime::spawn_blocking(move || {
        let dir = meetings.folder();
        meetings
            .rows()
            .into_iter()
            .filter_map(|row| {
                let started = local_time(row.started_ms);
                if started.date() != date {
                    return None;
                }
                let record = crate::meeting_transcript::read_record(dir, &row.id).ok()?;
                let notes = typed_notes(record.note_lines.as_deref().unwrap_or_default());
                if notes.is_empty() {
                    return None;
                }
                Some(DayMeetingNotes {
                    id: row.id,
                    title: row.title,
                    time: format!("{:02}:{:02}", started.hour, started.minute),
                    notes,
                })
            })
            .collect()
    })
    .await
    .map_err(|error| error.to_string())
}

/// The date and time on this computer's clock at a moment in Unix milliseconds.
fn local_time(ms: f64) -> Civil {
    let ms = ms as i64;
    Civil::from_seconds(ms.div_euclid(1000) + utter_platform::clock::offset_seconds(ms))
}

/// A meeting's notes as the pop-up lists them: trimmed, the empty ones left out.
fn typed_notes(lines: &[NoteLine]) -> Vec<String> {
    lines
        .iter()
        .map(|line| line.text.trim())
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: Frame = Frame {
        x: 0.0,
        y: 0.0,
        width: 1512.0,
        height: 982.0,
    };

    fn at(x: f64, y: f64) -> Frame {
        Frame {
            x,
            y,
            width: 400.0,
            height: 300.0,
        }
    }

    #[test]
    fn a_frame_comes_back_only_where_a_screen_shows_its_top_bar() {
        assert!(at(500.0, 300.0).reachable_on(&[MAIN]));
        // Mostly off the right edge, its top bar's left end still on the screen.
        assert!(at(1512.0 - 60.0, 300.0).reachable_on(&[MAIN]));
        // On a screen to the right that is gone now.
        assert!(!at(1800.0, 300.0).reachable_on(&[MAIN]));
        // Its top bar above the screen, only its lower part on it.
        assert!(!at(500.0, -100.0).reachable_on(&[MAIN]));
        // No screen listed.
        assert!(!at(500.0, 300.0).reachable_on(&[]));
        let left = Frame {
            x: -1920.0,
            y: -200.0,
            width: 1920.0,
            height: 1080.0,
        };
        assert!(at(-1000.0, 0.0).reachable_on(&[MAIN, left]));
    }

    #[test]
    fn a_meetings_notes_are_trimmed_and_the_empty_ones_left_out() {
        let line = |text: &str| NoteLine {
            text: text.to_owned(),
            at: Some(12.0),
            filled: None,
        };
        let lines = [
            line("  Sort by colour "),
            line("   "),
            line("Lamp flickers"),
        ];
        assert_eq!(typed_notes(&lines), ["Sort by colour", "Lamp flickers"]);
        assert!(typed_notes(&[]).is_empty());
    }
}
