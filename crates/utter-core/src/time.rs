//! OS-free date handling: the civil calendar from Unix time, ISO 8601 as Foundation's
//! `.iso8601` JSON strategy writes and reads it (the format of stored records), and local days
//! for a time zone the caller supplies. The offset and first weekday come from the OS through
//! the caller.

/// Milliseconds in a day.
pub const DAY_MS: i64 = 86_400_000;

/// A date and time of day in the proleptic Gregorian calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Civil {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl Civil {
    /// The civil time `seconds` after the Unix epoch, in UTC.
    pub fn from_seconds(seconds: i64) -> Self {
        let days = seconds.div_euclid(86_400);
        let of_day = seconds.rem_euclid(86_400);
        let (year, month, day) = civil_from_days(days);
        Self {
            year,
            month,
            day,
            hour: (of_day / 3600) as u32,
            minute: (of_day % 3600 / 60) as u32,
            second: (of_day % 60) as u32,
        }
    }

    /// The date as `2026-10-13`.
    pub fn date(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

/// Days since 1970-01-01 of a civil date (Howard Hinnant's `days_from_civil`). A day or month
/// past its end runs on into the next, as Foundation's lenient parsing does.
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let month = i64::from(month);
    let (year, month) = (
        year + (month - 1).div_euclid(12),
        (month - 1).rem_euclid(12) + 1,
    );
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468 + i64::from(day) - 1
}

/// The civil date of a day number (Howard Hinnant's `civil_from_days`).
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// ISO 8601 in UTC to the second, as Foundation's `.iso8601` date strategy writes it:
/// `2026-10-01T10:00:00Z`.
pub fn iso8601(seconds: i64) -> String {
    let t = Civil::from_seconds(seconds);
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        t.date(),
        t.hour,
        t.minute,
        t.second
    )
}

/// Seconds since the epoch, rounded down, of an ISO 8601 date and time as Foundation's
/// `.iso8601` strategy reads it, measured on macOS 27.0.1: `Y-M-DTh:m:s`, each a run of digits
/// (the year up to 6, the others up to 10), an optional fraction of up to 9 digits after `.`,
/// then a zone: `Z` or `z`; `GMT` or `UTC` in any case, alone or before an offset; or an offset
/// `±h[h][[:]m[m][[:]s[s]]]` of at most 18 hours. Whatever follows the zone is ignored. A month
/// past 1–12 or a day past 1–31 is `None`; any other field past its range runs on (`02-30` is
/// March's 2nd, `10:00:60` is `10:01:00`). Days before 15 October 1582 are proleptic Gregorian here,
/// where Foundation reads them as Julian (year 0 is two days apart); no stored date is that old.
pub fn parse_iso8601(text: &str) -> Option<i64> {
    let mut scan = Scan {
        bytes: text.as_bytes(),
        at: 0,
    };
    let year = scan.number(6)?;
    scan.expect(b'-')?;
    let month = scan.number(10)?;
    scan.expect(b'-')?;
    let day = scan.number(10)?;
    scan.expect(b'T')?;
    let hour = scan.number(10)?;
    scan.expect(b':')?;
    let minute = scan.number(10)?;
    scan.expect(b':')?;
    let second = scan.number(10)?;
    // A fraction never moves the floor past the whole second it follows.
    if scan.peek() == Some(b'.') {
        scan.at += 1;
        scan.number(9)?;
    }
    let offset = scan.zone()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let days = days_from_civil(year, month as u32, day as u32);
    Some(days * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

/// [`parse_iso8601`]'s cursor over the text's bytes.
struct Scan<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Scan<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn expect(&mut self, byte: u8) -> Option<()> {
        (self.peek()? == byte).then(|| self.at += 1)
    }

    /// A run of 1 to `max` digits; `None` for a shorter or longer one.
    fn number(&mut self, max: usize) -> Option<i64> {
        let run = self.bytes[self.at..]
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count();
        if run == 0 || run > max {
            return None;
        }
        let digits = &self.bytes[self.at..self.at + run];
        self.at += run;
        Some(digits.iter().fold(0, |n, d| n * 10 + i64::from(d - b'0')))
    }

    /// At most two digits, after a `:` or straight on; `None` when there are none, and an
    /// error when a `:` has no digit after it and `colon_needs_digits`.
    fn part(&mut self, colon_needs_digits: bool) -> Result<Option<i64>, ()> {
        let colon = self.peek() == Some(b':');
        let from = self.at + usize::from(colon);
        let digits: Vec<u8> = self
            .bytes
            .get(from..)
            .unwrap_or_default()
            .iter()
            .take(2)
            .take_while(|c| c.is_ascii_digit())
            .copied()
            .collect();
        if digits.is_empty() {
            return if colon && colon_needs_digits {
                Err(())
            } else {
                Ok(None)
            };
        }
        self.at = from + digits.len();
        Ok(Some(
            digits.iter().fold(0, |n, d| n * 10 + i64::from(d - b'0')),
        ))
    }

    /// The zone's offset east of UTC, in seconds.
    fn zone(&mut self) -> Option<i64> {
        match self.peek()? {
            b'Z' | b'z' => return Some(0),
            b'+' | b'-' => {}
            _ => {
                let name = self.bytes.get(self.at..self.at + 3)?;
                if !name.eq_ignore_ascii_case(b"GMT") && !name.eq_ignore_ascii_case(b"UTC") {
                    return None;
                }
                self.at += 3;
                if !matches!(self.peek(), Some(b'+' | b'-')) {
                    return Some(0);
                }
            }
        }
        let east = self.peek() == Some(b'+');
        self.at += 1;
        if !self.peek()?.is_ascii_digit() {
            return None;
        }
        let hours = self.part(false).ok()??;
        let minutes = self.part(true).ok()?;
        let seconds = match minutes {
            Some(_) => self.part(false).ok()?.unwrap_or(0),
            None => 0,
        };
        let magnitude = hours * 3600 + minutes.unwrap_or(0) * 60 + seconds;
        if magnitude > 18 * 3600 {
            return None;
        }
        Some(if east { magnitude } else { -magnitude })
    }
}

/// The local calendar: a time zone's offset at any moment, and the day a week starts on
/// (Foundation's `Calendar.current`).
pub trait LocalCalendar {
    /// Seconds east of UTC at the moment `ms` (Unix milliseconds).
    fn offset_seconds(&self, ms: i64) -> i64;
    /// The first day of the week: 1 is Sunday, 2 Monday, … 7 Saturday (Foundation's numbering).
    fn first_weekday(&self) -> u32;

    /// The local day `ms` falls on, as days since 1970-01-01.
    fn day(&self, ms: i64) -> i64 {
        (ms + self.offset_seconds(ms) * 1000).div_euclid(DAY_MS)
    }

    /// Foundation's weekday of a local day: 1 is Sunday.
    fn weekday(&self, day: i64) -> u32 {
        // 1970-01-01 was a Thursday.
        ((day + 4).rem_euclid(7) + 1) as u32
    }

    /// The first local day of the week holding `day`.
    fn week_start(&self, day: i64) -> i64 {
        let back = (i64::from(self.weekday(day)) - i64::from(self.first_weekday())).rem_euclid(7);
        day - back
    }
}

/// A calendar with one fixed offset, for tests and for zones without daylight saving.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixedCalendar {
    pub offset_seconds: i64,
    pub first_weekday: u32,
}

impl LocalCalendar for FixedCalendar {
    fn offset_seconds(&self, _ms: i64) -> i64 {
        self.offset_seconds
    }
    fn first_weekday(&self) -> u32 {
        self.first_weekday
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_round_trips() {
        for days in [-719_468, -1, 0, 1, 20_000, 20_739, 2_932_896] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
    }

    #[test]
    fn writes_as_foundation_does() {
        assert_eq!(iso8601(1_790_848_800), "2026-10-01T10:00:00Z");
        assert_eq!(iso8601(-1), "1969-12-31T23:59:59Z");
        assert_eq!(iso8601(0), "1970-01-01T00:00:00Z");
    }

    /// Each line measured with Foundation's `.iso8601` decoding on macOS 27.0.1.
    #[test]
    fn reads_as_foundation_does() {
        let cases = [
            ("2026-10-01T10:00:00Z", Some(1_790_848_800)),
            ("2026-13-01T10:00:00Z", None),
            ("2026-10-32T10:00:00Z", None),
            ("2026-02-30T10:00:00Z", Some(1_772_445_600)),
            ("2026-10-01T10:00:60Z", Some(1_790_848_860)),
            ("2026-10-01T24:00:00Z", Some(1_790_899_200)),
            ("2026-10-01T10:60:00Z", Some(1_790_852_400)),
            ("2026-00-01T10:00:00Z", None),
            ("2026-10-00T10:00:00Z", None),
            ("2026-10-01T10:00:00+5:30", Some(1_790_829_000)),
            ("2026-10-01T10:00:00+05:30", Some(1_790_829_000)),
            ("2026-10-01T10:00:00+0530", Some(1_790_829_000)),
            ("2026-10-01T10:00:00+05", Some(1_790_830_800)),
            ("2026-10-01T10:00:00Z ", Some(1_790_848_800)),
            ("2026-10-01T10:00:00ZX", Some(1_790_848_800)),
            ("2026-10-01T10:00:00GMT", Some(1_790_848_800)),
            ("2026-10-01T10:00:00UTC", Some(1_790_848_800)),
            ("2026-10-01T10:00:00z", Some(1_790_848_800)),
            ("2026-10-01T10:00:00.123Z", Some(1_790_848_800)),
            ("2026-10-01T10:00:00.Z", None),
            ("2026-10-01T10:00:00-00:00", Some(1_790_848_800)),
            ("2026-10-01T10:00:00+14:00", Some(1_790_798_400)),
            ("2026-10-01T10:00:00+25:00", None),
            ("2026-10-01T10:00:00+05:61", Some(1_790_827_140)),
            ("2026-10-01T10:00:00", None),
            ("2026-10-01 10:00:00Z", None),
            ("10000-10-01T10:00:00Z", Some(253_426_010_400)),
            ("2026-10-31T10:00:00Z", Some(1_793_440_800)),
            ("2026-09-31T10:00:00Z", Some(1_790_848_800)),
            ("2026-12-31T10:00:00Z", Some(1_798_711_200)),
            ("2026-10-01T25:00:00Z", Some(1_790_902_800)),
            ("2026-10-01T99:00:00Z", Some(1_791_169_200)),
            ("2026-10-01T10:61:00Z", Some(1_790_852_460)),
            ("2026-10-01T10:99:00Z", Some(1_790_854_740)),
            ("2026-10-01T10:00:61Z", Some(1_790_848_861)),
            ("2026-10-01T10:00:99Z", Some(1_790_848_899)),
            ("2026-10-01T10:00:00+18:00", Some(1_790_784_000)),
            ("2026-10-01T10:00:00+19:00", None),
            ("2026-10-01T10:00:00+23:59", None),
            ("2026-10-01T10:00:00+24:00", None),
            ("2026-10-01T10:00:00-24:00", None),
            ("2026-10-01T10:00:00+05:99", Some(1_790_824_860)),
            ("2026-10-01T10:00:00+5", Some(1_790_830_800)),
            ("2026-10-01T10:00:00+530", None),
            ("2026-10-01T10:00:00+05:3", Some(1_790_830_620)),
            ("2026-10-01T10:00:00+05:30X", Some(1_790_829_000)),
            ("2026-10-01T10:00:00+05:30 ", Some(1_790_829_000)),
            ("2026-10-01T10:00:00+05:30:00", Some(1_790_829_000)),
            ("2026-10-01T10:00:00GMT+5", Some(1_790_830_800)),
            ("2026-10-01T10:00:00GMT+05:30", Some(1_790_829_000)),
            ("2026-10-01T10:00:00UTC-01:00", Some(1_790_852_400)),
            ("2026-10-01T10:00:00EST", None),
            ("2026-10-01T10:00:00Q", None),
            ("2026-10-01T10:00:00 Z", None),
            ("2026-10-01T10:00:00Zgarbage123", Some(1_790_848_800)),
            ("2026-10-01T10:00:00.5+05:30", Some(1_790_829_000)),
            ("2026-10-01T10:00:00,5Z", None),
            ("99999-10-01T10:00:00Z", Some(3_093_520_068_000)),
            ("2026-1-01T10:00:00Z", Some(1_767_261_600)),
            ("2026-10-1T10:00:00Z", Some(1_790_848_800)),
            ("2026-10-01T1:00:00Z", Some(1_790_816_400)),
            ("2026-10-01T10:0:00Z", Some(1_790_848_800)),
            ("2026-10-01T10:00:0Z", Some(1_790_848_800)),
            ("2026-10-01t10:00:00Z", None),
            ("20261001T100000Z", None),
            ("2026-10-01T10:00Z", None),
            ("2026-10-01T10:00:00+18:30", None),
            ("2026-10-01T10:00:00+18:01", None),
            ("2026-10-01T10:00:00-18:00", Some(1_790_913_600)),
            ("2026-10-01T10:00:00-18:01", None),
            ("2026-10-01T10:00:00+17:99", None),
            ("2026-10-01T10:00:00+05301", Some(1_790_828_999)),
            ("2026-10-01T10:00:00+053", Some(1_790_830_620)),
            ("2026-10-01T10:00:00+05:", None),
            ("2026-10-01T10:00:00+", None),
            ("2026-10-01T10:00:00+005:30", Some(1_790_848_470)),
            ("2026-10-01T10:00:00+05:300", Some(1_790_829_000)),
            ("2026-10-01T10:00:00GMT", Some(1_790_848_800)),
            ("2026-10-01T10:00:00GMTX", Some(1_790_848_800)),
            ("2026-10-01T10:00:00GMT+", None),
            ("2026-10-01T10:00:00gmt", Some(1_790_848_800)),
            ("2026-10-01T10:00:00UT", None),
            ("2026-013-01T10:00:00Z", None),
            ("2026-10-001T10:00:00Z", Some(1_790_848_800)),
            ("2026-10-01T010:00:00Z", Some(1_790_848_800)),
            ("2026-10-01T10:000:00Z", Some(1_790_848_800)),
            ("2026-10-01T10:00:000Z", Some(1_790_848_800)),
            ("2026-10-01T10:00:0000000000060Z", None),
            ("2026--01T10:00:00Z", None),
            ("-2026-10-01T10:00:00Z", None),
            ("+2026-10-01T10:00:00Z", None),
            (" 2026-10-01T10:00:00Z", None),
            ("2026-10-01T10:00:00.Z", None),
            ("2026-10-01T10:00:00.1234567890123Z", None),
            ("2026-10-01T10:00:00.9Z", Some(1_790_848_800)),
            ("2026-10-01T10:00Z", None),
            ("2026-10-01T10::00Z", None),
            ("2026-10-01TT10:00:00Z", None),
            ("2026-10-01T10:00:0000060Z", Some(1_790_848_860)),
            ("2026-10-01T10:00:00000060Z", Some(1_790_848_860)),
            ("2026-10-01T10:00:000000060Z", Some(1_790_848_860)),
            ("2026-10-01T10:00:0000000060Z", Some(1_790_848_860)),
            ("2026-10-01T10:00:00000000060Z", None),
            ("2026-10-01T10:00:00.123456789Z", Some(1_790_848_800)),
            ("2026-10-01T10:00:00.1234567890Z", None),
            ("2026-10-01T10:00:00.12345678901Z", None),
            ("2026-10-01T10:00:00.123456789012Z", None),
            ("202600-10-01T10:00:00Z", Some(6_331_294_922_400)),
            ("2026000-10-01T10:00:00Z", None),
            ("20260000-10-01T10:00:00Z", None),
            ("2026-0000000010-01T10:00:00Z", Some(1_790_848_800)),
            ("2026-10-01T10:00:00utc", Some(1_790_848_800)),
            ("2026-10-01T10:00:00Utc+1", Some(1_790_845_200)),
            ("2026-10-01T10:00:00+05:30:61", Some(1_790_828_939)),
            ("2026-10-01T10:00:00+05:30:99", Some(1_790_828_901)),
            ("2026-10-01T10:00:00+05:30:0", Some(1_790_829_000)),
            ("2026-10-01T10:00:00+05:30:", Some(1_790_829_000)),
            ("2026-10-01T10:00:00+0:0", Some(1_790_848_800)),
            ("2026-10-01T10:00:00+18", Some(1_790_784_000)),
            ("2026-10-01T10:00:00+17:59:60", Some(1_790_784_000)),
            ("2026-10-01T10:00:00+18:00:01", None),
            ("2026-10-01T10:00:00+0530Z", Some(1_790_829_000)),
            ("2026-10-01T10:00:00-0", Some(1_790_848_800)),
        ];
        for (text, expected) in cases {
            assert_eq!(parse_iso8601(text), expected, "{text:?}");
        }
    }

    #[test]
    fn local_days_and_weeks() {
        let india = FixedCalendar {
            offset_seconds: 19_800,
            first_weekday: 1,
        };
        // 2026-10-12T20:00:00Z is 13 Oct 01:30 in India.
        let ms = 1_791_835_200_000;
        assert_eq!(civil_from_days(india.day(ms)), (2026, 10, 13));
        let day = india.day(ms);
        assert_eq!(india.weekday(day), 3, "a Tuesday");
        assert_eq!(civil_from_days(india.week_start(day)), (2026, 10, 11));
        let monday = FixedCalendar {
            first_weekday: 2,
            ..india
        };
        assert_eq!(civil_from_days(monday.week_start(day)), (2026, 10, 12));
    }
}
