//! `NSProcessInfo beginActivityWithOptions:reason:` with `NSActivityUserInitiated`, which holds
//! off idle system sleep and App Nap, ended by `endActivity:`.

use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

pub(super) struct Held(Retained<ProtocolObject<dyn NSObjectProtocol>>);

pub(super) fn hold(reason: &str) -> Option<Held> {
    let activity = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
        NSActivityOptions::UserInitiated,
        &NSString::from_str(reason),
    );
    Some(Held(activity))
}

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: the activity is the one `beginActivityWithOptions:reason:` returned, ended once.
        unsafe { NSProcessInfo::processInfo().endActivity(&self.0) };
    }
}
