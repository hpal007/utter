//! Day notes: one plain-text note a day, kept as `YYYY-MM-DD.txt`. What a day is called, how a
//! day is named in a request, and how a line is added; the files are the app's to read and write.

use crate::time::Civil;

/// Today's date, `2026-11-29`, at `now_ms` in a time zone `offset_seconds` from UTC.
pub fn today(now_ms: i64, offset_seconds: i64) -> String {
    Civil::from_seconds(now_ms.div_euclid(1000) + offset_seconds).date()
}

/// The day a request names: `today`, `yesterday` or a real `YYYY-MM-DD` date, against `today`.
/// `None` for anything else.
pub fn day_named(name: &str, today: &str) -> Option<String> {
    match name.trim() {
        "" | "today" => Some(today.to_owned()),
        "yesterday" => day_before(today),
        date => valid_date(date).then(|| date.to_owned()),
    }
}

/// The day before `date`.
pub fn day_before(date: &str) -> Option<String> {
    let (year, month, day) = parts(date)?;
    let days = crate::time::days_from_civil(year, month, day) - 1;
    let (year, month, day) = crate::time::civil_from_days(days);
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

/// The note file's name for `date`.
pub fn file_name(date: &str) -> String {
    format!("{date}.txt")
}

/// `note` with `line` added at the end, on a line of its own.
pub fn with_line(note: &str, line: &str) -> String {
    let line = line.trim();
    if note.trim().is_empty() {
        return line.to_owned();
    }
    format!("{}\n{line}", note.trim_end())
}

/// `text`, typed over the note as it `was`, with what was added to the note since (`now`) on
/// lines of its own under it. `text` itself stays as typed, so a cursor in it need not move.
pub fn with_added(text: &str, was: &str, now: &str) -> String {
    // An added line trims the note's end first.
    let old: Vec<&str> = was.trim_end().lines().collect();
    let new: Vec<&str> = now.lines().collect();
    let shorter = old.len().min(new.len());
    let head = (0..shorter).take_while(|&i| old[i] == new[i]).count();
    let foot = (1..=shorter - head)
        .take_while(|&i| old[old.len() - i] == new[new.len() - i])
        .count();
    let added = new[head..new.len() - foot].join("\n");
    if now == was || added.trim().is_empty() {
        return text.to_owned();
    }
    format!("{text}\n{}", added.trim())
}

/// Whether `date` is a real `YYYY-MM-DD` date.
fn valid_date(date: &str) -> bool {
    parts(date).is_some()
}

/// The year, month and day of a real `YYYY-MM-DD` date.
fn parts(date: &str) -> Option<(i64, u32, u32)> {
    let bytes = date.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year: i64 = date[0..4].parse().ok()?;
    let month: u32 = date[5..7].parse().ok()?;
    let day: u32 = date[8..10].parse().ok()?;
    let days = crate::time::days_from_civil(year, month, day);
    // A day past the month's end comes back as another date.
    (crate::time::civil_from_days(days) == (year, month, day)).then_some((year, month, day))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_is_named_today_yesterday_or_by_its_date() {
        assert_eq!(today(1_795_934_000_000, 19_800), "2026-11-29");
        assert_eq!(
            day_named("today", "2026-12-01").as_deref(),
            Some("2026-12-01")
        );
        assert_eq!(
            day_named("yesterday", "2026-12-01").as_deref(),
            Some("2026-11-30")
        );
        assert_eq!(
            day_named("2026-11-04", "2026-12-01").as_deref(),
            Some("2026-11-04")
        );
        assert_eq!(day_named("2026-02-30", "2026-12-01"), None);
        assert_eq!(day_named("tomorrow", "2026-12-01"), None);
    }

    #[test]
    fn a_line_goes_at_the_end_on_its_own() {
        assert_eq!(with_line("", " call Ravi "), "call Ravi");
        assert_eq!(with_line("first\n\n", "second"), "first\nsecond");
    }
}
