//! The time the recording capsule shows: how long the recording has run, or what is left before
//! the cap.

/// `seconds` as minutes and seconds, "0:07" or "12:05"; past an hour, "1:02:03". Never
/// negative.
pub fn text(seconds: i64) -> String {
    let s = seconds.max(0);
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Whole seconds from `start` to `now` (both in seconds on one clock), rounded down, never
/// negative.
pub fn elapsed_seconds(start: f64, now: f64) -> i64 {
    ((now - start) as i64).max(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed() {
        assert_eq!(elapsed_seconds(1000.0, 1007.9), 7);
        assert_eq!(elapsed_seconds(1000.0, 999.0), 0);
    }
}
