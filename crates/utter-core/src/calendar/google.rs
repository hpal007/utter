//! Google Calendar API v3 answers read into [`Event`]s: `calendarList.list` for the calendars
//! shown in Google Calendar, and `events.list` (asked with `singleEvents=true`, so each
//! occurrence of a repeating event comes on its own) for their events.
//! Fields: <https://developers.google.com/workspace/calendar/api/v3/reference/events>.

use serde::Deserialize;

use super::{Attendee, Event, occurrence_id, parse_time_ms};

/// The start of every Google event's identifier, so it never meets an Outlook one.
const ID_PREFIX: &str = "google:";

/// A calendar to read: its id for `events.list` and the name to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarRef {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize)]
struct CalendarList {
    #[serde(default)]
    items: Vec<ListedCalendar>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListedCalendar {
    id: String,
    summary: Option<String>,
    summary_override: Option<String>,
    #[serde(default)]
    selected: bool,
    #[serde(default)]
    primary: bool,
    #[serde(default)]
    hidden: bool,
}

/// The calendars a `calendarList.list` answer names that Google Calendar shows: the primary one
/// and every one ticked there, by the name the person gave it, else its own.
pub fn calendars(body: &str) -> Result<Vec<CalendarRef>, serde_json::Error> {
    let list: CalendarList = serde_json::from_str(body)?;
    Ok(list
        .items
        .into_iter()
        .filter(|calendar| calendar.primary || (calendar.selected && !calendar.hidden))
        .map(|calendar| CalendarRef {
            name: calendar
                .summary_override
                .or(calendar.summary)
                .unwrap_or_else(|| calendar.id.clone()),
            id: calendar.id,
        })
        .collect())
}

/// One page of an `events.list` answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub events: Vec<Event>,
    /// The `pageToken` for the next page; `None` on the last.
    pub next: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventList {
    #[serde(default)]
    items: Vec<GoogleEvent>,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoogleEvent {
    id: String,
    status: Option<String>,
    event_type: Option<String>,
    recurring_event_id: Option<String>,
    summary: Option<String>,
    start: Option<When>,
    end: Option<When>,
    #[serde(default)]
    attendees: Vec<GoogleAttendee>,
    hangout_link: Option<String>,
    conference_data: Option<ConferenceData>,
    location: Option<String>,
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct When {
    /// Set on a timed event; an all-day one has `date` instead.
    date_time: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoogleAttendee {
    email: Option<String>,
    display_name: Option<String>,
    #[serde(rename = "self", default)]
    is_self: bool,
    #[serde(default)]
    resource: bool,
    response_status: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConferenceData {
    #[serde(default)]
    entry_points: Vec<EntryPoint>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EntryPoint {
    entry_point_type: Option<String>,
    uri: Option<String>,
}

/// The events on one page of an `events.list` answer for the calendar named `calendar`, without
/// all-day, cancelled or declined ones, or working-location entries, which are not meetings.
pub fn events(body: &str, calendar: &str) -> Result<Page, serde_json::Error> {
    let list: EventList = serde_json::from_str(body)?;
    Ok(Page {
        events: list
            .items
            .into_iter()
            .filter_map(|event| read(event, calendar))
            .collect(),
        next: list.next_page_token.filter(|token| !token.is_empty()),
    })
}

fn read(event: GoogleEvent, calendar: &str) -> Option<Event> {
    if event.status.as_deref() == Some("cancelled")
        || event.event_type.as_deref() == Some("workingLocation")
    {
        return None;
    }
    let declined = event
        .attendees
        .iter()
        .any(|a| a.is_self && a.response_status.as_deref() == Some("declined"));
    if declined {
        return None;
    }
    let start_ms = parse_time_ms(event.start?.date_time.as_deref()?)?;
    let end_ms = parse_time_ms(event.end?.date_time.as_deref()?)?;
    let series = format!(
        "{ID_PREFIX}{}",
        event.recurring_event_id.as_deref().unwrap_or(&event.id)
    );
    let video = event.conference_data.and_then(|data| {
        data.entry_points
            .into_iter()
            .find(|entry| entry.entry_point_type.as_deref() == Some("video"))
            .and_then(|entry| entry.uri)
    });
    Some(Event {
        id: occurrence_id(&series, start_ms),
        series,
        title: event.summary.unwrap_or_default(),
        start_ms,
        end_ms,
        attendees: event
            .attendees
            .into_iter()
            .filter(|a| !a.is_self && !a.resource)
            .filter_map(|a| {
                let name = a.display_name.filter(|name| !name.trim().is_empty());
                let address = a.email.filter(|address| !address.trim().is_empty());
                (name.is_some() || address.is_some()).then_some(Attendee { name, address })
            })
            .collect(),
        url: event.hangout_link.or(video),
        location: event.location.filter(|text| !text.trim().is_empty()),
        notes: event.description.filter(|text| !text.trim().is_empty()),
        calendar: Some(calendar.to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVENTS: &str = r#"{
      "kind": "calendar#events",
      "nextPageToken": "page-2",
      "items": [
        {
          "id": "abc123_20261222T043000Z",
          "recurringEventId": "abc123",
          "status": "confirmed",
          "summary": "Weekly sync",
          "start": {"dateTime": "2026-12-22T10:00:00+05:30", "timeZone": "Asia/Kolkata"},
          "end": {"dateTime": "2026-12-22T10:30:00+05:30"},
          "hangoutLink": "https://meet.google.com/abc-defg-hij",
          "location": "Room 4",
          "description": "Agenda in the doc",
          "attendees": [
            {"email": "me@example.com", "self": true, "responseStatus": "accepted"},
            {"email": "priya@example.com", "displayName": "Priya Shah", "responseStatus": "accepted"},
            {"email": "sam@example.com", "responseStatus": "needsAction"},
            {"email": "room-4@resource.calendar.google.com", "displayName": "Room 4", "resource": true}
          ]
        },
        {
          "id": "zoom1",
          "status": "tentative",
          "summary": "Vendor call",
          "start": {"dateTime": "2026-12-22T06:00:00Z"},
          "end": {"dateTime": "2026-12-22T06:45:00Z"},
          "conferenceData": {"entryPoints": [
            {"entryPointType": "phone", "uri": "tel:+1-555-0100"},
            {"entryPointType": "video", "uri": "https://us02web.zoom.us/j/81234567890"}
          ]}
        },
        {"id": "holiday", "summary": "Christmas", "start": {"date": "2026-12-25"}, "end": {"date": "2026-12-26"}},
        {"id": "gone", "status": "cancelled", "start": {"dateTime": "2026-12-22T07:00:00Z"}, "end": {"dateTime": "2026-12-22T08:00:00Z"}},
        {"id": "office", "eventType": "workingLocation", "start": {"dateTime": "2026-12-22T03:00:00Z"}, "end": {"dateTime": "2026-12-22T12:00:00Z"}},
        {"id": "no", "summary": "Declined", "start": {"dateTime": "2026-12-22T09:00:00Z"}, "end": {"dateTime": "2026-12-22T10:00:00Z"},
         "attendees": [{"email": "me@example.com", "self": true, "responseStatus": "declined"}]}
      ]
    }"#;

    #[test]
    fn meetings_come_with_their_people_and_call_link() {
        let page = events(EVENTS, "Work").expect("the sample reads");
        assert_eq!(page.next.as_deref(), Some("page-2"));
        let titles: Vec<&str> = page.events.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, ["Weekly sync", "Vendor call"]);
        let sync = &page.events[0];
        let start = parse_time_ms("2026-12-22T04:30:00Z").expect("a time");
        assert_eq!(sync.start_ms, start);
        assert_eq!(sync.end_ms - sync.start_ms, 30 * 60_000);
        assert_eq!(sync.series, "google:abc123");
        assert_eq!(sync.id, format!("google:abc123@{start}"));
        assert_eq!(
            sync.attendees,
            [
                Attendee {
                    name: Some("Priya Shah".into()),
                    address: Some("priya@example.com".into())
                },
                Attendee {
                    name: None,
                    address: Some("sam@example.com".into())
                },
            ]
        );
        assert_eq!(
            sync.url.as_deref(),
            Some("https://meet.google.com/abc-defg-hij")
        );
        assert_eq!(sync.location.as_deref(), Some("Room 4"));
        assert_eq!(sync.notes.as_deref(), Some("Agenda in the doc"));
        assert_eq!(sync.calendar.as_deref(), Some("Work"));
        let vendor = &page.events[1];
        assert_eq!(vendor.series, "google:zoom1");
        assert_eq!(
            vendor.url.as_deref(),
            Some("https://us02web.zoom.us/j/81234567890")
        );
    }

    #[test]
    fn the_calendars_shown_in_google_calendar_are_read() {
        let body = r#"{"items": [
          {"id": "me@example.com", "summary": "me@example.com", "primary": true, "selected": true},
          {"id": "team@group", "summary": "Team", "summaryOverride": "My team", "selected": true},
          {"id": "holidays@group", "summary": "Holidays in India"},
          {"id": "hidden@group", "summary": "Old", "selected": true, "hidden": true}
        ]}"#;
        assert_eq!(
            calendars(body).expect("the sample reads"),
            [
                CalendarRef {
                    id: "me@example.com".into(),
                    name: "me@example.com".into()
                },
                CalendarRef {
                    id: "team@group".into(),
                    name: "My team".into()
                },
            ]
        );
    }

    #[test]
    fn an_empty_answer_is_no_events() {
        let page = events(r#"{"kind": "calendar#events"}"#, "Work").expect("reads");
        assert_eq!(
            page,
            Page {
                events: vec![],
                next: None
            }
        );
        assert!(events("not json", "Work").is_err());
    }
}
