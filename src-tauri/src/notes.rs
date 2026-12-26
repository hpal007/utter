//! Day notes on disk: one plain-text file a day in the app's `notes/` folder, `YYYY-MM-DD.txt`.
//! A save writes a temp file and renames it over the note, so a note is never half written; an
//! empty note has no file. Every save tells Utter's windows which day changed.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use tauri::{AppHandle, Emitter};
use utter_common::protocol::DayNote;
use utter_core::notes;

/// The event that tells Utter's windows a day's note was saved; its payload is the date.
pub const NOTE_CHANGED: &str = "note-changed";

/// Where the day notes are kept.
pub struct Notes {
    dir: PathBuf,
    /// Held from reading a note to writing it, so no other save falls between.
    writing: Mutex<()>,
}

impl Notes {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.join("notes"),
            writing: Mutex::new(()),
        }
    }

    /// Today's date on this computer's clock.
    pub fn today() -> String {
        let now = crate::history::now_ms();
        notes::today(now, utter_platform::clock::offset_seconds(now))
    }

    /// The day `name` names (`today`, `yesterday`, `YYYY-MM-DD`), or why it names none.
    pub fn day(name: Option<&str>) -> Result<String, String> {
        let today = Self::today();
        notes::day_named(name.unwrap_or("today"), &today)
            .ok_or_else(|| "A day is today, yesterday or a date like 2026-11-29.".to_owned())
    }

    /// `date`'s note; empty when it has none.
    pub fn get(&self, date: &str) -> Result<DayNote, String> {
        let text = match std::fs::read_to_string(self.path(date)) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(format!("The note for {date} could not be read: {error}")),
        };
        Ok(self.note(date, text))
    }

    /// Writes `date`'s note whole, typed over the note as it `was`: a line added since is kept
    /// under it.
    pub fn set(&self, date: &str, text: &str, was: &str) -> Result<DayNote, String> {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let now = self.get(date)?;
        self.write(date, &notes::with_added(text, was, &now.text))
    }

    /// Replaces `date`'s note; an empty one deletes its file.
    fn write(&self, date: &str, text: &str) -> Result<DayNote, String> {
        let path = self.path(date);
        let failed = |error: std::io::Error| format!("The note for {date} was not saved: {error}");
        if text.trim().is_empty() {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(failed(error)),
            }
        } else {
            std::fs::create_dir_all(&self.dir).map_err(failed)?;
            let temp = self.dir.join(format!(".{date}.saving"));
            std::fs::write(&temp, text).map_err(failed)?;
            std::fs::rename(&temp, &path).map_err(failed)?;
        }
        Ok(self.note(date, text.to_owned()))
    }

    /// Adds `line` at the end of `date`'s note.
    pub fn add(&self, date: &str, line: &str) -> Result<DayNote, String> {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let note = self.get(date)?;
        self.write(date, &notes::with_line(&note.text, line))
    }

    fn path(&self, date: &str) -> PathBuf {
        self.dir.join(notes::file_name(date))
    }

    fn note(&self, date: &str, text: String) -> DayNote {
        DayNote {
            date: date.to_owned(),
            today: date == Self::today(),
            text,
        }
    }
}

/// Tells Utter's windows that `date`'s note was saved, so a view open on it reads it again.
pub fn changed(app: &AppHandle, date: &str) {
    if let Err(error) = app.emit(NOTE_CHANGED, date) {
        tracing::warn!(%error, "the note change was not sent");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("utter-notes-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_note_is_saved_read_back_and_deleted_when_emptied() {
        let dir = folder("save");
        let notes = Notes::new(&dir);
        assert_eq!(notes.get("2026-11-28").expect("reads").text, "");
        notes.set("2026-11-28", "call Ravi", "").expect("saves");
        notes.add("2026-11-28", "send the deck").expect("adds");
        assert_eq!(
            notes.get("2026-11-28").expect("reads").text,
            "call Ravi\nsend the deck"
        );
        notes
            .set("2026-11-28", "  ", "call Ravi\nsend the deck")
            .expect("empties");
        assert!(!dir.join("notes/2026-11-28.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// The pop-up saved its whole text over a line `utter note add` had added while it was typed.
    #[test]
    fn a_line_added_while_the_note_is_typed_in_is_kept() {
        let dir = folder("both");
        let notes = Notes::new(&dir);
        let day = "2026-11-28";
        notes.set(day, "call Ravi\n- ", "").expect("saves");
        notes.add(day, "send the deck").expect("adds");
        let saved = notes
            .set(day, "call Ravi today\n- buy", "call Ravi\n- ")
            .expect("saves");
        // The text typed comes first and unchanged, so the cursor in it stays.
        assert_eq!(saved.text, "call Ravi today\n- buy\nsend the deck");
        assert_eq!(notes.get(day).expect("reads").text, saved.text);
        // Typed over the note as it now is, it is written as it stands: nothing twice, and a
        // line the person deletes stays deleted.
        let last = notes
            .set(day, "call Ravi today", &saved.text)
            .expect("saves");
        assert_eq!(last.text, "call Ravi today");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
