//! Reads calendar events through EventKit. A new store is made for each read so a permission
//! granted since the last read is seen.

use objc2::msg_send;
use objc2::rc::Retained;
use objc2_event_kit::{
    EKEvent, EKEventStatus, EKEventStore, EKParticipant, EKParticipantStatus, EKParticipantType,
};
use objc2_foundation::{NSDate, NSString, NSURL};

use super::{Attendee, Event, address, occurrence_id};
use crate::permissions::{self, Permission, PermissionKind};

pub(super) fn events(from_ms: i64, to_ms: i64) -> Vec<Event> {
    // Without full access the store has no calendars; asking it would only return none.
    if permissions::status(PermissionKind::Calendars) != Permission::Granted {
        return Vec::new();
    }
    let from = NSDate::dateWithTimeIntervalSince1970(from_ms as f64 / 1000.0);
    let to = NSDate::dateWithTimeIntervalSince1970(to_ms as f64 / 1000.0);
    // SAFETY: the store is made and used on this thread only; the predicate comes from the
    // store's own method, as `eventsMatchingPredicate` requires, and `None` is all calendars.
    let found = unsafe {
        let store = EKEventStore::new();
        let predicate = store.predicateForEventsWithStartDate_endDate_calendars(&from, &to, None);
        store.eventsMatchingPredicate(&predicate)
    };
    found.iter().filter_map(|event| read(&event)).collect()
}

/// The event converted, or `None` for one the Meeting page does not show.
fn read(event: &EKEvent) -> Option<Event> {
    // SAFETY: plain property reads on an event the store just returned, on this thread. The
    // title and dates are asked as optional objects, which is what the getters return: the
    // bindings declare them never nil and would panic on an event without one.
    unsafe {
        if event.isAllDay() || event.status() == EKEventStatus::Canceled {
            return None;
        }
        let attendees = event.attendees().map(|a| a.to_vec()).unwrap_or_default();
        if attendees
            .iter()
            .any(|a| a.isCurrentUser() && a.participantStatus() == EKParticipantStatus::Declined)
        {
            return None;
        }
        let start: Option<Retained<NSDate>> = msg_send![event, startDate];
        let end: Option<Retained<NSDate>> = msg_send![event, endDate];
        let (start, end) = (start?, end?);
        let (start_ms, end_ms) = (ms(&start), ms(&end));
        let title: Option<Retained<NSString>> = msg_send![event, title];
        let identifier = event
            .eventIdentifier()
            .map(|id| id.to_string())
            .unwrap_or_else(|| event.calendarItemIdentifier().to_string());
        Some(Event {
            id: occurrence_id(&identifier, start_ms),
            series: identifier,
            title: title.map(|title| title.to_string()).unwrap_or_default(),
            start_ms,
            end_ms,
            attendees: attendees.iter().filter_map(|a| attendee(a)).collect(),
            url: event
                .URL()
                .and_then(|url| url.absoluteString())
                .map(|url| url.to_string()),
            location: event.location().map(|text| text.to_string()),
            notes: event.notes().map(|text| text.to_string()),
            calendar: event
                .calendar()
                .map(|calendar| calendar.title().to_string()),
        })
    }
}

/// An invited person's name and address; `None` for the person themself, a room, a resource,
/// or someone with neither.
///
/// # Safety
/// `attendee` is one the store returned, read on the thread that read it.
unsafe fn attendee(attendee: &EKParticipant) -> Option<Attendee> {
    // SAFETY: as the function's own.
    unsafe {
        if attendee.isCurrentUser()
            || matches!(
                attendee.participantType(),
                EKParticipantType::Room | EKParticipantType::Resource
            )
        {
            return None;
        }
        let name = attendee
            .name()
            .map(|name| name.to_string())
            .filter(|name| !name.trim().is_empty());
        // Asked as optional: the binding declares the URL never nil and would panic on one.
        let url: Option<Retained<NSURL>> = msg_send![attendee, URL];
        let address = url
            .and_then(|url| url.absoluteString())
            .map(|url| address(&url.to_string()).to_owned())
            .filter(|address| !address.trim().is_empty());
        (name.is_some() || address.is_some()).then_some(Attendee { name, address })
    }
}

fn ms(date: &NSDate) -> i64 {
    (date.timeIntervalSince1970() * 1000.0).round() as i64
}
