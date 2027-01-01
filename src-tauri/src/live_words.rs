//! The words shown in the circle while an English dictation is spoken (speech.md, "TinyASR-Utter").
//! They are only shown: what is typed is read apart from them (`read_ahead`). Their own thread asks the
//! model for them, so neither the recording nor the key waits for more than the stretch being heard.

use crate::circle::{self, CircleWords};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tauri::AppHandle;
use utter_engines::asr::{Hotwords, Recognizer};

/// The audio heard at once: at least a tenth of a second, and at most about a third however far behind
/// the model is, since the whole read waits for it at key up.
const LEAST: usize = 1_600;
const MOST: usize = 5_120;
/// The newest words sent to the page, more than the pill has room for.
const SENT: usize = 40;

/// The live words of one dictation. Dropped, it stops, once the stretch being heard is done.
pub struct LiveWords {
    audio: Sender<Vec<f32>>,
    over: Arc<AtomicBool>,
    allowed: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl LiveWords {
    /// Starts listening in `language` for `hotwords`; a model that gives no words while it listens
    /// shows none. They wait for [`Self::allow`].
    pub fn start(
        app: AppHandle,
        recognizer: Arc<Recognizer>,
        language: String,
        hotwords: Hotwords,
    ) -> Option<Self> {
        let (audio, heard) = mpsc::channel();
        let over = Arc::new(AtomicBool::new(false));
        let allowed = Arc::new(AtomicBool::new(false));
        let (is_over, is_allowed) = (Arc::clone(&over), Arc::clone(&allowed));
        let thread = std::thread::Builder::new()
            .name("utter-live-words".into())
            .spawn(move || {
                let run = Run {
                    heard,
                    over: is_over,
                    allowed: is_allowed,
                };
                let show = |words| circle::words(&app, &words);
                if let Err(error) = run.listen(&recognizer, &language, &hotwords, show) {
                    tracing::warn!(error, "no more words while speaking");
                }
            })
            .map_err(|error| tracing::warn!(%error, "no thread for the words while speaking"))
            .ok()?;
        Some(Self {
            audio,
            over,
            allowed,
            thread: Some(thread),
        })
    }

    /// The next samples from the microphone.
    pub fn hear(&self, samples: &[f32]) {
        // Refused once the thread has ended: there are no more words to show.
        let _ = self.audio.send(samples.to_vec());
    }

    /// Lets the words show: the field is not a password field.
    pub fn allow(&self) {
        self.allowed.store(true, Ordering::Relaxed);
    }

    /// The key was let go: no more words, so the read of what was said does not wait for them.
    pub fn stop(&self) {
        self.over.store(true, Ordering::Release);
        // Wakes a thread that waits for audio.
        let _ = self.audio.send(Vec::new());
    }
}

impl Drop for LiveWords {
    fn drop(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Run {
    heard: Receiver<Vec<f32>>,
    over: Arc<AtomicBool>,
    allowed: Arc<AtomicBool>,
}

impl Run {
    fn listen(
        &self,
        recognizer: &Recognizer,
        language: &str,
        hotwords: &Hotwords,
        show: impl Fn(CircleWords),
    ) -> Result<(), String> {
        let Some(live) = recognizer.live_words(language, hotwords)? else {
            return Ok(());
        };
        let started = Instant::now();
        let (mut waiting, mut text, mut shown) = (Vec::new(), String::new(), String::new());
        let (mut first, mut slowest, mut updates) = (None, Duration::ZERO, 0_u32);
        while !self.over.load(Ordering::Acquire) {
            if waiting.len() < LEAST {
                let Ok(samples) = self.heard.recv() else {
                    break;
                };
                waiting.extend(samples);
            }
            waiting.extend(self.heard.try_iter().flatten());
            if waiting.len() < LEAST {
                continue;
            }
            let stretch: Vec<f32> = waiting.drain(..waiting.len().min(MOST)).collect();
            let asked = Instant::now();
            text = live.hear(&stretch)?;
            slowest = slowest.max(asked.elapsed());
            if text != shown && self.allowed.load(Ordering::Relaxed) {
                show(newest(&text));
                shown.clone_from(&text);
                first = first.or_else(|| Some(started.elapsed()));
                updates += 1;
            }
        }
        // How it kept up, never what was said.
        tracing::info!(
            words = text.split_whitespace().count(),
            updates,
            first_s = first.map(|after: Duration| after.as_secs_f64()),
            slowest_ms = slowest.as_millis() as u64,
            behind_s = waiting.len() as f64 / f64::from(utter_platform::audio::SAMPLE_RATE),
            "words while speaking"
        );
        Ok(())
    }
}

/// The last [`SENT`] words of `text`, and how many come before them.
fn newest(text: &str) -> CircleWords {
    let words: Vec<&str> = text.split_whitespace().collect();
    let first = words.len().saturating_sub(SENT);
    CircleWords {
        first: u32::try_from(first).unwrap_or(u32::MAX),
        words: words[first..].iter().map(|&word| word.to_owned()).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_newest_words_are_sent_with_their_place() {
        let short = newest("Can you move");
        assert_eq!((short.first, short.words.len()), (0, 3));
        let long: Vec<String> = (0..100).map(|n| n.to_string()).collect();
        let sent = newest(&long.join(" "));
        assert_eq!((sent.first, sent.words.len()), (60, SENT));
        assert_eq!(sent.words[0], "60");
        assert!(newest("").words.is_empty());
    }
}
