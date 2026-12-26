//! Calendar events for the Meeting page. On macOS they come through EventKit, so every account
//! in macOS Calendar (iCloud, Google, Exchange) is read without signing in; reading needs the
//! Calendars permission (`permissions::PermissionKind::Calendars`). Windows has no shared
//! calendar store: the app signs in to Google Calendar and Outlook instead (`src-tauri`).

#[cfg(target_os = "macos")]
mod macos;

/// Whether this OS's own calendar store is read (macOS Calendar).
pub const SUPPORTED: bool = cfg!(target_os = "macos");

pub use utter_core::calendar::{Attendee, Event, address, occurrence_id};

/// The events overlapping `from_ms` to `to_ms`, soonest first, without all-day, cancelled or
/// declined ones. Empty without the Calendars permission or on an unsupported OS.
pub fn events(from_ms: i64, to_ms: i64) -> Vec<Event> {
    #[cfg(target_os = "macos")]
    {
        let mut events = macos::events(from_ms, to_ms);
        events.sort_by_key(|event| (event.start_ms, event.end_ms));
        events
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (from_ms, to_ms);
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_never_prompts() {
        // The value depends on this machine's grant and calendars; it only must not ask.
        let now = 1_800_000_000_000;
        let _ = events(now, now + 3_600_000);
    }
}
