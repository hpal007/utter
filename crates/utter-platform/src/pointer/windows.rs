//! The cursor and the mouse button, which Windows reads from any thread.

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetSystemMetrics, SM_SWAPBUTTON};

pub(super) fn location() -> Option<(f64, f64)> {
    let mut at = POINT::default();
    // SAFETY: `at` is a live POINT the call writes.
    unsafe { GetCursorPos(&mut at) }.ok()?;
    Some((f64::from(at.x), f64::from(at.y)))
}

pub(super) fn left_button_down() -> Option<bool> {
    // The key state is the physical button's, so with the buttons swapped the one that clicks
    // is the right.
    // SAFETY: reads one system setting and touches no memory of ours.
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    let button = if swapped { VK_RBUTTON } else { VK_LBUTTON };
    // SAFETY: GetAsyncKeyState takes any virtual-key code and touches no memory of ours.
    let state = unsafe { GetAsyncKeyState(i32::from(button.0)) };
    Some(state < 0)
}
