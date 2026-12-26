//! Dictation into Utter's own windows: no paste reaches them, so the words are handed to the page
//! (`src/main/typed.ts`), which puts them at its cursor and answers whether a field took them.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, EventTarget, Manager, WebviewWindow};

/// The event that hands words to a window.
const DICTATION_TEXT: &str = "dictation-text";
/// How long the page has to answer; it does so at once unless it hangs.
const ANSWER_WAIT: Duration = Duration::from_millis(500);

#[derive(Clone, Serialize)]
struct Words<'a> {
    id: &'a str,
    text: &'a str,
}

/// The dictation a page has not answered for yet.
#[derive(Debug, Default)]
pub struct Handed(Mutex<Option<(String, Sender<bool>)>>);

impl Handed {
    /// Where the answer for the dictation `id` arrives. One waited for before is given up.
    fn expect(&self, id: &str) -> Receiver<bool> {
        let (sender, answer) = mpsc::channel();
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some((id.to_owned(), sender));
        answer
    }

    /// The page's answer for `id`; one for another dictation, come too late, is dropped.
    fn answer(&self, id: &str, placed: bool) {
        let mut waiting = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, sender)) = waiting.take_if(|(expected, _)| expected == id) {
            let _ = sender.send(placed);
        }
    }
}

/// Hands `text` to `window` and waits for its answer: whether a text field took the words. A
/// page that does not answer took none. Blocking: call off the main thread.
pub fn hand(app: &AppHandle, window: &WebviewWindow, id: &str, text: &str) -> bool {
    let answer = app.state::<Handed>().expect(id);
    // Sent to that window alone: the others, hidden or behind, keep their fields as they were.
    let target = EventTarget::webview_window(window.label());
    if let Err(error) = window.emit_to(target, DICTATION_TEXT, Words { id, text }) {
        tracing::warn!(%error, "the words were not handed to Utter's window");
        return false;
    }
    answer.recv_timeout(ANSWER_WAIT).unwrap_or_else(|_| {
        tracing::warn!("Utter's window did not say whether a field took the words");
        false
    })
}

/// The page's answer to the words handed to it: whether a text field took them.
#[tauri::command]
pub fn dictation_placed(handed: tauri::State<'_, Handed>, id: &str, placed: bool) {
    handed.answer(id, placed);
}

#[cfg(test)]
mod tests {
    use super::Handed;

    /// Only the answer for the dictation waited for counts, not a late one for the one before.
    #[test]
    fn an_answer_counts_for_its_own_dictation() {
        let handed = Handed::default();
        let first = handed.expect("a");
        let second = handed.expect("b");
        handed.answer("a", true);
        assert!(first.try_recv().is_err());
        assert!(second.try_recv().is_err());
        handed.answer("b", false);
        assert_eq!(second.try_recv(), Ok(false));
    }
}
