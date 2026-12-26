//! `NSTimeZone.localTimeZone` and `NSCalendar.currentCalendar`.

use objc2_foundation::{NSCalendar, NSDate, NSTimeZone};

pub(super) fn offset_seconds(ms: i64) -> i64 {
    let date = NSDate::dateWithTimeIntervalSince1970(ms as f64 / 1000.0);
    NSTimeZone::localTimeZone().secondsFromGMTForDate(&date) as i64
}

pub(super) fn first_weekday() -> u32 {
    u32::try_from(NSCalendar::currentCalendar().firstWeekday()).unwrap_or(1)
}
