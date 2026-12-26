//! `NSWorkspaceWillSleepNotification` and `NSWorkspaceDidWakeNotification` on the workspace's
//! notification center. AppKit posts them on the main thread and waits for the observers before
//! the Mac sleeps.

use std::ptr::NonNull;
use std::sync::Arc;

use block2::RcBlock;
use objc2_app_kit::{
    NSWorkspace, NSWorkspaceDidWakeNotification, NSWorkspaceWillSleepNotification,
};
use objc2_foundation::NSNotification;

use super::Power;

pub(super) fn watch(on: Box<dyn Fn(Power) + Send + Sync>) {
    let on: Arc<dyn Fn(Power) + Send + Sync> = Arc::from(on);
    let center = NSWorkspace::sharedWorkspace().notificationCenter();
    // SAFETY: AppKit's own notification names, read once.
    let names = unsafe {
        [
            (NSWorkspaceWillSleepNotification, Power::Sleeping),
            (NSWorkspaceDidWakeNotification, Power::Woke),
        ]
    };
    for (name, power) in names {
        let on = Arc::clone(&on);
        let block = RcBlock::new(move |_note: NonNull<NSNotification>| on(power));
        // SAFETY: an AppKit notification name, no object and no queue (the block runs where
        // AppKit posts it), and a block that owns what it calls.
        let observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
        };
        // Kept for the app's life.
        std::mem::forget(observer);
    }
}
