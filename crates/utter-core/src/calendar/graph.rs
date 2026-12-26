//! Microsoft Graph answers (Outlook, Microsoft 365 and Outlook.com) read into [`Event`]s:
//! `GET /me/calendars` for the calendars, and each one's `calendarView`, which lists every
//! occurrence of a repeating event on its own. Asked with `Prefer: outlook.timezone="UTC"`, so
//! each `dateTime` is in UTC, and `outlook.body-content-type="text"`, so the notes are plain.
//! Fields: <https://learn.microsoft.com/en-us/graph/api/resources/event>.

use serde::Deserialize;

pub use super::google::CalendarRef;
use super::{Attendee, Event, occurrence_id, parse_time_ms};

/// The start of every Outlook event's identifier, so it never meets a Google one.
const ID_PREFIX: &str = "outlook:";

/// The fields `calendarView` is asked for (`$select`).
pub const EVENT_FIELDS: &str = "id,seriesMasterId,subject,start,end,isAllDay,isCancelled,\
isOrganizer,responseStatus,attendees,organizer,onlineMeeting,location,body";

/// One page of a Graph list: its items and the address of the next page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    pub items: Vec<T>,
    /// `@odata.nextLink`, the whole address of the next page; `None` on the last.
    pub next: Option<String>,
}

#[derive(Deserialize)]
struct List<T> {
    #[serde(default = "Vec::new")]
    value: Vec<T>,
    #[serde(rename = "@odata.nextLink")]
    next_link: Option<String>,
}

#[derive(Deserialize)]
struct ListedCalendar {
    id: String,
    name: Option<String>,
}

/// The calendars on one page of a `GET /me/calendars` answer.
pub fn calendars(body: &str) -> Result<Page<CalendarRef>, serde_json::Error> {
    let list: List<ListedCalendar> = serde_json::from_str(body)?;
    Ok(Page {
        items: list
            .value
            .into_iter()
            .map(|calendar| CalendarRef {
                name: calendar.name.unwrap_or_else(|| "Calendar".to_owned()),
                id: calendar.id,
            })
            .collect(),
        next: list.next_link,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphEvent {
    id: String,
    series_master_id: Option<String>,
    subject: Option<String>,
    start: Option<When>,
    end: Option<When>,
    #[serde(default)]
    is_all_day: bool,
    #[serde(default)]
    is_cancelled: bool,
    #[serde(default)]
    is_organizer: bool,
    response_status: Option<ResponseStatus>,
    #[serde(default)]
    attendees: Vec<GraphAttendee>,
    organizer: Option<Recipient>,
    online_meeting: Option<OnlineMeeting>,
    location: Option<Location>,
    body: Option<Body>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct When {
    date_time: Option<String>,
    time_zone: Option<String>,
}

#[derive(Deserialize)]
struct ResponseStatus {
    response: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphAttendee {
    #[serde(rename = "type")]
    kind: Option<String>,
    email_address: Option<EmailAddress>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Recipient {
    email_address: Option<EmailAddress>,
}

#[derive(Deserialize)]
struct EmailAddress {
    name: Option<String>,
    address: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OnlineMeeting {
    join_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Location {
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct Body {
    content: Option<String>,
}

/// The events on one page of a `calendarView` answer for the calendar named `calendar`, without
/// all-day, cancelled or declined ones. `me` is the signed-in address, left out of the people
/// invited; Graph marks no attendee as the person themself.
pub fn events(
    body: &str,
    calendar: &str,
    me: Option<&str>,
) -> Result<Page<Event>, serde_json::Error> {
    let list: List<GraphEvent> = serde_json::from_str(body)?;
    Ok(Page {
        items: list
            .value
            .into_iter()
            .filter_map(|event| read(event, calendar, me))
            .collect(),
        next: list.next_link,
    })
}

fn read(event: GraphEvent, calendar: &str, me: Option<&str>) -> Option<Event> {
    let declined = event
        .response_status
        .as_ref()
        .and_then(|status| status.response.as_deref())
        == Some("declined");
    if event.is_all_day || event.is_cancelled || declined {
        return None;
    }
    let start_ms = utc_ms(event.start?)?;
    let end_ms = utc_ms(event.end?)?;
    let series = format!(
        "{ID_PREFIX}{}",
        event.series_master_id.as_deref().unwrap_or(&event.id)
    );
    let is_me = |address: &Option<String>| {
        me.zip(address.as_deref())
            .is_some_and(|(me, address)| me.eq_ignore_ascii_case(address))
    };
    let person = |email: EmailAddress| {
        let name = email.name.filter(|name| !name.trim().is_empty());
        let address = email.address.filter(|address| !address.trim().is_empty());
        (name.is_some() || address.is_some()).then_some(Attendee { name, address })
    };
    let mut attendees: Vec<Attendee> = event
        .attendees
        .into_iter()
        .filter(|a| a.kind.as_deref() != Some("resource"))
        .filter_map(|a| person(a.email_address?))
        .filter(|a| !is_me(&a.address))
        .collect();
    // Graph lists the organizer apart from those invited; someone else's meeting has them too.
    if !event.is_organizer
        && let Some(organizer) = event
            .organizer
            .and_then(|o| person(o.email_address?))
            .filter(|o| !is_me(&o.address))
    {
        let listed = attendees.iter().any(|a| {
            a.address.is_some()
                && a.address.as_deref().map(str::to_lowercase)
                    == organizer.address.as_deref().map(str::to_lowercase)
        });
        if !listed {
            attendees.insert(0, organizer);
        }
    }
    Some(Event {
        id: occurrence_id(&series, start_ms),
        series,
        title: event.subject.unwrap_or_default(),
        start_ms,
        end_ms,
        attendees,
        url: event.online_meeting.and_then(|meeting| meeting.join_url),
        location: event
            .location
            .and_then(|location| location.display_name)
            .filter(|text| !text.trim().is_empty()),
        notes: event
            .body
            .and_then(|body| body.content)
            .filter(|text| !text.trim().is_empty()),
        calendar: Some(calendar.to_owned()),
    })
}

/// A `dateTimeTimeZone` in UTC as Unix milliseconds; `None` in any other zone, which a request
/// asked in UTC never gets.
fn utc_ms(when: When) -> Option<i64> {
    let zone = when.time_zone.as_deref().unwrap_or("UTC");
    if !zone.eq_ignore_ascii_case("UTC") {
        return None;
    }
    parse_time_ms(when.date_time.as_deref()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: &str = r#"{
      "@odata.context": "https://graph.microsoft.com/v1.0/$metadata#users('me')/calendars('AAMk')/calendarView",
      "@odata.nextLink": "https://graph.microsoft.com/v1.0/me/calendars/AAMk/calendarView?$skip=100",
      "value": [
        {
          "id": "AAMkOcc1",
          "seriesMasterId": "AAMkSeries",
          "subject": "Sprint planning",
          "start": {"dateTime": "2026-12-22T04:30:00.0000000", "timeZone": "UTC"},
          "end": {"dateTime": "2026-12-22T05:30:00.0000000", "timeZone": "UTC"},
          "isAllDay": false, "isCancelled": false, "isOrganizer": false,
          "responseStatus": {"response": "accepted", "time": "2026-12-20T10:00:00Z"},
          "organizer": {"emailAddress": {"name": "Asha Rao", "address": "asha@contoso.com"}},
          "attendees": [
            {"type": "required", "status": {"response": "accepted"}, "emailAddress": {"name": "Me", "address": "ME@contoso.com"}},
            {"type": "optional", "emailAddress": {"name": "Dev Patel", "address": "dev@contoso.com"}},
            {"type": "resource", "emailAddress": {"name": "Board room", "address": "board@contoso.com"}}
          ],
          "onlineMeeting": {"joinUrl": "https://teams.microsoft.com/l/meetup-join/19%3ameeting_x"},
          "location": {"displayName": "Microsoft Teams Meeting"},
          "body": {"contentType": "text", "content": "Plan the sprint."}
        },
        {
          "id": "AAMkMine", "subject": "1:1", "isOrganizer": true,
          "start": {"dateTime": "2026-12-22T08:00:00.0000000", "timeZone": "UTC"},
          "end": {"dateTime": "2026-12-22T08:30:00.0000000", "timeZone": "UTC"},
          "responseStatus": {"response": "organizer"},
          "organizer": {"emailAddress": {"name": "Me", "address": "me@contoso.com"}},
          "attendees": [{"type": "required", "emailAddress": {"name": "Dev Patel", "address": "dev@contoso.com"}}],
          "onlineMeeting": null, "location": {"displayName": ""}, "body": {"content": ""}
        },
        {"id": "allday", "isAllDay": true, "subject": "Holiday",
         "start": {"dateTime": "2026-12-25T00:00:00.0000000", "timeZone": "UTC"}, "end": {"dateTime": "2026-12-26T00:00:00.0000000", "timeZone": "UTC"}},
        {"id": "off", "isCancelled": true, "subject": "Cancelled",
         "start": {"dateTime": "2026-12-22T09:00:00.0000000", "timeZone": "UTC"}, "end": {"dateTime": "2026-12-22T10:00:00.0000000", "timeZone": "UTC"}},
        {"id": "no", "subject": "Declined", "responseStatus": {"response": "declined"},
         "start": {"dateTime": "2026-12-22T11:00:00.0000000", "timeZone": "UTC"}, "end": {"dateTime": "2026-12-22T12:00:00.0000000", "timeZone": "UTC"}}
      ]
    }"#;

    #[test]
    fn meetings_come_with_their_people_and_teams_link() {
        let page = events(VIEW, "Calendar", Some("me@contoso.com")).expect("the sample reads");
        assert!(
            page.next
                .as_deref()
                .is_some_and(|n| n.contains("$skip=100"))
        );
        let titles: Vec<&str> = page.items.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, ["Sprint planning", "1:1"]);
        let planning = &page.items[0];
        let start = parse_time_ms("2026-12-22T04:30:00Z").expect("a time");
        assert_eq!(
            (planning.start_ms, planning.end_ms),
            (start, start + 3_600_000)
        );
        assert_eq!(planning.series, "outlook:AAMkSeries");
        assert_eq!(planning.id, format!("outlook:AAMkSeries@{start}"));
        let people: Vec<Option<&str>> = planning.attendees.iter().map(|a| a.shown()).collect();
        assert_eq!(people, [Some("Asha Rao"), Some("Dev Patel")]);
        assert_eq!(
            planning.url.as_deref(),
            Some("https://teams.microsoft.com/l/meetup-join/19%3ameeting_x")
        );
        assert_eq!(
            planning.location.as_deref(),
            Some("Microsoft Teams Meeting")
        );
        assert_eq!(planning.notes.as_deref(), Some("Plan the sprint."));
        assert_eq!(planning.calendar.as_deref(), Some("Calendar"));
        let mine = &page.items[1];
        assert_eq!(mine.series, "outlook:AAMkMine");
        assert_eq!(mine.attendees.len(), 1);
        assert_eq!(
            (mine.url.clone(), mine.location.clone(), mine.notes.clone()),
            (None, None, None)
        );
    }

    #[test]
    fn a_time_in_another_zone_is_not_read() {
        let body = r#"{"value": [{"id": "x", "subject": "Odd",
          "start": {"dateTime": "2026-12-22T10:00:00", "timeZone": "India Standard Time"},
          "end": {"dateTime": "2026-12-22T11:00:00", "timeZone": "India Standard Time"}}]}"#;
        assert!(
            events(body, "Calendar", None)
                .expect("reads")
                .items
                .is_empty()
        );
    }

    #[test]
    fn the_calendars_are_listed_by_name() {
        let body = r#"{"value": [{"id": "AAMk1", "name": "Calendar"}, {"id": "AAMk2", "name": "Birthdays"}]}"#;
        let page = calendars(body).expect("reads");
        let names: Vec<&str> = page.items.iter().map(|c| c.name.as_str()).collect();
        assert_eq!((names, page.next), (vec!["Calendar", "Birthdays"], None));
    }
}
