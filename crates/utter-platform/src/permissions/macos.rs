//! Microphone through AVFoundation, Accessibility through the AX trust check, Calendars through
//! EventKit.

use std::ffi::c_void;
use std::process::Command;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use objc2_event_kit::{EKAuthorizationStatus, EKEntityType, EKEventStore};
use objc2_foundation::{NSDictionary, NSError, NSNumber, NSString};

use super::{Permission, PermissionKind};

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
    /// A `CFStringRef`, toll-free bridged to `NSString`.
    static kAXTrustedCheckOptionPrompt: Option<&'static NSString>;
}

const MICROPHONE_PANE: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone";
const ACCESSIBILITY_PANE: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
const CALENDARS_PANE: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Calendars";

pub(super) fn status(kind: PermissionKind) -> Permission {
    match kind {
        PermissionKind::Microphone => microphone_status(),
        PermissionKind::Accessibility => {
            if accessibility_trusted() {
                Permission::Granted
            } else {
                // AX has no "not asked yet": untrusted reads as denied until granted.
                Permission::Denied
            }
        }
        PermissionKind::Calendars => calendars_status(),
    }
}

pub(super) fn request(kind: PermissionKind) {
    match kind {
        PermissionKind::Microphone => request_microphone(),
        PermissionKind::Accessibility => prompt_accessibility(),
        PermissionKind::Calendars => request_calendars(),
    }
}

pub(super) fn open_settings(kind: PermissionKind) {
    let pane = match kind {
        PermissionKind::Microphone => MICROPHONE_PANE,
        PermissionKind::Accessibility => ACCESSIBILITY_PANE,
        PermissionKind::Calendars => CALENDARS_PANE,
    };
    if let Err(error) = Command::new("/usr/bin/open").arg(pane).status() {
        tracing::warn!(%error, "could not open System Settings");
    }
}

pub(super) fn accessibility_trusted() -> bool {
    // SAFETY: `AXIsProcessTrusted` takes no arguments and only reads this process's TCC state.
    unsafe { AXIsProcessTrusted() }
}

/// The raw AVFoundation status, keeping "not asked" apart from "denied" (os-integration.md,
/// pitfall 21).
fn microphone_status() -> Permission {
    let Some(audio) = audio_media_type() else {
        return Permission::NotDetermined;
    };
    // SAFETY: `audio` is AVFoundation's own `AVMediaTypeAudio`, one of the two media types
    // the method accepts without throwing.
    let raw = unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) };
    map_microphone_status(raw)
}

fn map_microphone_status(raw: AVAuthorizationStatus) -> Permission {
    match raw {
        AVAuthorizationStatus::Authorized => Permission::Granted,
        AVAuthorizationStatus::NotDetermined => Permission::NotDetermined,
        // Restricted (device management or parental controls) cannot be granted by the person.
        _ => Permission::Denied,
    }
}

/// Asks once while not determined; macOS shows nothing once the person has answered.
fn request_microphone() {
    let Some(audio) = audio_media_type() else {
        return;
    };
    // The answer is read back through `status`; the handler only logs it.
    let handler = RcBlock::new(|granted: Bool| {
        tracing::info!(granted = granted.as_bool(), "microphone prompt answered");
    });
    // SAFETY: `audio` is `AVMediaTypeAudio`; the block is retained by AVFoundation for as long
    // as it needs it and is safe to call from the arbitrary queue it is called on.
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &handler) };
}

fn audio_media_type() -> Option<&'static NSString> {
    // SAFETY: an immutable framework constant, set before `main` runs.
    unsafe { AVMediaTypeAudio }
}

/// EventKit's status for events, read without asking.
fn calendars_status() -> Permission {
    // SAFETY: a class method that only reads this process's TCC state.
    let raw = unsafe { EKEventStore::authorizationStatusForEntityType(EKEntityType::Event) };
    map_calendars_status(raw)
}

fn map_calendars_status(raw: EKAuthorizationStatus) -> Permission {
    match raw {
        EKAuthorizationStatus::FullAccess => Permission::Granted,
        EKAuthorizationStatus::NotDetermined => Permission::NotDetermined,
        // Write-only access cannot read an event; restricted cannot be granted by the person.
        _ => Permission::Denied,
    }
}

/// Asks for full access to events once while not determined (macOS 14 and later; the app needs
/// 14.2); macOS shows nothing once the person has answered.
fn request_calendars() {
    // SAFETY: a plain allocation and init of the store.
    let store = unsafe { EKEventStore::new() };
    // The block holds the store, so it lives until the prompt is answered.
    let held = store.clone();
    let handler = RcBlock::new(move |granted: Bool, _error: *mut NSError| {
        let _ = &held;
        tracing::info!(granted = granted.as_bool(), "calendars prompt answered");
    });
    // SAFETY: the block is valid for the call, and EventKit copies it for as long as it needs
    // it; it is safe to call from the arbitrary queue EventKit calls it on.
    unsafe { store.requestFullAccessToEventsWithCompletion(RcBlock::as_ptr(&handler)) };
}

/// Shows the system's Accessibility prompt; it is asynchronous and does not change the result
/// of this call.
fn prompt_accessibility() {
    // SAFETY: an immutable framework constant, set before `main` runs.
    let Some(key) = (unsafe { kAXTrustedCheckOptionPrompt }) else {
        return;
    };
    let yes = NSNumber::numberWithBool(true);
    let options: Retained<NSDictionary<NSString, NSNumber>> =
        NSDictionary::from_slices(&[key], &[&*yes]);
    let options_ptr: *const NSDictionary<NSString, NSNumber> = &*options;
    // SAFETY: `NSDictionary` is toll-free bridged to `CFDictionaryRef`; `options` outlives the
    // call, and the function does not keep the pointer.
    let _ = unsafe { AXIsProcessTrustedWithOptions(options_ptr.cast()) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn not_determined_and_denied_stay_apart() {
        assert_eq!(
            map_microphone_status(AVAuthorizationStatus::NotDetermined),
            Permission::NotDetermined
        );
        assert_eq!(
            map_microphone_status(AVAuthorizationStatus::Denied),
            Permission::Denied
        );
        assert_eq!(
            map_microphone_status(AVAuthorizationStatus::Restricted),
            Permission::Denied
        );
        assert_eq!(
            map_microphone_status(AVAuthorizationStatus::Authorized),
            Permission::Granted
        );
    }

    #[test]
    fn only_full_calendar_access_reads_events() {
        assert_eq!(
            map_calendars_status(EKAuthorizationStatus::FullAccess),
            Permission::Granted
        );
        assert_eq!(
            map_calendars_status(EKAuthorizationStatus::NotDetermined),
            Permission::NotDetermined
        );
        assert_eq!(
            map_calendars_status(EKAuthorizationStatus::WriteOnly),
            Permission::Denied
        );
        assert_eq!(
            map_calendars_status(EKAuthorizationStatus::Denied),
            Permission::Denied
        );
    }

    #[test]
    fn status_reads_without_prompting() {
        // Reading never prompts; the value depends on this machine's grants.
        let _ = status(PermissionKind::Microphone);
        let _ = status(PermissionKind::Accessibility);
        let _ = status(PermissionKind::Calendars);
    }
}
