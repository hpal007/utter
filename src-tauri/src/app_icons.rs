//! The small app icons the window shows in place of app names: on History's rows (the app a
//! dictation went to) and on Meetings' rows (the app a call was in).

use utter_core::meetings::call_apps;

/// The icon's side in pixels: 14 points at the Mac's 2× scale.
const ICON_PX: u32 = 28;

/// The PNG of the icon for `app`: a bundle identifier (an executable name on Windows), or a call
/// app's name as a meeting keeps it. `None` when this computer has no such app, so the window
/// shows the name instead.
#[tauri::command]
pub async fn app_icon(app: String) -> Option<Vec<u8>> {
    let id = if cfg!(windows) {
        call_apps::windows_icon_app(&app)
    } else {
        call_apps::icon_app(&app)
    }
    .map_or(app, str::to_owned);
    tauri::async_runtime::spawn_blocking(move || {
        utter_platform::context::app_icon_png(&id, ICON_PX)
    })
    .await
    .ok()
    .flatten()
}
