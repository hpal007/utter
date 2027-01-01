//! Reads a dictation in stretches while it is spoken, for a model that otherwise reads the whole
//! recording once the key comes up (speech.md, "TinyASR-Utter"). Its own thread reads, so neither the
//! microphone nor the key waits; [`utter_core::dictation::read_ahead`] says when, and joins the reads.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;
use utter_core::dictation::read_ahead::{self, Plan, Span};
use utter_engines::asr::{Hotwords, Recognizer};

enum Ask {
    Hear(Vec<f32>),
    Read(Span),
}

/// One dictation's reads. Dropped, it stops, once the stretch being read is done.
pub struct ReadAhead {
    plan: Plan,
    asks: Sender<Ask>,
    /// All the words up to the end of each stretch read; `Err` with why when a read failed, after
    /// which no more come.
    texts: Receiver<Result<String, String>>,
    /// The newest of them.
    text: Option<String>,
    /// Reads asked for and not yet answered with words; never none again once one failed.
    unread: usize,
}

impl ReadAhead {
    /// Starts reading in `language` for `hotwords`; `None` from a model that does not read ahead.
    pub fn start(
        recognizer: Arc<Recognizer>,
        language: String,
        hotwords: Hotwords,
    ) -> Option<Self> {
        if !recognizer.reads_ahead() {
            return None;
        }
        Self::with(move |samples| {
            let heard = recognizer.read_stretch(samples, &language, &hotwords);
            heard.failed.map_or(Ok(heard.text), Err)
        })
    }

    fn with(read: impl Fn(&[f32]) -> Result<String, String> + Send + 'static) -> Option<Self> {
        let (asks, asked) = mpsc::channel();
        let (sent, texts) = mpsc::channel();
        std::thread::Builder::new()
            .name("utter-read-ahead".into())
            .spawn(move || run(&asked, &sent, read))
            .map_err(|error| tracing::warn!(%error, "no thread to read ahead"))
            .ok()?;
        Some(Self {
            plan: Plan::default(),
            asks,
            texts,
            text: None,
            unread: 0,
        })
    }

    /// The next samples from the microphone, at RMS `level`.
    pub fn hear(&mut self, samples: &[f32], level: f32) {
        self.ask(Ask::Hear(samples.to_vec()));
        if let Some(span) = self.plan.hear(samples.len(), level) {
            self.ask(Ask::Read(span));
        }
    }

    /// The key was let go.
    pub fn release(&mut self) {
        if let Some(span) = self.plan.release() {
            self.ask(Ask::Read(span));
        }
    }

    /// All the words so far, when a stretch was read since this was last asked.
    pub fn newest(&mut self) -> Option<&str> {
        let mut more = false;
        while let Ok(Ok(text)) = self.texts.try_recv() {
            self.text = Some(text);
            self.unread -= 1;
            more = true;
        }
        self.text.as_deref().filter(|_| more)
    }

    /// The words of the whole dictation, once what is left of it is read; `None` when a read
    /// failed, so it is read whole as any other.
    pub fn finish(mut self) -> Option<String> {
        if let Some(span) = self.plan.finish() {
            self.ask(Ask::Read(span));
        }
        while self.unread > 0 {
            // An error also when the thread has ended, after a failed read.
            self.text = Some(self.texts.recv().ok()?.ok()?);
            self.unread -= 1;
        }
        self.text
    }

    fn ask(&mut self, ask: Ask) {
        if matches!(ask, Ask::Read(_)) {
            self.unread += 1;
        }
        // Refused once a read has failed: `finish` then gives none.
        let _ = self.asks.send(ask);
    }
}

/// The part of `span` that was read before, up to `read_to`.
fn shared(span: Span, read_to: usize) -> f64 {
    read_to.saturating_sub(span.from) as f64 / (span.to - span.from).max(1) as f64
}

/// Keeps the audio and reads each stretch asked for, until a read fails or nothing more is asked.
fn run(
    asked: &Receiver<Ask>,
    texts: &Sender<Result<String, String>>,
    read: impl Fn(&[f32]) -> Result<String, String>,
) {
    let (mut audio, mut text) = (Vec::new(), String::new());
    // Where the last stretch read ends.
    let mut read_to = 0;
    for ask in asked {
        let span = match ask {
            Ask::Hear(samples) => {
                audio.extend(samples);
                continue;
            }
            Ask::Read(span) => span,
        };
        let asked_at = Instant::now();
        let mut whole = span.from == 0;
        let mut done = read(&audio[span.from..span.to]);
        if !whole && let Ok(stretch) = &done {
            done = match read_ahead::join(&text, stretch, shared(span, read_to)) {
                Some(joined) => Ok(joined),
                None => {
                    whole = true;
                    read(&audio[..span.to])
                }
            };
        }
        tracing::debug!(
            from = span.from,
            to = span.to,
            whole,
            ms = asked_at.elapsed().as_millis() as u64,
            "read ahead"
        );
        if let Ok(words) = &done {
            text.clone_from(words);
            read_to = span.to;
        }
        let failed = done.is_err();
        if texts.send(done).is_err() || failed {
            return;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::clean_ahead::CleanAhead;
    use crate::cleanup::{Cleanup, Extras};
    use crate::settings::SettingsStore;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    use utter_core::dictation::{dictation_pieces, written_forms};
    use utter_engines::{asr, models};

    const CHUNK: usize = 320;
    const RATE: f64 = 16_000.0;

    fn hear(reading: &mut ReadAhead, seconds: f64, level: f32) {
        for _ in 0..(seconds * RATE) as usize / CHUNK {
            reading.hear(&[level; CHUNK], level);
        }
    }

    /// Reads as many words as there are seconds.
    fn seconds_as_words(samples: &[f32]) -> Result<String, String> {
        let words = (1..=samples.len() / RATE as usize).map(|n| format!("w{n}"));
        Ok(words.collect::<Vec<_>>().join(" "))
    }

    #[test]
    fn the_last_read_gives_all_the_words() {
        let mut reading = ReadAhead::with(seconds_as_words).unwrap();
        hear(&mut reading, 5.0, 0.2);
        hear(&mut reading, 0.5, 0.0);
        hear(&mut reading, 2.0, 0.2);
        reading.release();
        assert_eq!(reading.finish().as_deref(), Some("w1 w2 w3 w4 w5 w6 w7"));
    }

    /// A read that failed while speaking never leaves the words before it as the whole.
    #[test]
    fn a_failed_read_gives_no_words_even_once_others_were_taken() {
        let mut reading = ReadAhead::with(|samples| match samples.len() {
            0..100_000 => Ok("the first words".into()),
            _ => Err("stopped".into()),
        })
        .unwrap();
        hear(&mut reading, 5.0, 0.2);
        hear(&mut reading, 0.5, 0.0);
        while reading.newest().is_none() {
            std::thread::yield_now();
        }
        hear(&mut reading, 5.0, 0.2);
        hear(&mut reading, 0.5, 0.0);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(reading.newest(), None);
        assert_eq!(reading.finish(), None);
    }

    /// How many words differ, without case or punctuation.
    fn differing(a: &str, b: &str) -> usize {
        let words = |text: &str| -> Vec<String> {
            let plain = |w: &str| w.to_lowercase().replace(|c: char| !c.is_alphanumeric(), "");
            text.split_whitespace().map(plain).collect()
        };
        let (a, b) = (words(a), words(b));
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, x) in a.iter().enumerate() {
            let mut before = std::mem::replace(&mut row[0], i + 1);
            for (j, y) in b.iter().enumerate() {
                let changed = before + usize::from(x != y);
                before = row[j + 1];
                row[j + 1] = changed.min(before + 1).min(row[j] + 1);
            }
        }
        row[b.len()]
    }

    /// Plays `samples` at their own speed, telling `hear` when the key comes up, 0.12 s before the
    /// end as the release tail has it; when that was.
    fn play(samples: &[f32], mut hear: impl FnMut(&[f32], bool)) -> Instant {
        let started = Instant::now();
        let up = samples.len().saturating_sub(1_920) / CHUNK;
        let mut released = started;
        for (n, chunk) in samples.chunks(CHUNK).enumerate() {
            if n == up {
                released = Instant::now();
            }
            let due = Duration::from_secs_f64(((n + 1) * CHUNK) as f64 / RATE);
            hear(chunk, n == up);
            std::thread::sleep(due.saturating_sub(started.elapsed()));
        }
        released
    }

    /// The circle's words, which share the model, without a circle.
    struct LiveTwin {
        audio: mpsc::Sender<Vec<f32>>,
        over: Arc<AtomicBool>,
        thread: std::thread::JoinHandle<()>,
    }

    impl LiveTwin {
        fn start(recognizer: &Arc<Recognizer>, language: &str) -> Self {
            let (audio, heard) = mpsc::channel::<Vec<f32>>();
            let over = Arc::new(AtomicBool::new(false));
            let (is_over, recognizer) = (Arc::clone(&over), Arc::clone(recognizer));
            let language = language.to_owned();
            let thread = std::thread::spawn(move || {
                let Some(live) = recognizer
                    .live_words(&language, &Hotwords::default())
                    .unwrap()
                else {
                    return;
                };
                let mut waiting = Vec::new();
                while !is_over.load(Ordering::Acquire) {
                    let Ok(samples) = heard.recv() else { return };
                    waiting.extend(samples);
                    waiting.extend(heard.try_iter().flatten());
                    while waiting.len() >= 1_600 && !is_over.load(Ordering::Acquire) {
                        let most = waiting.len().min(5_120);
                        live.hear(&waiting.drain(..most).collect::<Vec<_>>())
                            .unwrap();
                    }
                }
            });
            Self {
                audio,
                over,
                thread,
            }
        }

        fn hear(&self, samples: &[f32]) {
            let _ = self.audio.send(samples.to_vec());
        }

        fn stop(&self) {
            self.over.store(true, Ordering::Release);
            self.hear(&[]);
        }

        fn end(self) {
            self.stop();
            self.thread.join().unwrap();
        }
    }

    /// The wait after key up with recordings spoken at their own speed, against reading and
    /// cleaning them whole. Words are counted, never shown. Skipped unless these are set:
    /// `UTTER_SPEED_MODELS=<models folder> UTTER_SPEED_SETTINGS=<folder of a settings.toml with a
    /// cleanup model> UTTER_SPEED_WAVS=<wav>:<wav> cargo test -p utter-app speed_after_key_up -- --nocapture`.
    #[test]
    fn speed_after_key_up() {
        let var = |name: &str| std::env::var(format!("UTTER_SPEED_{name}")).ok();
        let (Some(models_dir), Some(wavs), Some(dir)) =
            (var("MODELS"), var("WAVS"), var("SETTINGS"))
        else {
            eprintln!("speed: skipped, UTTER_SPEED_* is not set");
            return;
        };
        let models_dir = PathBuf::from(models_dir);
        let scratch = std::env::temp_dir().join(format!("utter-speed-{}", std::process::id()));
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::copy(
            PathBuf::from(dir).join("settings.toml"),
            scratch.join("settings.toml"),
        )
        .unwrap();
        let store = Arc::new(SettingsStore::load(&scratch));
        let settings = store.get();
        let language = var("LANGUAGE").unwrap_or_else(|| settings.language.clone());
        let spec = models::spec("tinyasr-utter").unwrap();
        let recognizer = Arc::new(
            Recognizer::load(
                &models::model_dir(&models_dir, spec),
                4,
                asr::Read::WholeTiny,
            )
            .unwrap(),
        );
        let none = Hotwords::default();
        let cleanup = Cleanup::new(None, &scratch, &models_dir, store);
        let clean = |text: &str| cleanup.run(&settings, text, &Extras::default()).unwrap();
        clean("Okay, this is ready now.");
        for wav in wavs.split(':') {
            let samples = crate::history::read_wav(&PathBuf::from(wav)).unwrap();
            // What the helper keeps of one text must not help the other.
            let forget = || drop(clean("This one is about something else."));
            forget();
            // As it was: the circle's words go on to the end, then it is read and cleaned whole.
            let live = LiveTwin::start(&recognizer, &language);
            let from = samples.len().saturating_sub(4 * RATE as usize);
            live.hear(&samples[..from]);
            let released = play(&samples[from..], |chunk, _| live.hear(chunk));
            live.end();
            let whole = recognizer.read_stretch(&samples, &language, &none).text;
            let whole_read = released.elapsed();
            let whole_cleaned = clean(&written_forms::written(&whole));
            let before = released.elapsed();
            forget();

            let (at_once, settings) = (cleanup.clone(), settings.clone());
            let mut ahead =
                CleanAhead::start(move |text| at_once.run(&settings, text, &Extras::default()))
                    .unwrap();
            let mut reading =
                ReadAhead::start(Arc::clone(&recognizer), language.clone(), none.clone()).unwrap();
            let live = LiveTwin::start(&recognizer, &language);
            let released = play(&samples, |chunk, up| {
                if up {
                    live.stop();
                    reading.release();
                }
                let level = chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len() as f32;
                live.hear(chunk);
                reading.hear(chunk, level.sqrt());
                if let Some(text) = reading.newest() {
                    ahead.offer(&dictation_pieces::words(text));
                }
            });
            live.end();
            let text = reading.finish().unwrap();
            let read = released.elapsed();
            let for_cleanup = written_forms::written(&text);
            let deadline = Instant::now() + Duration::from_secs(30);
            let joined = ahead
                .finish(&for_cleanup, deadline, |t| Some(clean(t)))
                .filter(|o| o.failure.is_none());
            let in_pieces = joined.is_some();
            let cleaned = joined.unwrap_or_else(|| clean(&for_cleanup));
            let after = released.elapsed();
            let cleaning = after - read;
            eprintln!(
                "speed: {:.0} s, {} words | before {} (read {}) | cleaned ahead only {} | and read \
                 ahead {} (read {}, pieces {in_pieces}) | words differing: read {}, cleaned {} | \
                 failures {} {}",
                samples.len() as f64 / RATE,
                whole.split_whitespace().count(),
                before.as_millis(),
                whole_read.as_millis(),
                (whole_read + cleaning).as_millis(),
                after.as_millis(),
                read.as_millis(),
                differing(&whole, &text),
                differing(&whole_cleaned.text, &cleaned.text),
                whole_cleaned.failure.is_some(),
                cleaned.failure.is_some(),
            );
        }
        cleanup.quit();
        let _ = std::fs::remove_dir_all(&scratch);
    }
}
