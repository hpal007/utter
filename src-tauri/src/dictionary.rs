//! The Words store: the dictionary and snippets in `dictionary.json` (the Words export format,
//! byte for byte, so an export merges straight in and the file exports back unchanged), the
//! words deleted by hand in `forgotten-words.json` so they are not learned again, and the
//! corrections waiting for a second sighting in `pending-corrections.json`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use utter_core::dictionary::correction_learner::Candidate;
use utter_core::dictionary::export::{self, Document};
use utter_core::dictionary::forgotten_words::ForgottenWords;
use utter_core::dictionary::hotwords;
use utter_core::dictionary::learning::{self, Decision};
use utter_core::dictionary::pending_corrections::PendingCorrections;
use utter_core::dictionary::{DictionaryEntry, HeardForm, Id, Kind, Snippet, Source};
use utter_core::meetings::naming::Invitee;

/// The dictionary, forgotten words and waiting corrections, and the files they live in.
#[derive(Debug)]
pub struct DictionaryStore {
    path: PathBuf,
    forgotten_path: PathBuf,
    pending_path: PathBuf,
    /// A file that neither read nor could be copied aside: nothing is saved over it.
    held: Option<PathBuf>,
    current: Mutex<State>,
    /// The word deleted last, whole, for the Writing page's Undo. Kept in memory only.
    removed: Mutex<Option<DictionaryEntry>>,
}

/// The store's contents in memory.
#[derive(Debug, Clone)]
struct State {
    document: Document,
    forgotten: ForgottenWords,
    /// New words seen once in a correction, waiting for a second dictation.
    pending: PendingCorrections,
}

/// What an import changed, for the sentence the Writing page shows.
#[derive(Debug, Clone, Copy)]
pub struct Imported {
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
}

/// What became of one correction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Learned {
    /// A new word, learned as a boost.
    Word { word: String, heard: String },
    /// A known word gained a way it was heard.
    HeardForm,
    /// A new word seen once in a correction; learned if another dictation shows the same fix.
    Waiting,
    /// Not learned, for this reason.
    Skipped(&'static str),
}

impl DictionaryStore {
    /// Reads the store's files in `dir`; a missing or unreadable file is empty (logged). Entries
    /// that do not read are skipped, and a dictionary file with any, or that does not read at
    /// all, is first copied to `dictionary-unreadable-<ms>.json` so the next save loses nothing.
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("dictionary.json");
        let now = now_seconds();
        let mut held = None;
        // A file that could not be copied aside is never written over.
        let mut set_aside = |path: &Path| {
            if !keep_aside(dir, path) {
                held.get_or_insert_with(|| path.to_path_buf());
            }
        };
        let mut document = match std::fs::read_to_string(&path) {
            Ok(text) => match export::decode_lossy(&text, now) {
                Some((document, 0)) => document,
                Some((document, unreadable)) => {
                    tracing::warn!(unreadable, "dictionary entries skipped as unreadable");
                    set_aside(&path);
                    document
                }
                None => {
                    tracing::warn!("dictionary.json is unreadable; starting empty");
                    set_aside(&path);
                    Document::default()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Document::default(),
            Err(error) => {
                tracing::warn!(%error, "dictionary.json could not be read; starting empty");
                set_aside(&path);
                Document::default()
            }
        };
        // An entry written with no id gets a new UUID; an empty one would be shared, written back
        // and dropped as unreadable at the next launch.
        for entry in &mut document.entries {
            if entry.id.0.is_empty() {
                entry.id = new_id();
            }
        }
        let forgotten_path = dir.join("forgotten-words.json");
        let forgotten = read_json(&forgotten_path, &mut set_aside);
        let pending_path = dir.join("pending-corrections.json");
        let pending = read_json(&pending_path, &mut set_aside);
        Self {
            path,
            forgotten_path,
            pending_path,
            held,
            current: Mutex::new(State {
                document,
                forgotten,
                pending,
            }),
            removed: Mutex::new(None),
        }
    }

    /// The dictionary as it stands.
    pub fn get(&self) -> Document {
        self.lock().document.clone()
    }

    /// The Words a dictation's speech model listens for.
    pub fn hotword_terms(&self) -> Vec<String> {
        hotwords::dictation_terms(&self.lock().document.entries, now_seconds())
    }

    /// The Words a meeting's speech model listens for, with the names of those `invited`.
    pub fn meeting_hotword_terms(&self, invited: &[Invitee]) -> Vec<String> {
        hotwords::meeting_terms(&self.lock().document.entries, invited, now_seconds())
    }

    /// Adds a word, or edits the one `replacing` names: spelled as typed (`write` empty) or
    /// rewritten to `write`. A word already there is refused; adding a forgotten word back
    /// unforgets it.
    pub fn save_entry(
        &self,
        word: &str,
        write: &str,
        replacing: Option<&str>,
    ) -> Result<Document, String> {
        let word = DictionaryEntry::clean(word);
        if word.is_empty() {
            return Err("Enter a word or phrase.".into());
        }
        let write = DictionaryEntry::clean(write);
        let (kind, write) = if write.is_empty() {
            (Kind::Boost, None)
        } else {
            (Kind::Replacement, Some(write))
        };
        let now = now_seconds();
        self.update(|state| {
            let entries = &mut state.document.entries;
            if let Some(duplicate) = entries.iter().find(|e| {
                DictionaryEntry::same_word(&e.word, &word) && Some(e.id.0.as_str()) != replacing
            }) {
                return Err(format!(
                    "\u{201C}{}\u{201D} is already in your dictionary.",
                    duplicate.word
                ));
            }
            state.forgotten.unforget(&word);
            state.pending.drop_phrase(&word);
            match replacing.and_then(|id| entries.iter_mut().find(|e| e.id.0 == id)) {
                Some(entry) => {
                    entry.word = word;
                    entry.kind = kind;
                    entry.write = write;
                    entry.updated_at = now;
                }
                None => {
                    let mut entry =
                        DictionaryEntry::new(new_id(), word, kind, write, Source::Manual);
                    entry.updated_at = now;
                    entries.push(entry);
                }
            }
            Ok(())
        })
    }

    /// Deletes an entry and remembers it, with every way it was heard, so neither is learned
    /// again.
    /// The word is kept whole until the next delete, for [`Self::restore_removed`].
    pub fn remove_entry(&self, id: &str) -> Result<Document, String> {
        let now = now_seconds();
        let mut removed = None;
        let document = self.update(|state| {
            if let Some(entry) = state.document.entries.iter().find(|e| e.id.0 == id) {
                let forms: Vec<&str> = entry.heard_forms.iter().map(|f| f.form.as_str()).collect();
                state.forgotten.forget(&entry.word, &forms, now);
                state.pending.drop_phrase(&entry.word);
                removed = Some(entry.clone());
            }
            state.document.entries.retain(|e| e.id.0 != id);
            Ok(())
        })?;
        *self.removed.lock().unwrap_or_else(PoisonError::into_inner) = removed;
        Ok(document)
    }

    /// Puts back the word deleted last, `id`, with its heard forms and counts, and forgets that it
    /// was deleted. Errs when another word was deleted since, or it is in Words again.
    pub fn restore_removed(&self, id: &str) -> Result<Document, String> {
        let mut removed = self.removed.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = removed
            .as_ref()
            .filter(|entry| entry.id.0 == id)
            .cloned()
            .ok_or("That word can no longer be put back.")?;
        let document = self.update(|state| {
            if state
                .document
                .entries
                .iter()
                .any(|e| DictionaryEntry::same_word(&e.word, &entry.word))
            {
                return Err(format!("\"{}\" is in Words again.", entry.word));
            }
            state.forgotten.unforget(&entry.word);
            state.document.entries.push(entry.clone());
            Ok(())
        })?;
        *removed = None;
        Ok(document)
    }

    /// Adds a snippet, or edits the one `replacing` names; a new trigger already there gets the
    /// new text. An edit to a trigger another snippet has is refused, so that one is not lost.
    pub fn save_snippet(
        &self,
        command: &str,
        payload: &str,
        replacing: Option<&str>,
    ) -> Result<Document, String> {
        let command = DictionaryEntry::clean(command);
        if command.is_empty() {
            return Err("Say what triggers the snippet.".into());
        }
        if payload.is_empty() {
            return Err("Give the snippet something to expand to.".into());
        }
        self.update(|state| {
            let snippets = &mut state.document.snippets;
            if let Some(id) = replacing
                && let Some(other) = snippets
                    .iter()
                    .find(|s| DictionaryEntry::same_word(&s.command, &command) && s.id.0 != id)
            {
                return Err(format!(
                    "\u{201C}{}\u{201D} already triggers another snippet.",
                    other.command
                ));
            }
            let existing = match replacing {
                Some(id) => snippets.iter_mut().find(|s| s.id.0 == id),
                None => snippets
                    .iter_mut()
                    .find(|s| DictionaryEntry::same_word(&s.command, &command)),
            };
            match existing {
                Some(snippet) => {
                    snippet.command = command;
                    snippet.payload = payload.to_owned();
                }
                None => snippets.push(Snippet {
                    id: new_id(),
                    command,
                    payload: payload.to_owned(),
                }),
            }
            Ok(())
        })
    }

    /// Deletes a snippet.
    pub fn remove_snippet(&self, id: &str) -> Result<Document, String> {
        self.update(|state| {
            state.document.snippets.retain(|s| s.id.0 != id);
            Ok(())
        })
    }

    /// Merges a Words export (its text) into the dictionary.
    pub fn import(&self, text: &str) -> Result<(Document, Imported), String> {
        let now = now_seconds();
        let incoming = export::decode(text, now).map_err(|e| e.message())?;
        let mut imported = None;
        let document = self.update(|state| {
            let merged =
                export::merge(&state.document, incoming, new_id, now).map_err(|e| e.message())?;
            imported = Some(Imported {
                added: merged.added,
                updated: merged.updated,
                skipped: merged.skipped,
            });
            state.document = merged.document;
            Ok(())
        })?;
        let imported = imported.ok_or("Nothing was imported.")?;
        Ok((document, imported))
    }

    /// The dictionary in the Words export format.
    pub fn export_text(&self) -> String {
        let state = self.lock();
        export::encode(&state.document.entries, &state.document.snippets)
    }

    /// Counts one more dictation for each entry in `used`, now; not an edit.
    pub fn record_use(&self, used: &HashSet<Id>) {
        if used.is_empty() {
            return;
        }
        let now = now_seconds();
        let result = self.update(|state| {
            for entry in state
                .document
                .entries
                .iter_mut()
                .filter(|e| used.contains(&e.id))
            {
                entry.use_count = entry.use_count.saturating_add(1);
                entry.last_used = Some(now);
            }
            Ok(())
        });
        if let Err(error) = result {
            tracing::warn!(%error, "dictionary use not saved");
        }
    }

    /// Learns one correction: a new word becomes a boost entry; a known word gains the heard
    /// form; a forgotten word, an everyday word or a punctuation edit stays out. A new word fixed
    /// in the field of `dictation` waits until another dictation shows the same fix.
    pub fn learn_correction(
        &self,
        candidate: &Candidate,
        dictation: &str,
        is_everyday: &dyn Fn(&str) -> bool,
    ) -> Learned {
        let now = now_seconds();
        let mut learned = Learned::Skipped("known");
        let result = self.update(|state| {
            let decision = learning::decision(
                &candidate.phrase,
                &candidate.observed_source,
                &state.document.entries,
                &state.forgotten,
                is_everyday,
            );
            learned = match decision {
                Decision::SkipKnown => Learned::Skipped("known"),
                Decision::SkipPunctuation => Learned::Skipped("only punctuation changed"),
                Decision::SkipEveryday => Learned::Skipped("an everyday word"),
                Decision::SkipForgotten => Learned::Skipped("deleted by hand"),
                Decision::AddHeardForm { entry, form } => {
                    if let Some(found) = state.document.entries.iter_mut().find(|e| e.id == entry) {
                        found.add_heard_form(&form, now);
                    }
                    Learned::HeardForm
                }
                Decision::Learn
                    if !state.pending.seen_again(
                        &candidate.phrase,
                        &candidate.observed_source,
                        dictation,
                        now,
                    ) =>
                {
                    Learned::Waiting
                }
                Decision::Learn => {
                    let heard = DictionaryEntry::clean(&candidate.observed_source);
                    match learn_boost(&mut state.document, &candidate.phrase, Some(&heard), now) {
                        Some(word) => Learned::Word { word, heard },
                        None => Learned::Skipped("known"),
                    }
                }
            };
            Ok(())
        });
        if let Err(error) = result {
            tracing::warn!(%error, "learned word not saved");
            return Learned::Skipped("not saved");
        }
        learned
    }

    /// Learns each name read on screen that appears in the delivered text, without a notice; a
    /// known or forgotten one stays out. Returns how many.
    pub fn learn_names(
        &self,
        offered: &[String],
        delivered: &str,
        is_everyday: &dyn Fn(&str) -> bool,
    ) -> usize {
        if offered.is_empty() {
            return 0;
        }
        let now = now_seconds();
        let mut count = 0;
        let result = self.update(|state| {
            let words = learning::context_candidates(offered, delivered, is_everyday, &|word| {
                learning::decision_for_name(word, &state.document.entries, &state.forgotten)
                    != Decision::Learn
            });
            for word in words {
                if learn_boost(&mut state.document, &word, None, now).is_some() {
                    count += 1;
                }
            }
            Ok(())
        });
        if let Err(error) = result {
            tracing::warn!(%error, "names learned from the screen not saved");
            return 0;
        }
        count
    }

    /// Applies `change` and writes the files (each to a temporary sibling, then renamed).
    fn update(
        &self,
        change: impl FnOnce(&mut State) -> Result<(), String>,
    ) -> Result<Document, String> {
        let mut state = self.lock();
        let mut next = state.clone();
        change(&mut next)?;
        if let Some(path) = &self.held {
            return Err(format!(
                "Not saved: {} could not be read or copied, and saving would lose it. Mend it, then open Utter again.",
                path.display()
            ));
        }
        let write = |path: &Path, text: &str| -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            crate::meeting::write_whole(path, text)
        };
        if next.document != state.document {
            let dictionary = export::encode(&next.document.entries, &next.document.snippets);
            write(&self.path, &dictionary)
                .map_err(|e| format!("The dictionary could not be saved: {e}"))?;
        }
        if next.forgotten != state.forgotten {
            let forgotten = serde_json::to_string_pretty(&next.forgotten)
                .map_err(|e| format!("The forgotten words could not be saved: {e}"))?;
            write(&self.forgotten_path, &forgotten)
                .map_err(|e| format!("The forgotten words could not be saved: {e}"))?;
        }
        if next.pending != state.pending {
            let pending = serde_json::to_string_pretty(&next.pending)
                .map_err(|e| format!("The waiting corrections could not be saved: {e}"))?;
            write(&self.pending_path, &pending)
                .map_err(|e| format!("The waiting corrections could not be saved: {e}"))?;
        }
        *state = next;
        Ok(state.document.clone())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Copies a file that did not read to `<name>-unreadable-<ms>.json` beside it; whether it could.
fn keep_aside(dir: &Path, path: &Path) -> bool {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let aside = dir.join(format!(
        "{name}-unreadable-{}.json",
        crate::history::now_ms()
    ));
    std::fs::copy(path, &aside)
        .inspect_err(|error| tracing::error!(%error, %name, "a file was not copied aside"))
        .is_ok()
}

/// What the JSON file at `path` holds: nothing when there is none, or when it does not read,
/// which `set_aside` is told of.
fn read_json<T: Default + serde::de::DeserializeOwned>(
    path: &Path,
    set_aside: &mut impl FnMut(&Path),
) -> T {
    let read = match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| e.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return T::default(),
        Err(error) => Err(error.to_string()),
    };
    read.unwrap_or_else(|error| {
        tracing::warn!(%error, file = %path.display(), "a file did not read; starting empty");
        set_aside(path);
        T::default()
    })
}

/// Adds a learned boost, counted as used once, with the form it was heard as; `None` when the
/// word is empty or already there.
fn learn_boost(
    document: &mut Document,
    word: &str,
    heard: Option<&str>,
    now: i64,
) -> Option<String> {
    let word = DictionaryEntry::clean(word);
    if word.is_empty()
        || document
            .entries
            .iter()
            .any(|e| DictionaryEntry::same_word(&e.word, &word))
    {
        return None;
    }
    let mut entry =
        DictionaryEntry::new(new_id(), word.clone(), Kind::Boost, None, Source::Learned);
    entry.updated_at = now;
    entry.use_count = 1;
    entry.last_used = Some(now);
    entry.heard_forms = heard
        .filter(|h| !h.is_empty())
        .map(|form| {
            vec![HeardForm {
                form: form.to_owned(),
                count: 1,
                last_heard: Some(now),
            }]
        })
        .unwrap_or_default();
    document.entries.push(entry);
    Some(word)
}

/// A random version-4 UUID.
fn new_id() -> Id {
    Id(crate::new_uuid())
}

/// Now, in Unix seconds.
pub fn now_seconds() -> i64 {
    crate::history::now_ms().div_euclid(1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temporary(PathBuf);

    impl Temporary {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("utter-dictionary-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }
    }

    impl Drop for Temporary {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The dictionary's file is a folder here: neither read nor copied, so never replaced.
    #[test]
    fn a_file_that_cannot_be_copied_aside_is_never_written_over() {
        let t = Temporary::new("held");
        std::fs::create_dir(t.0.join("forgotten-words.json")).expect("dir");
        let store = DictionaryStore::load(&t.0);
        let saved = store.update(|state| {
            state.document.entries.push(DictionaryEntry::new(
                new_id(),
                "Vilmora".into(),
                Kind::Boost,
                None,
                Source::Learned,
            ));
            Ok(())
        });
        assert!(saved.expect_err("refused").contains("forgotten-words.json"));
        assert!(store.get().entries.is_empty());
        assert!(!t.0.join("dictionary.json").exists());
    }

    /// Entries that do not read are kept in a copy of the file before the next save drops them.
    #[test]
    fn a_file_with_unreadable_entries_is_copied_aside() {
        let t = Temporary::new("aside");
        let text = r#"{"version":1,"entries":[{"bad":1}],"snippets":[]}"#;
        std::fs::write(t.0.join("dictionary.json"), text).expect("write");
        let _ = DictionaryStore::load(&t.0);
        let copies: Vec<_> = std::fs::read_dir(&t.0)
            .expect("dir")
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("dictionary-unreadable-")
            })
            .collect();
        assert_eq!(copies.len(), 1);
        assert_eq!(
            std::fs::read_to_string(copies[0].path()).expect("copy"),
            text
        );
    }

    /// An entry with no id is given one of its own, so it survives the next save and launch.
    #[test]
    fn an_entry_written_with_no_id_gets_one() {
        let t = Temporary::new("no-id");
        let text = r#"{"version":2,"entries":[{"word":"Velmora","kind":"boost","source":"manual"},{"word":"Priya","kind":"boost","source":"manual"}],"snippets":[]}"#;
        std::fs::write(t.0.join("dictionary.json"), text).expect("write");
        let entries = DictionaryStore::load(&t.0).get().entries;
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|e| e.id.0.len() == 36));
        assert_ne!(entries[0].id, entries[1].id);
    }

    #[test]
    fn ids_are_uuids_and_differ() {
        let (a, b) = (new_id(), new_id());
        assert_ne!(a, b);
        assert_eq!(a.0.len(), 36);
        assert_eq!(&a.0[14..15], "4");
    }

    #[test]
    fn words_and_snippets_persist_and_an_export_merges() {
        let t = Temporary::new("persist");
        let store = DictionaryStore::load(&t.0);
        store.save_entry(" pria ", "Priya", None).expect("add");
        store.save_entry("Velmora", "", None).expect("add");
        assert!(
            store.save_entry("velmora", "", None).is_err(),
            "a duplicate"
        );
        store
            .save_snippet("my email", "alex@example.com", None)
            .expect("add");
        let export = r#"{"version":2,"entries":[{"id":"6F9619FF-8B86-D011-B42D-00C04FC964FF","word":"Velmora","kind":"replacement","write":"Velmora Labs","source":"manual","updatedAt":"2026-10-01T10:00:00Z","useCount":4}],"snippets":[]}"#;
        let (_, imported) = store.import(export).expect("import");
        assert_eq!((imported.added, imported.updated), (0, 1));
        let reloaded = DictionaryStore::load(&t.0).get();
        assert_eq!(reloaded.entries.len(), 2);
        assert_eq!(reloaded.entries[1].write.as_deref(), Some("Velmora Labs"));
        assert_eq!(reloaded.snippets[0].payload, "alex@example.com");
        assert!(store.import("{}").is_err());
        // The file on disk is the export, byte for byte.
        let on_disk = std::fs::read_to_string(t.0.join("dictionary.json")).expect("file");
        assert_eq!(on_disk, store.export_text());
    }

    /// A word or trigger that differs only by how an accent is encoded is the same one.
    #[test]
    fn a_canonically_equal_word_or_trigger_is_a_duplicate() {
        let t = Temporary::new("canonical");
        let store = DictionaryStore::load(&t.0);
        store.save_entry("Café", "", None).expect("add");
        assert!(store.save_entry("cafe\u{301}", "", None).is_err());
        store.save_snippet("café order", "one", None).expect("add");
        store
            .save_snippet("cafe\u{301} order", "two", None)
            .expect("edit");
        let document = store.get();
        assert_eq!(document.entries.len(), 1);
        assert_eq!(document.snippets.len(), 1);
        assert_eq!(document.snippets[0].payload, "two");
    }

    /// Renaming a snippet keeps it one snippet, whatever changed in its trigger, and never
    /// takes the place of another.
    #[test]
    fn a_renamed_snippet_stays_and_replaces_no_other() {
        let t = Temporary::new("rename-snippet");
        let store = DictionaryStore::load(&t.0);
        store.save_snippet("sign off", "Thanks", None).expect("add");
        store.save_snippet("my address", "Pune", None).expect("add");
        let id = store.get().snippets[0].id.0.clone();
        assert!(store.save_snippet("My  address", "x", Some(&id)).is_err());
        let texts = |document: &Document| -> Vec<(String, String)> {
            let snippets = document.snippets.iter();
            snippets
                .map(|s| (s.command.clone(), s.payload.clone()))
                .collect()
        };
        assert_eq!(
            texts(&store.get()),
            [
                ("sign off".into(), "Thanks".into()),
                ("my address".into(), "Pune".into())
            ]
        );
        store
            .save_snippet("Sign  off", "Regards", Some(&id))
            .expect("the same trigger");
        store
            .save_snippet("closing", "Regards", Some(&id))
            .expect("another trigger");
        assert_eq!(
            texts(&store.get()),
            [
                ("closing".into(), "Regards".into()),
                ("my address".into(), "Pune".into())
            ]
        );
    }

    #[test]
    fn a_learned_word_deleted_by_hand_is_not_learned_again() {
        let t = Temporary::new("learn");
        let store = DictionaryStore::load(&t.0);
        let candidate = Candidate {
            phrase: "Velmora".into(),
            observed_source: "Velmara".into(),
        };
        let never_everyday = |_: &str| false;
        assert_eq!(
            store.learn_correction(&candidate, "a", &never_everyday),
            Learned::Waiting
        );
        assert_eq!(
            store.learn_correction(&candidate, "b", &never_everyday),
            Learned::Word {
                word: "Velmora".into(),
                heard: "Velmara".into()
            }
        );
        let entry = store.get().entries[0].clone();
        assert_eq!((entry.use_count, entry.source), (1, Source::Learned));
        let again = Candidate {
            phrase: "Velmora".into(),
            observed_source: "Vilmora".into(),
        };
        assert_eq!(
            store.learn_correction(&again, "c", &never_everyday),
            Learned::HeardForm
        );
        store.remove_entry(&entry.id.0).expect("delete");
        // Undo puts it back whole, heard forms and count, once; then it is deleted again.
        store.restore_removed(&entry.id.0).expect("undo");
        let back = store.get().entries;
        assert_eq!(back.len(), 1);
        assert_eq!((back[0].word.as_str(), back[0].use_count), ("Velmora", 1));
        assert!(back[0].heard_forms.iter().any(|f| f.form == "Vilmora"));
        assert!(store.restore_removed(&entry.id.0).is_err());
        store.remove_entry(&entry.id.0).expect("delete");
        assert_eq!(
            store.learn_correction(&candidate, "d", &never_everyday),
            Learned::Skipped("deleted by hand")
        );
        let reloaded = DictionaryStore::load(&t.0);
        assert_eq!(
            reloaded.learn_correction(&again, "e", &never_everyday),
            Learned::Skipped("deleted by hand"),
            "the forgotten list is kept"
        );
        store.save_entry("Velmora", "", None).expect("added back");
        assert!(store.get().entries.iter().any(|e| e.word == "Velmora"));
        assert_eq!(
            store.learn_names(&["Punit".into()], "Send it to Punit today", &never_everyday),
            1
        );
    }

    #[test]
    fn a_word_fixed_in_the_field_waits_for_a_second_dictation() {
        let t = Temporary::new("waiting");
        let store = DictionaryStore::load(&t.0);
        let never_everyday = |_: &str| false;
        let fix = Candidate {
            phrase: "Rust".into(),
            observed_source: "Rush".into(),
        };
        assert_eq!(
            store.learn_correction(&fix, "a", &never_everyday),
            Learned::Waiting
        );
        assert_eq!(
            store.learn_correction(&fix, "a", &never_everyday),
            Learned::Waiting,
            "the same dictation read again"
        );
        assert!(store.get().entries.is_empty());
        // The wait outlives a restart.
        let reloaded = DictionaryStore::load(&t.0);
        assert_eq!(
            reloaded.learn_correction(&fix, "b", &never_everyday),
            Learned::Word {
                word: "Rust".into(),
                heard: "Rush".into()
            }
        );
        let changed = Candidate {
            phrase: "Thursday".into(),
            observed_source: "Tuesday".into(),
        };
        assert_eq!(
            reloaded.learn_correction(&changed, "c", &never_everyday),
            Learned::Waiting
        );
        assert_eq!(
            reloaded.get().entries.len(),
            1,
            "a one-off change is not learned"
        );
    }
}
