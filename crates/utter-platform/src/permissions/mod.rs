//! What the OS lets Utter do (reference/guides/os-integration.md, "Permissions").

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
use macos as os;
#[cfg(windows)]
use windows as os;

/// One permission's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Permission {
    Granted,
    Denied,
    NotDetermined,
    /// This OS does not ask for it.
    NotNeeded,
}

/// The permissions Utter asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionKind {
    Microphone,
    Accessibility,
    /// The calendar's events, for the Meeting page's next meeting.
    Calendars,
}

/// The current state, read fresh each call; safe from any thread.
pub fn status(kind: PermissionKind) -> Permission {
    #[cfg(any(target_os = "macos", windows))]
    {
        os::status(kind)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = kind;
        Permission::NotNeeded
    }
}

/// Shows the OS prompt where there is one (the answer arrives later: poll `status`).
pub fn request(kind: PermissionKind) {
    #[cfg(any(target_os = "macos", windows))]
    os::request(kind);
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = kind;
}

/// Opens the OS settings page for `kind`.
pub fn open_settings(kind: PermissionKind) {
    #[cfg(any(target_os = "macos", windows))]
    os::open_settings(kind);
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = kind;
}

/// Whether this process may post keystrokes and read other apps (macOS Accessibility).
#[cfg(target_os = "macos")]
pub(crate) fn accessibility_trusted() -> bool {
    macos::accessibility_trusted()
}
