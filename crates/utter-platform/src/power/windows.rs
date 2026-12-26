//! `PowerRegisterSuspendResumeNotification` with a callback, which needs no window: Windows calls
//! it with `PBT_APMSUSPEND` before a sleep, waiting up to about two seconds, and with
//! `PBT_APMRESUMEAUTOMATIC` after any wake.

use std::ffi::c_void;

use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, PowerRegisterSuspendResumeNotification,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND,
};

use super::Power;

type On = Box<dyn Fn(Power) + Send + Sync>;

pub(super) fn watch(on: On) {
    // Kept for the app's life, as the registration is: the callback reads it.
    let on: &'static On = Box::leak(Box::new(on));
    let parameters: &'static mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS =
        Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(changed),
            Context: std::ptr::from_ref(on).cast_mut().cast(),
        }));
    let mut registration: *mut c_void = std::ptr::null_mut();
    // SAFETY: with `DEVICE_NOTIFY_CALLBACK` the recipient is the parameters, which live for the
    // app's life; the registration is never undone.
    let result = unsafe {
        PowerRegisterSuspendResumeNotification(
            DEVICE_NOTIFY_CALLBACK,
            HANDLE(std::ptr::from_mut(parameters).cast()),
            &raw mut registration,
        )
    };
    if result != ERROR_SUCCESS {
        tracing::warn!(code = result.0, "sleep and wake are not watched");
    }
}

/// Windows' callback: `context` is the leaked `On`.
unsafe extern "system" fn changed(
    context: *const c_void,
    kind: u32,
    _setting: *const c_void,
) -> u32 {
    let power = match kind {
        PBT_APMSUSPEND => Power::Sleeping,
        PBT_APMRESUMEAUTOMATIC => Power::Woke,
        _ => return 0,
    };
    // SAFETY: `context` is the `On` leaked in `watch`, never freed.
    let on = unsafe { &*context.cast::<On>() };
    on(power);
    0
}
