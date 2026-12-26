//! Clean-ahead: cleans a long dictation's finished pieces while the rest is still spoken, one
//! after another on the dictation's own thread, and joins them at key up.

use crate::cleanup::Outcome;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Instant;
use utter_core::dictation::clean_ahead::{Ledger, Segment};
use utter_core::dictation::dictation_pieces::{self, Part};

/// A piece's cleaned text and what cleaned it.
#[derive(Debug, Clone)]
struct Cleaned {
    text: String,
    engine: String,
}

/// How a piece's cleaning ended.
#[derive(Debug, Clone)]
enum Done {
    Cleaned(Cleaned),
    /// Cleanup failed on it: the reason and the engine label. Its words are not cleaned again,
    /// since a second try would only overrun the time budget.
    Failed(String, String),
    /// Cancelled before it started, or cleaning ahead had already stopped.
    Skipped,
}

/// One piece's cleaning: cancelled before it starts, or waited for.
#[derive(Debug, Clone, Default)]
struct Job {
    cancelled: Arc<AtomicBool>,
    /// The cleaning thread has taken it.
    started: Arc<AtomicBool>,
    /// `None` until done.
    done: Arc<(Mutex<Option<Done>>, Condvar)>,
}

impl Job {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn is_started(&self) -> bool {
        self.started.load(Ordering::SeqCst)
    }

    fn finish(&self, result: Done) {
        let (slot, ready) = &*self.done;
        *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
        ready.notify_all();
    }

    /// Waits for the cleaning to end, until `deadline`; `None` when it has not by then.
    fn wait_until(&self, deadline: Instant) -> Option<Done> {
        let (slot, ready) = &*self.done;
        let mut done = slot.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(result) = done.as_ref() {
                return Some(result.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            done = ready
                .wait_timeout(done, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

/// A piece sent to the cleaning thread.
#[derive(Debug)]
struct QueuedPiece {
    job: Job,
    text: String,
}

/// One dictation's pieces cleaned ahead. Dropping it cancels the pieces not yet cleaned.
#[derive(Debug)]
pub struct CleanAhead {
    ledger: Ledger<Job>,
    work: Sender<QueuedPiece>,
    /// The cleaning thread, until [`Self::take_thread`].
    thread: Option<JoinHandle<()>>,
}

impl CleanAhead {
    /// Starts the cleaning thread; each piece goes to `clean`, which cleans it as the whole
    /// text would be. After a piece fails, the pieces after it are not cleaned. `None` when the
    /// thread cannot start.
    pub fn start(clean: impl Fn(&str) -> Option<Outcome> + Send + 'static) -> Option<Self> {
        let (work, received) = mpsc::channel::<QueuedPiece>();
        let spawned = std::thread::Builder::new()
            .name("utter-clean-ahead".into())
            .spawn(move || {
                let mut failing = false;
                for QueuedPiece { job, text } in received {
                    if failing || job.is_cancelled() {
                        job.finish(Done::Skipped);
                        continue;
                    }
                    job.started.store(true, Ordering::SeqCst);
                    // A panic in cleanup fails the piece rather than leaving key up waiting.
                    let cleaned =
                        catch_unwind(AssertUnwindSafe(|| clean(&text))).unwrap_or_else(|_| {
                            Some(Outcome {
                                text: String::new(),
                                failure: Some("cleanup stopped unexpectedly".into()),
                                milliseconds: 0,
                                engine: String::new(),
                            })
                        });
                    let result = match cleaned {
                        Some(outcome) if outcome.failure.is_none() => Done::Cleaned(Cleaned {
                            text: outcome.text,
                            engine: outcome.engine,
                        }),
                        Some(outcome) => {
                            tracing::info!(
                                why = outcome.failure.as_deref(),
                                "a piece cleaned ahead failed; cleaning ahead stops"
                            );
                            failing = true;
                            Done::Failed(outcome.failure.unwrap_or_default(), outcome.engine)
                        }
                        None => {
                            failing = true;
                            Done::Failed("cleanup is off".into(), String::new())
                        }
                    };
                    job.finish(result);
                }
            });
        match spawned {
            Ok(thread) => Some(Self {
                ledger: Ledger::default(),
                work,
                thread: Some(thread),
            }),
            Err(error) => {
                tracing::warn!(%error, "the clean-ahead thread could not start");
                None
            }
        }
    }

    /// The cleaning thread, for whoever cleans after this dictation to join: a piece already
    /// being cleaned when this is dropped runs to its end. `None` once taken.
    pub fn take_thread(&mut self) -> Option<JoinHandle<()>> {
        self.thread.take()
    }

    /// Takes the words heard so far: pieces they close start cleaning; pieces they no longer
    /// begin with are dropped.
    pub fn offer(&mut self, words: &[String]) {
        let work = &self.work;
        let mut closed = Vec::new();
        let offered = self.ledger.offer(words, |piece| {
            let job = Job::default();
            let sent = work.send(QueuedPiece {
                job: job.clone(),
                text: piece.join(" "),
            });
            if sent.is_err() {
                job.finish(Done::Skipped);
            }
            closed.push(piece.len());
            job
        });
        for job in &offered.dropped {
            job.cancel();
        }
        if !offered.dropped.is_empty() {
            tracing::info!(
                dropped = offered.dropped.len(),
                after_word = offered.kept_words,
                "pieces dropped: the words changed, or a list began"
            );
        }
        let first = self.ledger.len() - closed.len();
        for (index, piece_words) in closed.into_iter().enumerate() {
            tracing::info!(
                piece = first + index + 1,
                words = piece_words,
                heard = words.len(),
                "piece closed"
            );
        }
    }

    /// The finished `transcript` cleaned piece by piece: the pieces cleaned while spoken that it
    /// holds, in order, and each stretch around them cleaned now with `clean`, all by `deadline`.
    /// A piece not started yet is cancelled and cleaned with the stretch around it. `None` when
    /// it holds none, so the whole text is cleaned as usual. A piece or a stretch that fails, or
    /// time running out, fails the whole, and the words go as heard.
    pub fn finish(
        mut self,
        transcript: &str,
        deadline: Instant,
        clean: impl Fn(&str) -> Option<Outcome>,
    ) -> Option<Outcome> {
        let words = dictation_pieces::words(transcript);
        let taken = std::mem::take(&mut self.ledger).take(&words);
        for (job, differing) in &taken.missed {
            job.cancel();
            tracing::info!(differing, "a piece cleaned ahead was not found");
        }
        tracing::info!(
            started = taken.started,
            found = taken.found,
            words = words.len(),
            list_from = taken.list_from,
            "pieces at key up"
        );
        if taken.found == 0 {
            return None;
        }
        let started = Instant::now();
        let failed = |why: String, engine: String| {
            Some(Outcome {
                text: transcript.to_owned(),
                failure: Some(why),
                milliseconds: started.elapsed().as_millis() as u64,
                engine,
            })
        };
        let out_of_time = || failed("the cleanup took too long".into(), String::new());
        let clean_by_deadline = |stretch: &[String]| {
            if Instant::now() >= deadline {
                return Err(out_of_time());
            }
            match clean(&stretch.join(" ")) {
                Some(outcome) if outcome.failure.is_none() => Ok(outcome),
                Some(outcome) => Err(failed(outcome.failure.unwrap_or_default(), outcome.engine)),
                None => Err(failed("cleanup is off".into(), String::new())),
            }
        };
        // Pieces still queued are cancelled now: their words go with the stretch around them in
        // one request, rather than each waiting its turn.
        for segment in &taken.segments {
            if let Segment::Cleaned(piece) = segment
                && !piece.job.is_started()
            {
                piece.job.cancel();
            }
        }
        let mut parts: Vec<Part> = Vec::new();
        let mut engine = String::new();
        let mut pending: Vec<String> = Vec::new();
        let mut reused = 0;
        for segment in taken.segments {
            let piece = match segment {
                Segment::Words(stretch) => {
                    pending.extend(stretch);
                    continue;
                }
                Segment::Cleaned(piece) => piece,
            };
            let ready = match piece.job.wait_until(deadline) {
                Some(Done::Cleaned(ready)) => ready,
                // Cancelled before it started: its words are cleaned now instead.
                Some(Done::Skipped) => {
                    pending.extend(piece.words);
                    continue;
                }
                Some(Done::Failed(why, engine)) => return failed(why, engine),
                None => {
                    piece.job.cancel();
                    return out_of_time();
                }
            };
            if !pending.is_empty() {
                match clean_by_deadline(&pending) {
                    Ok(outcome) => {
                        parts.push(part(outcome.text, &pending));
                        pending.clear();
                    }
                    Err(failure) => return failure,
                }
            }
            parts.push(part(ready.text, &piece.words));
            engine = ready.engine;
            reused += piece.words.len();
        }
        if !pending.is_empty() {
            match clean_by_deadline(&pending) {
                Ok(outcome) => {
                    parts.push(part(outcome.text, &pending));
                    engine = outcome.engine;
                }
                Err(failure) => return failure,
            }
        }
        let milliseconds = started.elapsed().as_millis() as u64;
        tracing::info!(
            reused,
            words = words.len(),
            after_key_up = words.len() - reused,
            ms = milliseconds,
            "cleaned ahead"
        );
        Some(Outcome {
            text: dictation_pieces::join(&parts),
            failure: None,
            milliseconds,
            engine,
        })
    }
}

impl Drop for CleanAhead {
    fn drop(&mut self) {
        for job in std::mem::take(&mut self.ledger).cancel() {
            job.cancel();
        }
    }
}

/// A cleaned piece with the first and last of its words as heard.
fn part(cleaned: String, spoken: &[String]) -> Part {
    Part {
        cleaned,
        first_spoken: spoken.first().cloned(),
        last_spoken: spoken.last().cloned(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    fn outcome(text: String) -> Option<Outcome> {
        Some(Outcome {
            text,
            failure: None,
            milliseconds: 0,
            engine: "test".into(),
        })
    }

    fn failure(why: &str) -> Option<Outcome> {
        Some(Outcome {
            text: String::new(),
            failure: Some(why.into()),
            milliseconds: 0,
            engine: "failed".into(),
        })
    }

    /// 21 numbered words from `from`, the last ending a sentence.
    fn sentence_from(from: usize) -> String {
        let words: Vec<String> = (from..from + 21).map(|n| format!("w{n}")).collect();
        format!("{}.", words.join(" "))
    }

    fn sentence() -> String {
        sentence_from(0)
    }

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(10)
    }

    /// Pieces of `spoken` offered and cleaned ahead, upper-cased, before it returns.
    fn ahead_offered(spoken: &str) -> CleanAhead {
        let (cleaned, done) = mpsc::channel();
        let mut ahead = CleanAhead::start(move |text| {
            let _ = cleaned.send(());
            outcome(text.to_uppercase())
        })
        .unwrap();
        ahead.offer(&dictation_pieces::words(spoken));
        // Taken by the cleaning thread, so key up waits for it.
        done.recv_timeout(Duration::from_secs(5)).unwrap();
        ahead
    }

    #[test]
    fn a_piece_cleaned_ahead_is_joined_with_the_rest_cleaned_at_key_up() {
        let ahead = ahead_offered(&format!("{} next", sentence()));
        let finished = ahead
            .finish(&format!("{} next words", sentence()), later(), |text| {
                outcome(format!("[{text}]"))
            })
            .unwrap();
        assert_eq!(finished.failure, None);
        assert_eq!(
            finished.text,
            format!("{} [next words]", sentence().to_uppercase())
        );
    }

    #[test]
    fn no_piece_found_cleans_the_whole_as_usual() {
        let ahead = ahead_offered(&format!("{} next", sentence()));
        assert!(
            ahead
                .finish("something else entirely", later(), |text| outcome(
                    text.to_owned()
                ))
                .is_none()
        );
    }

    #[test]
    fn a_stretch_that_fails_fails_the_whole() {
        let ahead = ahead_offered(&format!("{} next", sentence()));
        let transcript = format!("{} next words", sentence());
        let finished = ahead
            .finish(&transcript, later(), |_| failure("timed out"))
            .unwrap();
        assert_eq!(finished.failure.as_deref(), Some("timed out"));
        assert_eq!(finished.text, transcript);
    }

    /// A failed piece is not cleaned again at key up, and cleaning ahead stops after it.
    #[test]
    fn a_piece_that_failed_fails_the_whole_and_stops_cleaning_ahead() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let (failed, seen) = mpsc::channel();
        let mut ahead = CleanAhead::start(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            let _ = failed.send(());
            failure("no helper")
        })
        .unwrap();
        let spoken = format!("{} {} next", sentence(), sentence_from(100));
        ahead.offer(&dictation_pieces::words(&spoken));
        seen.recv_timeout(Duration::from_secs(5)).unwrap();
        let at_key_up = AtomicUsize::new(0);
        let finished = ahead
            .finish(&spoken, later(), |text| {
                at_key_up.fetch_add(1, Ordering::SeqCst);
                outcome(text.to_owned())
            })
            .unwrap();
        assert_eq!(finished.failure.as_deref(), Some("no helper"));
        assert_eq!(finished.text, spoken);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "the second piece is not cleaned"
        );
        assert_eq!(at_key_up.load(Ordering::SeqCst), 0);
    }

    /// A piece still being cleaned at the deadline fails the whole then, without waiting on.
    #[test]
    fn key_up_waits_no_longer_than_the_deadline() {
        let (started, taken) = mpsc::channel();
        let mut ahead = CleanAhead::start(move |text| {
            let _ = started.send(());
            std::thread::sleep(Duration::from_secs(5));
            outcome(text.to_owned())
        })
        .unwrap();
        let spoken = format!("{} next", sentence());
        ahead.offer(&dictation_pieces::words(&spoken));
        taken.recv_timeout(Duration::from_secs(5)).unwrap();
        let waited = Instant::now();
        let finished = ahead
            .finish(
                &spoken,
                Instant::now() + Duration::from_millis(200),
                |text| outcome(text.to_owned()),
            )
            .unwrap();
        assert!(waited.elapsed() < Duration::from_secs(2));
        assert_eq!(
            finished.failure.as_deref(),
            Some("the cleanup took too long")
        );
        assert_eq!(finished.text, spoken);
    }

    /// A panic while cleaning a piece fails it rather than hanging key up.
    #[test]
    fn a_panic_while_cleaning_fails_the_piece() {
        let (started, taken) = mpsc::channel();
        let mut ahead = CleanAhead::start(move |_| {
            let _ = started.send(());
            panic!("cleanup panicked")
        })
        .unwrap();
        let spoken = format!("{} next", sentence());
        ahead.offer(&dictation_pieces::words(&spoken));
        taken.recv_timeout(Duration::from_secs(5)).unwrap();
        let finished = ahead
            .finish(&spoken, later(), |text| outcome(text.to_owned()))
            .unwrap();
        assert_eq!(
            finished.failure.as_deref(),
            Some("cleanup stopped unexpectedly")
        );
    }

    /// A piece ends at a sentence end, so the sentence still running at key up is cleaned whole
    /// rather than split at a pause.
    #[test]
    fn the_sentence_running_at_key_up_is_cleaned_whole() {
        let ahead_text = "The kettle is cold again today.  Somebody must have left it off, it seems.  \
                          So now we all can boil the water in it";
        let transcript = format!("{ahead_text} if it gets cold a lot");
        let ahead = ahead_offered(ahead_text);
        let requests = Mutex::new(Vec::new());
        let finished = ahead
            .finish(&transcript, later(), |text| {
                requests.lock().unwrap().push(text.to_owned());
                outcome(format!("[{text}]"))
            })
            .unwrap();
        assert_eq!(
            *requests.lock().unwrap(),
            ["So now we all can boil the water in it if it gets cold a lot"]
        );
        assert_eq!(
            finished.text,
            "THE KETTLE IS COLD AGAIN TODAY. SOMEBODY MUST HAVE LEFT IT OFF, IT SEEMS. \
             [So now we all can boil the water in it if it gets cold a lot]"
        );
    }

    /// A piece still queued at key up is cancelled and cleaned with the rest in one request.
    #[test]
    fn a_piece_not_started_is_cleaned_with_the_rest() {
        let (started, taken) = mpsc::channel();
        let mut ahead = CleanAhead::start(move |text| {
            let _ = started.send(());
            std::thread::sleep(Duration::from_millis(300));
            outcome(text.to_uppercase())
        })
        .unwrap();
        let spoken = format!("{} {} next", sentence(), sentence_from(100));
        ahead.offer(&dictation_pieces::words(&spoken));
        // The first piece is being cleaned; the second waits its turn.
        taken.recv_timeout(Duration::from_secs(5)).unwrap();
        let requests = Mutex::new(Vec::new());
        let finished = ahead
            .finish(&spoken, later(), |text| {
                requests.lock().unwrap().push(text.to_owned());
                outcome(format!("[{text}]"))
            })
            .unwrap();
        assert_eq!(finished.failure, None);
        assert_eq!(
            finished.text,
            format!(
                "{} [{} next]",
                sentence().to_uppercase(),
                sentence_from(100)
            )
        );
        assert_eq!(requests.lock().unwrap().len(), 1);
    }
}
