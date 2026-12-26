//! Calendar events as Utter uses them, whichever calendar they come from: macOS Calendar
//! through EventKit (`utter_platform::calendar`), or on Windows Google Calendar and Outlook,
//! whose answers [`google`] and [`graph`] read and [`oauth`] signs in to. Merging the accounts
//! and every decision about a sign-in's tokens are here, with no network.

pub mod google;
pub mod graph;
pub mod oauth;

/// One occurrence of an event, as the calendar holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// The occurrence id: the event's identifier plus its start, since every occurrence of a
    /// repeating event shares the identifier.
    pub id: String,
    /// The event's identifier, which every occurrence of a repeating event shares.
    pub series: String,
    pub title: String,
    /// Unix milliseconds.
    pub start_ms: i64,
    pub end_ms: i64,
    /// The other people invited, without rooms or the person themself.
    pub attendees: Vec<Attendee>,
    /// Where a call link may be: the event's URL, location and notes.
    pub url: Option<String>,
    pub location: Option<String>,
    pub notes: Option<String>,
    /// The calendar it is on.
    pub calendar: Option<String>,
}

/// Someone invited: their name and their address, as the calendar has them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attendee {
    pub name: Option<String>,
    pub address: Option<String>,
}

impl Attendee {
    /// The name the Meeting page shows: their name, or their address when there is none.
    pub fn shown(&self) -> Option<&str> {
        self.name.as_deref().or(self.address.as_deref())
    }
}

/// The occurrence id built from the event's identifier and its start.
pub fn occurrence_id(identifier: &str, start_ms: i64) -> String {
    format!("{identifier}@{start_ms}")
}

/// An attendee's address without its `mailto:`.
pub fn address(url: &str) -> &str {
    url.strip_prefix("mailto:")
        .or_else(|| url.strip_prefix("MAILTO:"))
        .unwrap_or(url)
}

/// The events of every account in one list, soonest first. A meeting on two of them (an invite
/// to both a Google and an Outlook address, or a calendar shared into another) is kept once: the
/// same title, start and end.
pub fn merge(accounts: Vec<Vec<Event>>) -> Vec<Event> {
    let mut events: Vec<Event> = accounts.into_iter().flatten().collect();
    events.sort_by_key(|event| (event.start_ms, event.end_ms));
    let mut kept: Vec<Event> = Vec::with_capacity(events.len());
    for event in events {
        let same = |other: &Event| {
            other.start_ms == event.start_ms
                && other.end_ms == event.end_ms
                && other.title.trim().to_lowercase() == event.title.trim().to_lowercase()
        };
        let start = event.start_ms;
        if !kept
            .iter()
            .rev()
            .take_while(|other| other.start_ms == start)
            .any(same)
        {
            kept.push(event);
        }
    }
    kept
}

/// Whether `event` overlaps `from_ms` to `to_ms`.
pub fn overlaps(event: &Event, from_ms: i64, to_ms: i64) -> bool {
    event.start_ms < to_ms && event.end_ms > from_ms
}

/// Unix milliseconds of a date and time as Google and Microsoft Graph write them: RFC 3339
/// (`2026-12-22T09:30:00+05:30`, `…Z`), or with no zone, which is read as UTC (Graph's
/// `dateTime` asked in UTC: `2026-12-22T04:00:00.0000000`).
pub fn parse_time_ms(text: &str) -> Option<i64> {
    let text = text.trim();
    let zoned = crate::time::parse_iso8601(text).map(|seconds| seconds * 1000);
    zoned.or_else(|| crate::time::parse_iso8601(&format!("{text}Z")).map(|s| s * 1000))
}

#[cfg(test)]
pub(crate) fn sample(id: &str, title: &str, start_ms: i64, end_ms: i64) -> Event {
    Event {
        id: id.to_owned(),
        series: id.to_owned(),
        title: title.to_owned(),
        start_ms,
        end_ms,
        attendees: Vec::new(),
        url: None,
        location: None,
        notes: None,
        calendar: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_occurrence_has_its_own_id() {
        assert_ne!(occurrence_id("E1", 1_000), occurrence_id("E1", 2_000));
        assert_eq!(occurrence_id("E1", 1_000), "E1@1000");
    }

    #[test]
    fn an_address_loses_its_scheme() {
        assert_eq!(address("mailto:priya@example.com"), "priya@example.com");
        assert_eq!(address("urn:uuid:1"), "urn:uuid:1");
    }

    #[test]
    fn two_accounts_merge_soonest_first_with_a_shared_meeting_once() {
        let google = vec![
            sample("g1", "Design review", 3_000, 4_000),
            sample("g2", "Standup", 1_000, 2_000),
        ];
        let outlook = vec![
            sample("o1", "standup ", 1_000, 2_000),
            sample("o2", "Standup", 1_000, 2_500),
            sample("o3", "Lunch", 2_000, 3_000),
        ];
        let ids: Vec<String> = merge(vec![google, outlook])
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(ids, ["g2", "o2", "o3", "g1"]);
    }

    #[test]
    fn times_read_with_a_zone_or_as_utc() {
        assert_eq!(
            parse_time_ms("2026-12-22T09:30:00+05:30"),
            parse_time_ms("2026-12-22T04:00:00Z")
        );
        assert_eq!(
            parse_time_ms("2026-12-22T04:00:00.0000000"),
            parse_time_ms("2026-12-22T04:00:00Z")
        );
        assert_eq!(parse_time_ms("2026-12-22"), None);
    }
}
