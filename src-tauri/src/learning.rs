//! After a paste: the second read-back, then the watch for the person's correction in the field
//! the words went into, learned into the dictionary. The field's text is private: the log gets
//! counts only.

use crate::context;
use crate::dictionary::{DictionaryStore, Learned};
use crate::history::History;
use crate::overlay::{self, NoticeKind, OverlayState};
use crate::settings::SettingsStore;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tauri::AppHandle;
use utter_core::context::cursor_context::CHARACTER_BOUND;
use utter_core::dictation::delivery_target;
use utter_core::dictionary::correction_learner::{self, Candidate, Extraction};
use utter_core::dictionary::correction_observation::{EndReason, Tally};
use utter_core::dictionary::correction_watch::{self, Action, FieldRead, Settling, WatchState};
use utter_core::history::edit_vector::EditVector;
use utter_platform::context::Target;

/// When the field is first read after the paste.
const FIRST_CHECK: Duration = Duration::from_secs(2);
/// How often the field is read after that.
const POLL: Duration = Duration::from_secs(2);
/// How long after the paste the watch gives up.
const WINDOW: Duration = Duration::from_secs(60);
/// The second read-back, when the first did not find the words.
const RECHECK_DELAY: Duration = Duration::from_secs(1);
/// Most words whose spelling answer is kept.
const SPELLING_CACHE: usize = 4096;
/// Words of the dictation the end of the field must hold in a row to be searched for a
/// correction there; fewer for a shorter dictation.
const TAIL_ANCHOR_TOKENS: usize = 4;

/// What one paste leaves for the watch.
#[derive(Debug)]
pub struct Pasted {
    /// The History row.
    pub id: String,
    /// The text handed to the paste.
    pub written: String,
    /// The field it went into, as read at paste time.
    pub target: Option<Target>,
    /// The identifier of the app it was pasted into, else of the app in front at key down.
    pub app: Option<String>,
    /// Read the field back once more a second later (the first read did not find the words and
    /// no Return followed).
    pub recheck: bool,
    /// Utter pressed Return after the paste ("press enter").
    pub sent_by_utter: bool,
}

/// The watch's shared state: which watch is current, whether a dictation is running, the last
/// Return, the per-app tally and the spelling answers.
#[derive(Debug)]
pub struct Learning {
    app: AppHandle,
    settings: Arc<SettingsStore>,
    dictionary: Arc<DictionaryStore>,
    history: Option<Arc<History>>,
    watches: Watches,
    busy: AtomicBool,
    last_return: Mutex<Option<Instant>>,
    tally: Mutex<Tally>,
    tally_path: PathBuf,
    spelling: Mutex<HashMap<String, bool>>,
    spelling_missing: AtomicBool,
}

impl Learning {
    /// The tally is read from `correction-observations.json` in `dir`.
    pub fn new(
        app: AppHandle,
        settings: Arc<SettingsStore>,
        dictionary: Arc<DictionaryStore>,
        history: Option<Arc<History>>,
        dir: &Path,
    ) -> Arc<Self> {
        let tally_path = dir.join("correction-observations.json");
        let tally = std::fs::read_to_string(&tally_path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Arc::new(Self {
            app,
            settings,
            dictionary,
            history,
            watches: Watches::default(),
            busy: AtomicBool::new(false),
            last_return: Mutex::new(None),
            tally: Mutex::new(tally),
            tally_path,
            spelling: Mutex::new(HashMap::new()),
            spelling_missing: AtomicBool::new(false),
        })
    }

    /// A plain Return was pressed.
    pub fn note_return(&self) {
        *lock(&self.last_return) = Some(Instant::now());
    }

    /// A dictation started or ended: a watch that reads while one runs stops.
    pub fn set_busy(&self, busy: bool) {
        self.busy.store(busy, Ordering::SeqCst);
    }

    /// Whether `word` is in the language's own dictionary. When no spell checker answers, every
    /// word counts as everyday, so nothing is learned or corrected on a guess.
    pub fn is_everyday(&self, word: &str) -> bool {
        if let Some(known) = lock(&self.spelling).get(word) {
            return *known;
        }
        self.prefetch(&[word.to_owned()]);
        lock(&self.spelling).get(word).copied().unwrap_or(true)
    }

    /// Asks the spell checker about `words` at once, for the ones not asked about yet.
    pub fn prefetch(&self, words: &[String]) {
        let missing: Vec<String> = {
            let cache = lock(&self.spelling);
            let mut seen = std::collections::HashSet::new();
            words
                .iter()
                .filter(|w| !cache.contains_key(*w) && seen.insert(w.as_str()))
                .cloned()
                .collect()
        };
        if missing.is_empty() {
            return;
        }
        let Some(answers) = utter_platform::spelling::everyday(&missing) else {
            if !self.spelling_missing.swap(true, Ordering::SeqCst) {
                tracing::warn!("no spell checker answered; words are not learned or corrected");
            }
            return;
        };
        let mut cache = lock(&self.spelling);
        if cache.len() + missing.len() > SPELLING_CACHE {
            cache.clear();
        }
        cache.extend(missing.into_iter().zip(answers));
    }

    /// Reads the field again, and watches it for a correction, on a thread of its own; a newer
    /// paste ends an older watch.
    pub fn after_paste(self: &Arc<Self>, pasted: Pasted) {
        let generation = self.watches.begin();
        let learning = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("utter-correction".into())
            .spawn(move || learning.run(pasted, generation));
        if let Err(error) = spawned {
            tracing::warn!(%error, "no thread to watch for a correction");
        }
    }

    /// The watch itself, on its own thread: the optional second read-back, then reads every
    /// [`POLL`] until a correction is learned, the watch ends, or [`WINDOW`] runs out.
    fn run(&self, pasted: Pasted, generation: u64) {
        let started = Instant::now();
        // A terminal is not read back: its text is its whole screen (see `is_terminal`).
        if pasted.recheck
            && !delivery_target::is_terminal(pasted.app.as_deref())
            && let Some(target) = &pasted.target
        {
            std::thread::sleep(RECHECK_DELAY);
            let outcome = context::read_back(target, &pasted.written, "second");
            if let Some(history) = &self.history
                && let Err(error) = history.set_delivery_outcome(&pasted.id, &outcome.serialized())
            {
                tracing::warn!(%error, "delivery outcome not recorded");
            }
        }
        if pasted.written.trim().is_empty() {
            return;
        }
        let app = pasted.app.as_deref();
        if !self.settings.get().context_awareness {
            self.record(EndReason::Disabled, app);
            return;
        }
        if pasted.sent_by_utter {
            // Utter's own Return sent the words as they were.
            let matched = correction_learner::tokens(&pasted.written).len() as i64;
            self.set_vector(
                &pasted.id,
                EditVector {
                    matched,
                    ..EditVector::default()
                },
            );
            self.record(EndReason::Sent, app);
            return;
        }
        // A terminal's text is its whole screen, redrawn as it scrolls and wraps: a read finds
        // "corrections" the person never made, so nothing is learned or counted there.
        if delivery_target::is_terminal(app) {
            self.record(EndReason::TargetExposesNoText, app);
            return;
        }
        // An app that has repeatedly shown nothing to read is not watched.
        if !lock(&self.tally).is_worth_watching(app) {
            tracing::info!(app, "correction watch skipped: the app has shown no text");
            self.record(EndReason::TargetExposesNoText, app);
            return;
        }
        let Some(target) = pasted.target else {
            self.record(EndReason::TargetExposesNoText, app);
            return;
        };

        let mut state = WatchState::default();
        let mut would_end = EndReason::NoCorrectionInWindow;
        let mut last_read = Instant::now();
        let mut last_detail = String::new();
        let mut next = FIRST_CHECK;
        let ended = loop {
            if next > WINDOW {
                break None;
            }
            std::thread::sleep(next.saturating_sub(started.elapsed()));
            next += POLL;
            if !self.watches.is_current(generation) {
                // A newer paste took over; this one just stops.
                self.write_vector(&pasted.id, state.last_vector);
                return;
            }
            let saw_return = lock(&self.last_return).is_some_and(|at| at > last_read);
            last_read = Instant::now();
            let (read, detail) = self.look(&pasted.written, app, &target);
            let (stepped, action) = correction_watch::step(&state, read, saw_return);
            state = stepped;
            let action = settled_twice(action, saw_return);
            match action {
                Action::KeepWatching(reason) => {
                    would_end = reason;
                    if detail != last_detail {
                        tracing::info!(detail, "correction watch waiting");
                        last_detail = detail;
                    }
                }
                Action::Learn(candidates, settling) => {
                    self.commit(&candidates, &pasted.id);
                    tracing::info!(
                        settled_by = settling.as_str(),
                        corrections = candidates.len(),
                        "correction learned"
                    );
                    break Some(EndReason::Learned);
                }
                Action::End(reason) => {
                    tracing::info!(reason = reason.as_str(), detail, "correction watch ended");
                    break Some(reason);
                }
            }
        };
        let reason = ended.unwrap_or_else(|| {
            tracing::info!(reason = would_end.as_str(), "correction watch gave up");
            would_end
        });
        self.record(reason, app);
        self.write_vector(&pasted.id, state.last_vector);
    }

    /// One look at the field, and a line for the log with counts only.
    fn look(&self, delivered: &str, app: Option<&str>, target: &Target) -> (FieldRead, String) {
        if !self.settings.get().context_awareness {
            return (
                FieldRead::Stop(EndReason::Disabled),
                "reading is off".into(),
            );
        }
        if self.busy.load(Ordering::SeqCst) {
            return (
                FieldRead::Stop(EndReason::SupersededByDictation),
                "another dictation is running".into(),
            );
        }
        let front = utter_platform::context::front_app();
        if front.as_ref().and_then(|a| a.id.as_deref()) != app {
            return (FieldRead::MovedAway, "moved to another app".into());
        }
        let bound = correction_watch::read_bound(delivered, CHARACTER_BOUND);
        let field = utter_platform::context::read_field(target, bound);
        if !field.held {
            return (FieldRead::NoTarget, "no field to read".into());
        }
        if field.focused == Some(false) {
            return (FieldRead::MovedAway, "moved to another field".into());
        }
        if field.secure {
            return (
                FieldRead::Stop(EndReason::SecureField),
                "secure field".into(),
            );
        }
        // A read that failed is not an emptied field: nothing is learned from it.
        if !field.answered {
            return (
                FieldRead::MovedAway,
                format!("the field did not answer ({})", field.how),
            );
        }
        if field.around.trim().is_empty() && field.tail.trim().is_empty() {
            return (
                FieldRead::Empty,
                format!("nothing readable ({})", field.how),
            );
        }
        match sighting(delivered, &field.around, &field.tail) {
            Some(found) if !found.candidates.is_empty() => {
                (FieldRead::Found(found), "correction seen".into())
            }
            sighted => {
                let dictated = correction_learner::tokens(delivered);
                let in_field = correction_learner::tokens(&field.around);
                let shared =
                    correction_learner::longest_run(&dictated, &in_field).map_or(0, |r| r.length);
                let detail = format!(
                    "no correction yet ({shared} of {} dictated words in a {}-word read)",
                    dictated.len(),
                    in_field.len()
                );
                match sighted {
                    Some(unchanged) => (FieldRead::Found(unchanged), detail),
                    None => (FieldRead::OtherText, detail),
                }
            }
        }
    }

    /// How watches ended, by reason, the largest first, and the apps no longer watched.
    pub fn tally(&self) -> (Vec<(String, i64)>, Vec<String>) {
        let tally = lock(&self.tally);
        let mut counts: Vec<(String, i64)> = tally
            .by_reason
            .iter()
            .map(|(reason, count)| (reason.clone(), *count))
            .collect();
        counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let skipped = tally
            .by_app_and_reason
            .keys()
            .filter(|app| !tally.is_worth_watching(Some(app)))
            .cloned()
            .collect();
        (counts, skipped)
    }

    /// Learns each correction: a new word with a notice, a known word's new form quietly. A new
    /// word fixed in the field of `dictation` waits for a second dictation.
    fn commit(&self, candidates: &[Candidate], dictation: &str) {
        let words: Vec<String> = candidates
            .iter()
            .flat_map(|c| c.phrase.split_whitespace().map(str::to_owned))
            .collect();
        self.prefetch(&words);
        for candidate in candidates {
            match self
                .dictionary
                .learn_correction(candidate, dictation, &|w| self.is_everyday(w))
            {
                Learned::Word { word, heard } => {
                    tracing::info!("learned a word from a correction");
                    overlay::tell(
                        &self.app,
                        OverlayState::Notice {
                            kind: NoticeKind::Done,
                            headline: format!("Learned \u{201C}{word}\u{201D}"),
                            detail: format!("Heard as \u{201C}{heard}\u{201D}."),
                            opens: None,
                        },
                        Duration::from_secs(3),
                    );
                }
                Learned::HeardForm => tracing::info!("a known word gained a way it was heard"),
                Learned::Waiting => {
                    tracing::info!("a new word seen once; learned if another dictation fixes it so")
                }
                Learned::Skipped(why) => tracing::info!(why, "correction not learned"),
            }
        }
    }

    /// Counts how a watch ended, per app, and saves the counts.
    fn record(&self, reason: EndReason, app: Option<&str>) {
        let mut tally = lock(&self.tally);
        tally.record(reason, app);
        let saved = serde_json::to_string_pretty(&*tally)
            .map_err(std::io::Error::other)
            .and_then(|text| {
                let temporary = self.tally_path.with_extension("json.tmp");
                std::fs::write(&temporary, text)?;
                std::fs::rename(&temporary, &self.tally_path)
            });
        if let Err(error) = saved {
            tracing::warn!(%error, "correction counts not saved");
        }
    }

    /// Writes the last alignment, if any, to the dictation's History row.
    fn write_vector(&self, id: &str, vector: Option<EditVector>) {
        if let Some(vector) = vector {
            self.set_vector(id, vector);
        }
    }

    /// Writes the alignment to the dictation's History row.
    fn set_vector(&self, id: &str, vector: EditVector) {
        let Some(history) = &self.history else {
            return;
        };
        if let Err(error) = history.set_edit_vector(id, &vector.serialized()) {
            tracing::warn!(%error, "edit vector not recorded");
        }
    }
}

/// The dictation as the field holds it: around the cursor, where it is found there changed or
/// not; else at the end of the field, for a field whose cursor has moved away, only where a
/// longer run of its words anchors it. The end of the field is never searched while the text
/// around the cursor holds the dictation: there it would find a "correction" in other text that
/// merely shares a few words.
fn sighting(delivered: &str, around: &str, tail: &str) -> Option<Extraction> {
    if let Some(found) = correction_learner::extract(delivered, around) {
        return Some(found);
    }
    let found = correction_learner::extract(delivered, tail)?;
    let dictated = correction_learner::tokens(delivered);
    let needed = TAIL_ANCHOR_TOKENS.min(dictated.len().saturating_sub(1));
    let run = correction_learner::longest_run(&dictated, &correction_learner::tokens(tail))
        .map_or(0, |r| r.length);
    (run >= needed).then_some(found)
}

/// A correction is learned only once two reads agreed on it: a send (a Return, or the field
/// emptied) right after a single read may have caught it half typed, so it ends the watch
/// without learning.
fn settled_twice(action: Action, saw_return: bool) -> Action {
    match action {
        Action::Learn(candidates, Settling::Send) => {
            tracing::info!(
                corrections = candidates.len(),
                "a correction seen once was not learned: the words were sent"
            );
            Action::End(if saw_return {
                EndReason::Sent
            } else {
                EndReason::FieldEmptied
            })
        }
        other => other,
    }
}

/// Which watch is current: each paste starts a newer one, which ends the one before.
#[derive(Debug, Default)]
struct Watches(AtomicU64);

impl Watches {
    /// A newer watch, ending the one before.
    fn begin(&self) -> u64 {
        self.0.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Whether `watch` is still the newest.
    fn is_current(&self, watch: u64) -> bool {
        self.0.load(Ordering::SeqCst) == watch
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_newer_paste_ends_the_watch() {
        let watches = Watches::default();
        let dictated = watches.begin();
        assert!(watches.is_current(dictated));
        let next = watches.begin();
        assert!(watches.is_current(next));
        assert!(!watches.is_current(dictated));
    }

    /// The dictation is unchanged around the cursor, and the end of the field holds other text
    /// sharing a few of its words. No correction comes from that text.
    #[test]
    fn the_end_of_the_field_is_not_searched_while_the_cursor_holds_the_dictation() {
        let delivered = "Send the draft to Kathryn in the morning.";
        let around = "Notes. Send the draft to Kathryn in the morning.";
        let tail = "Lunch with Katherine in the afternoon.";
        let found = sighting(delivered, around, tail).expect("found around the cursor");
        assert!(found.candidates.is_empty());
    }

    /// A field whose cursor moved away is still searched at its end, where enough of the
    /// dictation's words anchor it.
    #[test]
    fn a_correction_at_the_end_of_the_field_is_found() {
        let delivered = "Send the draft to Kathryn in the morning.";
        let tail = "Old line. Send the draft to Katherine in the morning.";
        let found =
            sighting(delivered, "Something else entirely here.", tail).expect("found at the end");
        assert_eq!(found.candidates.len(), 1);
        assert_eq!(found.candidates[0].phrase, "Katherine");
    }

    /// Two shared words are not enough at the end of the field.
    #[test]
    fn a_short_run_at_the_end_of_the_field_is_not_the_dictation() {
        let delivered = "Send the draft to Kathryn in the morning.";
        let tail = "We met Katherine in the afternoon.";
        assert!(sighting(delivered, "", tail).is_none());
    }

    /// A send right after a single read learns nothing; two reads that agreed still learn.
    #[test]
    fn a_correction_seen_once_is_not_learned_on_a_send() {
        let candidate = Candidate {
            phrase: "Katherine".into(),
            observed_source: "Kathryn".into(),
        };
        assert_eq!(
            settled_twice(Action::Learn(vec![candidate.clone()], Settling::Send), true),
            Action::End(EndReason::Sent)
        );
        assert_eq!(
            settled_twice(
                Action::Learn(vec![candidate.clone()], Settling::Send),
                false
            ),
            Action::End(EndReason::FieldEmptied)
        );
        let agreed = Action::Learn(vec![candidate], Settling::SecondRead);
        assert_eq!(settled_twice(agreed.clone(), false), agreed);
    }
}
