//! The next calendar meetings for the Meeting page (`calendar.next`), and the event a meeting is
//! recorded in, each with its call link when its URL, location or notes hold one. Read through
//! EventKit on macOS from every account in macOS Calendar; on Windows from the Google Calendar
//! and Outlook accounts signed in to (`calendar_accounts.rs`).

use utter_common::protocol::{Calendar, CalendarAccess, CalendarAccountState, CalendarEvent};
use utter_core::meetings::naming::Invitee;
use utter_core::meetings::urls;
use utter_platform::calendar::Event;
#[cfg(not(windows))]
use utter_platform::permissions::{self, Permission, PermissionKind};

/// How far ahead to look for meetings.
const AHEAD_MS: i64 = 7 * 24 * 3_600_000;
/// How far back to look, for a meeting that began and is not over yet.
const BEHIND_MS: i64 = 12 * 3_600_000;
/// How many meetings `calendar.next` returns: one under way, the next, and the three after it that
/// the top of the Meetings page lists.
const SHOWN: usize = 5;

/// The meetings not over at `now_ms`, soonest first, and whether Utter may read the calendar.
pub fn next(now_ms: i64) -> Calendar {
    let access = access();
    let events = if access == CalendarAccess::Granted {
        upcoming(events(now_ms - BEHIND_MS, now_ms + AHEAD_MS), now_ms)
    } else {
        Vec::new()
    };
    Calendar { access, events }
}

/// The meeting with occurrence id `id`, among those `next` would return at `now_ms`.
pub fn find(id: &str, now_ms: i64) -> Option<CalendarEvent> {
    next(now_ms).events.into_iter().find(|event| event.id == id)
}

/// The calendar event a meeting is recorded in: its title and who was invited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedIn {
    pub title: String,
    /// The identifier every occurrence of the event shares, kept as the meeting's
    /// `calendar_series` so a folder can take in its later meetings.
    pub series: String,
    /// The other invitees, used to name the meeting's speakers.
    pub invited: Vec<Invitee>,
}

/// The event a meeting starting at `now_ms` is recorded in: the event `named` when it is on the
/// calendar, else the one under way (or starting within [`EARLY_MS`](crate::meeting::EARLY_MS))
/// whose start is nearest to now. `None` without the Calendars permission.
pub fn recorded_in(now_ms: i64, named: Option<&str>) -> Option<RecordedIn> {
    // On Windows the events known are those of connected accounts, and asking for the access
    // could wait on the network.
    #[cfg(not(windows))]
    if access() != CalendarAccess::Granted {
        return None;
    }
    let early = crate::meeting::EARLY_MS;
    event_among(
        known_events(now_ms - BEHIND_MS, now_ms + early),
        named,
        now_ms,
    )
}

fn event_among(events: Vec<Event>, named: Option<&str>, now_ms: i64) -> Option<RecordedIn> {
    let early = crate::meeting::EARLY_MS;
    let event = named
        .and_then(|id| events.iter().find(|e| e.id == id))
        .or_else(|| {
            events
                .iter()
                .filter(|e| e.start_ms - early <= now_ms && now_ms < e.end_ms)
                .min_by_key(|e| (e.start_ms - now_ms).abs())
        })?;
    Some(RecordedIn {
        title: event.title.trim().to_owned(),
        series: event.series.clone(),
        invited: event
            .attendees
            .iter()
            .filter_map(|a| {
                Some(Invitee {
                    name: a.shown()?.trim().to_owned(),
                    address: a.address.as_ref().map(|address| address.to_lowercase()),
                })
            })
            .collect(),
    })
}

/// The events overlapping `from_ms` to `to_ms`, soonest first: macOS Calendar's on the Mac,
/// the connected accounts' on Windows.
pub fn events(from_ms: i64, to_ms: i64) -> Vec<Event> {
    #[cfg(windows)]
    {
        crate::calendar_accounts::events(from_ms, to_ms)
    }
    #[cfg(not(windows))]
    {
        utter_platform::calendar::events(from_ms, to_ms)
    }
}

/// [`events`], never waiting on the network, for a meeting's start: on Windows those of the last
/// read, which the menu bar icon makes each minute.
pub fn known_events(from_ms: i64, to_ms: i64) -> Vec<Event> {
    #[cfg(windows)]
    {
        crate::calendar_accounts::known_events(from_ms, to_ms)
    }
    #[cfg(not(windows))]
    {
        events(from_ms, to_ms)
    }
}

#[cfg(not(windows))]
fn access() -> CalendarAccess {
    if !utter_platform::calendar::SUPPORTED {
        return CalendarAccess::Unsupported;
    }
    match permissions::status(PermissionKind::Calendars) {
        Permission::Granted | Permission::NotNeeded => CalendarAccess::Granted,
        Permission::NotDetermined => CalendarAccess::NotAsked,
        Permission::Denied => CalendarAccess::Denied,
    }
}

#[cfg(windows)]
fn access() -> CalendarAccess {
    let states: Vec<CalendarAccountState> = crate::calendar_accounts::accounts()
        .into_iter()
        .map(|account| account.state)
        .collect();
    accounts_access(&states)
}

/// Whether Utter may read the calendar on Windows, from its accounts: read with one connected;
/// "denied" when every sign-in kept expired, "not asked" before any, unsupported in a build
/// that can sign in to none.
#[cfg_attr(not(windows), allow(dead_code))]
fn accounts_access(states: &[CalendarAccountState]) -> CalendarAccess {
    let any = |wanted| states.contains(&wanted);
    if any(CalendarAccountState::Connected) {
        CalendarAccess::Granted
    } else if any(CalendarAccountState::Expired) {
        CalendarAccess::Denied
    } else if any(CalendarAccountState::NotConnected) {
        CalendarAccess::NotAsked
    } else {
        CalendarAccess::Unsupported
    }
}

/// The first [`SHOWN`] of `events` not over at `now_ms`, as `calendar.next` returns them.
fn upcoming(events: Vec<Event>, now_ms: i64) -> Vec<CalendarEvent> {
    let mut events: Vec<Event> = events.into_iter().filter(|e| e.end_ms > now_ms).collect();
    events.sort_by_key(|event| (event.start_ms, event.end_ms));
    events
        .into_iter()
        .take(SHOWN)
        .map(to_calendar_event)
        .collect()
}

fn to_calendar_event(event: Event) -> CalendarEvent {
    let texts = [&event.url, &event.location, &event.notes];
    let link = urls::meeting_link(texts.into_iter().filter_map(|text| text.as_deref()));
    let (link, service) = match link {
        Some((link, room)) => (Some(link), Some(room.service.to_owned())),
        None => (None, None),
    };
    CalendarEvent {
        id: event.id,
        title: event.title.trim().to_owned(),
        start_ms: event.start_ms,
        end_ms: event.end_ms,
        attendees: event
            .attendees
            .iter()
            .filter_map(|a| a.shown().map(str::to_owned))
            .collect(),
        link,
        service,
        calendar: event.calendar,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use utter_platform::calendar::Attendee;

    fn event(id: &str, start_ms: i64, end_ms: i64) -> Event {
        Event {
            id: id.to_owned(),
            series: format!("{id}-series"),
            title: format!(" {id} "),
            start_ms,
            end_ms,
            attendees: vec![Attendee {
                name: Some("Priya Shah".to_owned()),
                address: Some("Priya@Example.com".to_owned()),
            }],
            url: None,
            location: None,
            notes: None,
            calendar: Some("Work".to_owned()),
        }
    }

    /// Only those starting in the span, soonest first, with no cap on how many.
    #[test]
    fn the_meetings_not_over_come_soonest_first_with_their_call_links() {
        let now = 1_800_000_000_000;
        let minute = 60_000;
        let mut review = event("review", now + 30 * minute, now + 60 * minute);
        review.notes = Some("Join with Google Meet: https://meet.google.com/abc-defg-hij".into());
        let mut standup = event("standup", now - 5 * minute, now + 10 * minute);
        standup.location = Some("https://us02web.zoom.us/j/81234567890".into());
        let events = vec![
            review,
            event("over", now - 60 * minute, now - minute),
            standup,
            event("later", now + 120 * minute, now + 150 * minute),
            event("tomorrow", now + 1440 * minute, now + 1500 * minute),
            event("friday", now + 2880 * minute, now + 2940 * minute),
            event("monday", now + 7200 * minute, now + 7260 * minute),
        ];
        let shown = upcoming(events, now);
        let ids: Vec<&str> = shown.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["standup", "review", "later", "tomorrow", "friday"]);
        assert_eq!(shown[0].service.as_deref(), Some("Zoom"));
        assert_eq!(shown[0].title, "standup");
        assert_eq!(
            shown[1].link.as_deref(),
            Some("https://meet.google.com/abc-defg-hij")
        );
        assert_eq!(shown[2].link, None);
    }

    #[test]
    fn windows_reads_the_calendar_with_one_account_connected() {
        use CalendarAccountState::{Connected, Expired, NotConnected, NotSetUp};
        assert_eq!(
            accounts_access(&[Expired, Connected]),
            CalendarAccess::Granted
        );
        assert_eq!(
            accounts_access(&[Expired, NotConnected]),
            CalendarAccess::Denied
        );
        assert_eq!(
            accounts_access(&[NotSetUp, NotConnected]),
            CalendarAccess::NotAsked
        );
        assert_eq!(
            accounts_access(&[NotSetUp, NotSetUp]),
            CalendarAccess::Unsupported
        );
    }

    #[test]
    fn a_meeting_is_recorded_in_the_event_under_way_or_named() {
        let now = 1_800_000_000_000;
        let minute = 60_000;
        let mut standup = event("standup", now - 5 * minute, now + 10 * minute);
        standup.attendees.push(Attendee {
            name: None,
            address: Some("sam@example.com".to_owned()),
        });
        let mut review = event("review", now + 10 * minute, now + 40 * minute);
        review.attendees[0].name = Some("Alex Kim".to_owned());
        let events = || {
            vec![
                standup.clone(),
                review.clone(),
                event("later", now + 20 * minute, now + 50 * minute),
            ]
        };
        let under_way = event_among(events(), None, now).expect("the standup");
        assert_eq!(under_way.title, "standup");
        assert_eq!(under_way.series, "standup-series");
        assert_eq!(
            under_way.invited,
            [
                Invitee {
                    name: "Priya Shah".into(),
                    address: Some("priya@example.com".into())
                },
                Invitee {
                    name: "sam@example.com".into(),
                    address: Some("sam@example.com".into())
                }
            ]
        );
        let named = event_among(events(), Some("review"), now).expect("the review");
        assert_eq!(
            (named.title.as_str(), named.invited[0].name.as_str()),
            ("review", "Alex Kim")
        );
        assert_eq!(event_among(events(), None, now + 60 * minute), None);
    }
}
