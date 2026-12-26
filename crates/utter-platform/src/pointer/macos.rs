//! CoreGraphics' pointer lookups, which are safe off the main thread.

use objc2_core_graphics::{CGEvent, CGEventSource, CGEventSourceStateID, CGMouseButton};

pub(super) fn location() -> Option<(f64, f64)> {
    // An event made with no source carries the pointer's current place.
    let event = CGEvent::new(None)?;
    let at = CGEvent::location(Some(&event));
    Some((at.x, at.y))
}

pub(super) fn left_button_down() -> Option<bool> {
    Some(CGEventSource::button_state(
        CGEventSourceStateID::CombinedSessionState,
        CGMouseButton::Left,
    ))
}
