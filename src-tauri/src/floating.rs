//! The small windows Utter floats over other apps, which never take focus from the person's text
//! field (reference/guides/tauri.md, "The recording overlay"): the circle
//! (`circle.rs`) and the banner (`banner.rs`). Each is made hidden at launch,
//! lets clicks through until told otherwise, and is left out of screen captures and sharing.

use tauri::{AppHandle, Manager, Runtime};

#[cfg(target_os = "macos")]
tauri_nspanel::tauri_panel! {
    panel!(FloatingPanel {
        config: {
            can_become_key_window: false,
            is_floating_panel: true
        }
    })
}

/// Creates the hidden window `label` showing `page`, `width` by `height` points. Called from
/// `setup`, on the main thread.
pub fn create<R: Runtime>(
    app: &AppHandle<R>,
    label: &str,
    page: &str,
    (width, height): (f64, f64),
) -> tauri::Result<()> {
    let url = tauri::WebviewUrl::App(page.into());
    // Named for the window lists the OS shows.
    let title = format!("{} {label}", app.package_info().name);

    #[cfg(target_os = "macos")]
    {
        use tauri_nspanel::{CollectionBehavior, PanelBuilder, PanelLevel, StyleMask};
        let size = tauri::Size::Logical(tauri::LogicalSize::new(width, height));
        let panel = PanelBuilder::<_, FloatingPanel<R>>::new(app, label)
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
        let window = tauri::WebviewWindowBuilder::new(app, label, url)
            .title(title)
            .inner_size(width, height)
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
    Ok(())
}

/// Shows the window `label` without activating Utter. Main thread.
pub fn show<R: Runtime>(app: &AppHandle<R>, label: &str) {
    #[cfg(target_os = "macos")]
    {
        use tauri_nspanel::ManagerExt;
        match app.get_webview_panel(label) {
            Ok(panel) => panel.show(),
            Err(error) => tracing::warn!(?error, label, "a floating panel is missing"),
        }
    }
    #[cfg(windows)]
    match app.get_webview_window(label).map(|window| window.hwnd()) {
        Some(Ok(hwnd)) => utter_platform::window::show_without_activating(hwnd.0 as isize),
        _ => tracing::warn!(label, "a floating window is missing"),
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    if let Some(window) = app.get_webview_window(label) {
        let _ = window.show();
    }
}

/// Hides the window `label`. Main thread.
pub fn hide<R: Runtime>(app: &AppHandle<R>, label: &str) {
    #[cfg(target_os = "macos")]
    {
        use tauri_nspanel::ManagerExt;
        if let Ok(panel) = app.get_webview_panel(label) {
            panel.hide();
        }
    }
    #[cfg(windows)]
    if let Some(hwnd) = app
        .get_webview_window(label)
        .and_then(|window| window.hwnd().ok())
    {
        utter_platform::window::hide(hwnd.0 as isize);
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    if let Some(window) = app.get_webview_window(label) {
        let _ = window.hide();
    }
}

/// Lets clicks on `label` through to the app under it, or takes them. Any thread.
pub fn let_clicks_through<R: Runtime>(app: &AppHandle<R>, label: &'static str, through: bool) {
    let handle = app.clone();
    let switched = app.run_on_main_thread(move || {
        let Some(window) = handle.get_webview_window(label) else {
            return;
        };
        #[cfg(windows)]
        let result = window.hwnd().map(|hwnd| {
            utter_platform::window::let_clicks_through(hwnd.0 as isize, through);
        });
        #[cfg(not(windows))]
        let result = window.set_ignore_cursor_events(through);
        if let Err(error) = result {
            tracing::warn!(%error, label, "clicks not switched");
        }
    });
    if let Err(error) = switched {
        tracing::warn!(%error, label, "clicks not switched");
    }
}

/// The pointer in the units the OS lays out screens in: points on the Mac, pixels on Windows.
/// Any thread.
pub fn pointer() -> Option<(f64, f64)> {
    utter_platform::pointer::location()
}

/// The screen under the pointer.
pub fn pointer_screen<R: Runtime>(app: &AppHandle<R>) -> Option<tauri::Monitor> {
    let (x, y) = pointer()?;
    app.monitor_from_point(x, y).ok().flatten()
}

/// How many of [`pointer`]'s units a point is on `label`'s display: 1 on the Mac, the display's
/// scale on Windows.
pub fn units_per_point<R: Runtime>(app: &AppHandle<R>, label: &str) -> Option<f64> {
    if cfg!(target_os = "macos") {
        return Some(1.0);
    }
    app.get_webview_window(label)?.scale_factor().ok()
}

/// [`units_per_point`] on `monitor`.
pub fn units_per_point_on(monitor: &tauri::Monitor) -> f64 {
    if cfg!(target_os = "macos") {
        1.0
    } else {
        monitor.scale_factor()
    }
}

/// A window position at `(x, y)` in [`pointer`]'s units.
pub fn position_at((x, y): (f64, f64)) -> tauri::Position {
    if cfg!(target_os = "macos") {
        tauri::Position::Logical(tauri::LogicalPosition::new(x, y))
    } else {
        tauri::Position::Physical(tauri::PhysicalPosition::new(
            x.round() as i32,
            y.round() as i32,
        ))
    }
}

/// The position of a window `(x, y)` points from the main display's top-left, on `monitor`: in
/// points on the Mac, where tao reads a window's pixels at the scale of the screen it is on now,
/// not the one it moves to; in pixels elsewhere.
pub fn position_on(monitor: &tauri::Monitor, (x, y): (f64, f64)) -> tauri::Position {
    let scale = units_per_point_on(monitor);
    position_at((x * scale, y * scale))
}

/// `position` in [`pointer`]'s units, which [`position_at`] makes it in.
pub fn in_units(position: tauri::Position) -> (f64, f64) {
    match position {
        tauri::Position::Logical(at) => (at.x, at.y),
        tauri::Position::Physical(at) => (f64::from(at.x), f64::from(at.y)),
    }
}

/// `monitor`'s usable area in points: left, top, width, height.
pub fn area_in_points(monitor: &tauri::Monitor) -> (f64, f64, f64, f64) {
    let area = monitor.work_area();
    let scale = monitor.scale_factor();
    (
        f64::from(area.position.x) / scale,
        f64::from(area.position.y) / scale,
        f64::from(area.size.width) / scale,
        f64::from(area.size.height) / scale,
    )
}

/// The bottom of the whole of `monitor`, under the Dock or the taskbar, in points.
pub fn bottom_in_points(monitor: &tauri::Monitor) -> f64 {
    (f64::from(monitor.position().y) + f64::from(monitor.size().height)) / monitor.scale_factor()
}
