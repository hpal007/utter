//! The names a call's files go by: one stamp, ISO 8601 to the second with hyphens for colons
//! and a short unique suffix, shared by both halves and the record.

use crate::time::{iso8601, parse_iso8601};

/// The mic half is `mic-<stamp>.wav`.
pub const MIC_PREFIX: &str = "mic-";
/// The system half is `system-<stamp>.wav`.
pub const SYSTEM_PREFIX: &str = "system-";
pub const HALF_SUFFIX: &str = ".wav";
/// The record is `<stamp>.meeting.json`.
pub const RECORD_SUFFIX: &str = ".meeting.json";

/// "2026-09-23T05-31-02Z-A1B2": `unix_seconds` in UTC to the second, colons swapped for hyphens,
/// then `-` and `suffix`, so captures in the same second differ.
pub fn meeting_stamp(unix_seconds: i64, suffix: &str) -> String {
    format!("{}-{suffix}", iso8601(unix_seconds).replace(':', "-"))
}

pub fn mic_file_name(stamp: &str) -> String {
    format!("{MIC_PREFIX}{stamp}{HALF_SUFFIX}")
}

pub fn system_file_name(stamp: &str) -> String {
    format!("{SYSTEM_PREFIX}{stamp}{HALF_SUFFIX}")
}

pub fn record_file_name(stamp: &str) -> String {
    format!("{stamp}{RECORD_SUFFIX}")
}

/// When the recording began, in Unix seconds, read back out of a stamp; `None` when it is not
/// one.
pub fn date_from_stamp(stamp: &str) -> Option<i64> {
    let (date, time) = stamp.split_once('T')?;
    // The four-character uniqueness suffix, after the last hyphen.
    let time = match time.rfind('-') {
        Some(dash) if time[dash..].chars().count() == 5 => &time[..dash],
        _ => time,
    };
    parse_iso8601(&format!("{date}T{}", time.replace('-', ":")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamp_reads_back_as_a_date() {
        // 2025-09-05T10:30:00Z
        let stamp = meeting_stamp(1_757_068_200, "AB12");
        assert_eq!(stamp, "2025-09-05T10-30-00Z-AB12");
        assert_eq!(date_from_stamp(&stamp), Some(1_757_068_200));
        assert_eq!(date_from_stamp("garbage"), None);
        // A stamp without its suffix reads as well.
        assert_eq!(date_from_stamp("2025-09-05T10-30-00Z"), Some(1_757_068_200));
    }

    #[test]
    fn both_halves_and_the_record_share_the_stamp() {
        let stamp = "2026-09-23T05-31-02Z-A1B2";
        assert_eq!(mic_file_name(stamp), "mic-2026-09-23T05-31-02Z-A1B2.wav");
        assert_eq!(
            system_file_name(stamp),
            "system-2026-09-23T05-31-02Z-A1B2.wav"
        );
        assert_eq!(
            record_file_name(stamp),
            "2026-09-23T05-31-02Z-A1B2.meeting.json"
        );
    }
}
