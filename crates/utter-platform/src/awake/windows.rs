//! `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)` on the calling thread, which
//! holds off idle sleep until the same thread sets `ES_CONTINUOUS` alone.

use windows::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};

/// Made and dropped on one thread: the state belongs to it.
pub(super) struct Held(std::marker::PhantomData<*const ()>);

pub(super) fn hold(_reason: &str) -> Option<Held> {
    // SAFETY: takes flags only.
    let before = unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
    (before.0 != 0).then(|| Held(std::marker::PhantomData))
}

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: takes flags only.
        unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
    }
}
