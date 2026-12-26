//! The local time zone's offset at any moment and the first day of the week, which
//! `utter_core::time::LocalCalendar` needs for Insights' days and weeks.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
use macos as os;
#[cfg(windows)]
use windows as os;

/// Other OSes: UTC, weeks from Sunday.
#[cfg(not(any(target_os = "macos", windows)))]
mod os {
    pub(super) fn offset_seconds(_: i64) -> i64 {
        0
    }
    pub(super) fn first_weekday() -> u32 {
        1
    }
}

/// Seconds east of UTC in this computer's time zone at `ms` (Unix milliseconds).
pub fn offset_seconds(ms: i64) -> i64 {
    os::offset_seconds(ms)
}

/// The day weeks start on in this computer's region: 1 is Sunday, 2 Monday, … 7 Saturday.
pub fn first_weekday() -> u32 {
    os::first_weekday()
}
