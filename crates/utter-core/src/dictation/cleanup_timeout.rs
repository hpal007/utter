//! How long cleanup may take for a given number of words, and when the banner says
//! it is slow.

use crate::unicode_text::split_on_whitespace;

/// Seconds any request gets, enough for a cold start of the local cleanup helper.
pub const BASE: f64 = 12.0;
/// Seconds per word on top, well above the slowest word rate seen.
pub const PER_WORD: f64 = 0.15;
/// Seconds no request waits beyond, however long the dictation.
pub const CEILING: f64 = 90.0;
/// Seconds into a cleanup the banner says it is taking longer than usual.
pub const TAKING_LONGER_AFTER: f64 = 9.0;

/// The budget for a cleanup of `words` words.
pub fn budget(words: i64) -> f64 {
    CEILING.min(BASE + PER_WORD * words.max(0) as f64)
}

/// The budget for a cleanup of `text`, counting its words.
pub fn budget_for(text: &str) -> f64 {
    budget(split_on_whitespace(text).len() as i64)
}

/// The length bucket a cleanup's runs and timeouts are counted under.
pub fn bucket(words: i64) -> &'static str {
    match words {
        ..50 => "under50",
        50..200 => "50to200",
        200..700 => "200to700",
        _ => "700plus",
    }
}
