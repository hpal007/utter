//! macOS hardware read of the modifier keys: `CGEventSourceFlagsState` of the HID system state.

use objc2_core_graphics::{CGEventFlags, CGEventSource, CGEventSourceStateID};
use utter_core::shortcuts::binding::codes;

/// Whether either side of the modifier key `code` is down. `None` for Fn, whose flag the
/// hardware does not always report, and for non-modifier keys.
pub(crate) fn modifier_is_down(code: u16) -> Option<bool> {
    let flag = match code {
        codes::COMMAND | codes::RIGHT_COMMAND => CGEventFlags::MaskCommand,
        codes::SHIFT | codes::RIGHT_SHIFT => CGEventFlags::MaskShift,
        codes::OPTION | codes::RIGHT_OPTION => CGEventFlags::MaskAlternate,
        codes::CONTROL | codes::RIGHT_CONTROL => CGEventFlags::MaskControl,
        _ => return None,
    };
    Some(CGEventSource::flags_state(CGEventSourceStateID::HIDSystemState).contains(flag))
}
