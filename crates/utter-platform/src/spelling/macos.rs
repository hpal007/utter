//! `NSSpellChecker`, asked on the main thread.

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2_app_kit::NSSpellChecker;
use objc2_foundation::{NSNotFound, NSString};
use std::sync::mpsc;
use std::time::Duration;

/// How long a caller waits for the main thread's answer.
const MAIN_WAIT: Duration = Duration::from_millis(500);

pub(super) fn everyday(words: &[String]) -> Option<Vec<bool>> {
    if MainThreadMarker::new().is_some() {
        return Some(check(words));
    }
    let (sender, receiver) = mpsc::sync_channel(1);
    let words = words.to_vec();
    DispatchQueue::main().exec_async(move || {
        let _ = sender.send(check(&words));
    });
    receiver.recv_timeout(MAIN_WAIT).ok()
}

fn check(words: &[String]) -> Vec<bool> {
    let checker = NSSpellChecker::sharedSpellChecker();
    let english = NSString::from_str("en");
    words
        .iter()
        .map(|word| {
            let text = NSString::from_str(word);
            if checker.hasLearnedWord(&text) {
                return false;
            }
            // SAFETY: a null word count is allowed; the strings live through the call.
            let misspelled = unsafe {
                checker.checkSpellingOfString_startingAt_language_wrap_inSpellDocumentWithTag_wordCount(
                    &text,
                    0,
                    Some(&english),
                    false,
                    0,
                    std::ptr::null_mut(),
                )
            };
            misspelled.location == NSNotFound as usize
        })
        .collect()
}
