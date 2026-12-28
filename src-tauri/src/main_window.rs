//! The window, with the Dictation and Meeting pages under its tabs and Settings, with Writing in
//! it, over them (`setup` opens it), and the debug window beside it. The window opens as it was left
//! when Utter is opened again (the Dock, Finder, the note pop-up's Open Utter), on a page from the
//! menu bar's tiles and from `utter` (`window.open`), and with Settings over it when something
//! needs fixing or a dictation could not start at launch. On a first run that needs something
//! fixed, the onboarding window opens instead: a small window of its own that walks through the
//! microphone, Accessibility, the speech model, a first dictation and meetings, once (`onboarding.html`).
//! While any of them is open the Mac shows Utter in the Dock with its menus (Edit, so the
//! pages' fields can cut, copy and paste; Quit). A window is built on open and destroyed on
//! close, so a closed one holds no webview.

use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};

pub const LABEL: &str = "main";

/// The debug window's label: the stats over the log.
pub const DEBUG_LABEL: &str = "debug";

/// The onboarding window's label, and the page that opens it.
pub const ONBOARDING_LABEL: &str = "onboarding";

/// The onboarding window's size, as the design draws it; it is not resized.
const ONBOARDING_SIZE: (f64, f64) = (440.0, 360.0);

/// The page the window was last left on: the window remembers it (`main.ts`).
pub const LAST: &str = "last";

/// The pages the window opens on, as `#` names them in its address.
const PAGES: [&str; 9] = [
    ONBOARDING_LABEL,
    "meeting",
    "meetings",
    "dictation",
    "writing",
    "words",
    "setup",
    "debug",
    LAST,
];

/// Settings at a section, and at a row in it: `setup:dictation:Microphone` (an overlay notice's
/// click).
const SETTINGS_PAGE: &str = "setup:";

/// A meeting's write-up as a page: `meeting:` and its id (the note pop-up's Open ↗).
const MEETING_PAGE: &str = "meeting:";

/// Keeps Alt pressed alone from freezing `window` in menu mode, set on the thread that owns it.
#[cfg(windows)]
pub fn ignore_lone_alt<R: tauri::Runtime>(window: &tauri::WebviewWindow<R>) {
    let own = window.clone();
    let asked = window.run_on_main_thread(move || match own.hwnd() {
        Ok(hwnd) => utter_platform::window::ignore_lone_alt(hwnd.0 as isize),
        Err(error) => tracing::warn!(%error, "the window has no handle"),
    });
    if let Err(error) = asked {
        tracing::warn!(%error, "Alt pressed alone still opens the window's menu mode");
    }
}

/// Whether `page` is one the window opens on: one of [`PAGES`], or [`MEETING_PAGE`] with an id of
/// letters, digits and dashes, as a meeting's id is (`2026-09-19T13-12-48Z-10EF`).
fn known_page(page: &str) -> bool {
    PAGES.contains(&page)
        || page.strip_prefix(SETTINGS_PAGE).is_some_and(|at| {
            !at.is_empty()
                && at
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | ':' | '-' | '&'))
        })
        || page.strip_prefix(MEETING_PAGE).is_some_and(|id| {
            !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

/// The event that shows a page in a window already open.
const SHOW_PAGE: &str = "show-page";

/// The window's opening size in points: room for a page and Settings' line of sections, well inside a 13-inch
/// laptop's screen.
const SIZE: (f64, f64) = (1080.0, 720.0);
/// The smallest a window can be resized to, in points: the pages put their panes one under the
/// other below about 900.
const MIN_SIZE: (f64, f64) = (560.0, 480.0);

/// The page background in each appearance (`--page` in `tokens.css`), painted before the page
/// loads so the window never flashes another colour.
const LIGHT_GROUND: tauri::window::Color = tauri::window::Color(0xff, 0xff, 0xff, 255);
const DARK_GROUND: tauri::window::Color = tauri::window::Color(0x1f, 0x1f, 0x1f, 255);

/// The menu item that quits Utter.
#[cfg(target_os = "macos")]
const QUIT: &str = "quit";

/// The labels of Utter's windows that take typing: the window, the note pop-up and onboarding
/// (its Try it box).
const TYPED_WINDOWS: [&str; 3] = [LABEL, crate::note_window::LABEL, ONBOARDING_LABEL];

/// Utter's own window that has the keyboard now, if one has: dictation hands its words there.
pub fn focused_own_window(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    TYPED_WINDOWS
        .iter()
        .filter_map(|label| app.get_webview_window(label))
        .find(|window| window.is_focused().unwrap_or(false))
}

/// Opens the window at launch when a dictation could not start now: no speech model, the keys
/// not heard, or the microphone off.
pub fn open_if_needed(app: &AppHandle) {
    if let Some(problem) = crate::readiness::problem(app) {
        if onboarded(app) {
            tracing::info!(%problem, "the window opens for setup");
            open(app);
        } else {
            tracing::info!(%problem, "onboarding opens");
            open_on(app, ONBOARDING_LABEL);
        }
    }
}

/// The file whose being there says onboarding was finished, beside the note pop-up's place.
fn onboarded_file(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path()
        .app_local_data_dir()
        .ok()
        .map(|dir| dir.join("onboarding-done"))
}

/// Whether onboarding was finished on this computer: after that, what needs fixing opens
/// Settings. A closed one not finished opens again at the next launch.
fn onboarded(app: &AppHandle) -> bool {
    onboarded_file(app).is_some_and(|file| file.exists())
}

/// Onboarding's Done: kept as finished, and its window closed.
#[tauri::command]
pub async fn onboarding_done(app: AppHandle) -> Result<(), String> {
    let file = onboarded_file(&app).ok_or("Utter's data folder was not found.")?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    }
    std::fs::write(&file, b"").map_err(|error| error.to_string())?;
    if let Some(window) = app.get_webview_window(ONBOARDING_LABEL) {
        window.close().map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Opens the window with Settings over it, or brings it forward with Settings open.
pub fn open(app: &AppHandle) {
    open_on(app, "setup");
}

/// Opens the window on the `page` a request names (`window.open`, a notice's click); an error
/// for a page it does not have. Windows and the Dock icon change on the main thread, not the
/// request's.
pub fn open_asked(app: &AppHandle, page: String) -> Result<(), String> {
    if !known_page(&page) {
        return Err(format!("Utter's window has no page \"{page}\"."));
    }
    let handle = app.clone();
    app.run_on_main_thread(move || open_on(&handle, &page))
        .map_err(|error| error.to_string())
}

/// Opens the window on `page` (one of [`PAGES`], or a meeting's write-up as `meeting:<id>`), or
/// brings it forward there; `debug` is the debug window. On the main thread.
pub fn open_on(app: &AppHandle, page: &str) {
    if !known_page(page) {
        tracing::error!(page, "the window has no such page; it is not opened");
        return;
    }
    let label = match page {
        "debug" => DEBUG_LABEL,
        ONBOARDING_LABEL => ONBOARDING_LABEL,
        _ => LABEL,
    };
    if let Some(window) = app.get_webview_window(label) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        // An open window brought back as it was stays on its page.
        if label == LABEL
            && page != LAST
            && let Err(error) = app.emit_to(LABEL, SHOW_PAGE, page)
        {
            tracing::warn!(%error, page, "the page not shown");
        }
        return;
    }
    #[cfg(target_os = "macos")]
    in_dock(app, true);
    // No `theme`: on the Mac tao sets a window's theme app-wide, which would also change the
    // overlay's material; the page follows the appearance through `color-scheme`. Built hidden
    // so its background is set for that appearance before it shows.
    let name = &app.package_info().name;
    let (url, title) = match label {
        DEBUG_LABEL => ("debug.html".to_owned(), format!("{name} debug")),
        ONBOARDING_LABEL => ("onboarding.html".to_owned(), format!("Welcome to {name}")),
        _ => (format!("main.html#{page}"), name.clone()),
    };
    let builder = WebviewWindowBuilder::new(app, label, WebviewUrl::App(url.into()))
        .title(title)
        .center()
        .visible(false)
        .focused(true);
    let builder = if label == ONBOARDING_LABEL {
        builder
            .inner_size(ONBOARDING_SIZE.0, ONBOARDING_SIZE.1)
            .resizable(false)
            .maximizable(false)
            .minimizable(false)
    } else {
        builder
            .inner_size(SIZE.0, SIZE.1)
            .min_inner_size(MIN_SIZE.0, MIN_SIZE.1)
    };
    // The page runs under the title bar; its buttons sit centred on the page's 48 pt top bar
    // (`Main.css`), level with the tabs. tao makes the buttons' strip 16 pt plus `y` tall and
    // AppKit keeps them 10 pt up from its bottom, so `y` 26 puts their middle 24 pt down.
    #[cfg(target_os = "macos")]
    let builder = builder
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .traffic_light_position(if label == ONBOARDING_LABEL {
            // Onboarding has no top bar: the buttons sit in its corner, 14 pt in.
            tauri::LogicalPosition::new(14.0, 20.0)
        } else {
            tauri::LogicalPosition::new(18.0, 26.0)
        });
    match builder.build() {
        Ok(window) => {
            let background = match window.theme() {
                Ok(tauri::Theme::Dark) => DARK_GROUND,
                _ => LIGHT_GROUND,
            };
            if let Err(error) = window.set_background_color(Some(background)) {
                tracing::warn!(%error, "the window's ground not set");
            }
            #[cfg(windows)]
            ignore_lone_alt(&window);
            let _ = window.show();
            #[cfg(target_os = "macos")]
            let app = app.clone();
            window.on_window_event(move |event| {
                if let WindowEvent::Destroyed = event {
                    tracing::info!(label, "the window closed");
                    // The Dock icon goes with the last window.
                    #[cfg(target_os = "macos")]
                    if [LABEL, DEBUG_LABEL, ONBOARDING_LABEL]
                        .iter()
                        .all(|other| *other == label || app.get_webview_window(other).is_none())
                    {
                        in_dock(&app, false);
                    }
                }
            });
            let _ = window.set_focus();
            tracing::info!(label, page, "the window opened");
        }
        Err(error) => {
            tracing::error!(%error, "the window did not open");
            #[cfg(target_os = "macos")]
            if [LABEL, DEBUG_LABEL, ONBOARDING_LABEL]
                .iter()
                .all(|other| app.get_webview_window(other).is_none())
            {
                in_dock(app, false);
            }
        }
    }
}

/// Shows Utter in the Dock with its menus while the window is open; otherwise Utter is an
/// Accessory app with neither.
#[cfg(target_os = "macos")]
fn in_dock(app: &AppHandle, shown: bool) {
    let policy = if shown {
        tauri::ActivationPolicy::Regular
    } else {
        tauri::ActivationPolicy::Accessory
    };
    if let Err(error) = app.set_activation_policy(policy) {
        tracing::warn!(%error, shown, "the Dock icon not changed");
    }
    if shown && app.menu().is_none() {
        match menu(app) {
            Ok(menu) => {
                if let Err(error) = app.set_menu(menu) {
                    tracing::warn!(%error, "the menus not set");
                }
            }
            Err(error) => tracing::warn!(%error, "the menus not made"),
        }
    }
}

/// The app's menus while the window is open: the app's own (hide, quit), Edit for the page's
/// fields, and Window.
#[cfg(target_os = "macos")]
fn menu(app: &AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
    let name = app.package_info().name.clone();
    // Quit is ours, not AppKit's `terminate:`, so the app stops as `utter stop` stops it, its
    // helpers and a recording meeting closed (`RunEvent::Exit`).
    let quit = MenuItem::with_id(app, QUIT, format!("Quit {name}"), true, Some("CmdOrCtrl+Q"))?;
    Menu::with_items(
        app,
        &[
            &Submenu::with_items(
                app,
                &name,
                true,
                &[
                    &PredefinedMenuItem::hide(app, None)?,
                    &PredefinedMenuItem::hide_others(app, None)?,
                    &PredefinedMenuItem::show_all(app, None)?,
                    &PredefinedMenuItem::separator(app)?,
                    &quit,
                ],
            )?,
            &Submenu::with_items(
                app,
                "Edit",
                true,
                &[
                    &PredefinedMenuItem::undo(app, None)?,
                    &PredefinedMenuItem::redo(app, None)?,
                    &PredefinedMenuItem::separator(app)?,
                    &PredefinedMenuItem::cut(app, None)?,
                    &PredefinedMenuItem::copy(app, None)?,
                    &PredefinedMenuItem::paste(app, None)?,
                    &PredefinedMenuItem::select_all(app, None)?,
                ],
            )?,
            &Submenu::with_items(
                app,
                "Window",
                true,
                &[
                    &PredefinedMenuItem::minimize(app, None)?,
                    &PredefinedMenuItem::close_window(app, None)?,
                ],
            )?,
        ],
    )
}

/// What an item of the window's menus does; only Quit is ours.
pub fn menu_event(app: &AppHandle, event: &tauri::menu::MenuEvent) {
    #[cfg(target_os = "macos")]
    if event.id() == QUIT {
        tracing::info!("quit from the menu");
        app.exit(0);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, event);
}

#[cfg(test)]
mod tests {
    use super::known_page;

    /// Each tab opens by the name the window remembers it under (`main.ts`); no other name does.
    #[test]
    fn the_pages_go_by_their_names() {
        for page in [
            "dictation",
            "meeting",
            "meetings",
            "writing",
            "setup",
            "last",
        ] {
            assert!(known_page(page), "{page}");
        }
        assert!(!known_page("history"));
        assert!(!known_page("nowhere"));
        assert!(!known_page(""));
    }

    /// A meeting's write-up opens by its id; anything else after `meeting:` is no page.
    #[test]
    fn a_meeting_page_takes_only_an_id() {
        assert!(known_page("meeting"));
        assert!(known_page("meeting:2026-09-19T13-12-48Z-10EF"));
        assert!(!known_page("meeting:"));
        assert!(!known_page("meeting:../x"));
        assert!(!known_page("meeting:a#b"));
    }
}
