//! Windows key reads: no hardware read for the hold watchdog, and the OS's key state, used to
//! tell that the key hook has stopped.

use utter_core::shortcuts::binding::codes;
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

/// Always `None`: `handy-keys` consumes the hold key's key-down in its low-level hook, so
/// `GetAsyncKeyState` never shows it down and a watchdog reading it would end every hold.
pub(crate) fn modifier_is_down(_code: u16) -> Option<bool> {
    None
}

/// Whether the OS reads key `code` as down now, for the keys a hold is most often bound to:
/// the side modifiers and F5. `None` for other keys. While the hook works it swallows the hold
/// key, so the OS reading it as down means the hook has stopped.
pub(crate) fn key_reads_down(code: u16) -> Option<bool> {
    let vk = match code {
        codes::SHIFT => 0xA0,
        codes::RIGHT_SHIFT => 0xA1,
        codes::CONTROL => 0xA2,
        codes::RIGHT_CONTROL => 0xA3,
        codes::OPTION => 0xA4,
        codes::RIGHT_OPTION => 0xA5,
        codes::COMMAND => 0x5B,
        codes::RIGHT_COMMAND => 0x5C,
        codes::F5 => 0x74,
        _ => return None,
    };
    // SAFETY: GetAsyncKeyState takes any virtual-key code and touches no memory of ours.
    let state = unsafe { GetAsyncKeyState(vk) };
    Some(state.cast_unsigned() & 0x8000 != 0)
}
