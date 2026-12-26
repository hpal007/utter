//! Meeting folders: `folders.json` in the app's data folder, read and written only here, and
//! filing a meeting in one (`meeting.file`, `folders.*`). A meeting's folder is its record's
//! `folder` field; the record on disk owns it, so a recording or a write-up holding an older copy
//! of the record keeps what the disk has when it writes ([`write_record`]).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tauri::{AppHandle, Manager};
use utter_common::protocol;
use utter_core::meetings::folders::{self, Folders as Book};
use utter_core::meetings::record::MeetingRecord;
use utter_core::meetings::stamp;

use crate::meeting::Meetings;
use crate::meeting_transcript::{read_record, resolve};

/// `folders.json`, and the lock each change to it holds.
#[derive(Debug)]
pub struct Folders {
    path: PathBuf,
    lock: Mutex<()>,
}

impl Folders {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join(folders::FILE_NAME),
            lock: Mutex::new(()),
        }
    }

    /// The folders as saved, or none when there is no file. A file that does not read is an
    /// error naming it, and is never written over.
    pub fn read(&self) -> Result<Book, String> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => Book::from_json(&text).ok_or_else(|| {
                format!(
                    "{} does not read as the meeting folders; it is left as it is.",
                    self.path.display()
                )
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Book::default()),
            Err(error) => Err(format!("{}: {error}", self.path.display())),
        }
    }

    /// Writes `book` atomically: a temporary file, then renamed over the old.
    fn save(&self, book: &Book) -> Result<(), String> {
        crate::meeting::write_whole(&self.path, &book.to_json())
            .map_err(|error| format!("{}: {error}", self.path.display()))
    }

    fn hold(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Held around every write of a meeting record, so a filing and a write-up never write over
/// each other.
static RECORDS: Mutex<()> = Mutex::new(());

pub(crate) fn records() -> MutexGuard<'static, ()> {
    RECORDS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Writes `record` to `path`, keeping the folder the record already there has: the folder is
/// changed only by filing, never by a recording or a write-up's older copy.
pub(crate) fn write_record(path: &Path, record: &MeetingRecord) -> std::io::Result<()> {
    let _held = records();
    let on_disk = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| MeetingRecord::from_json(&text));
    match on_disk {
        Some(saved) if saved.folder != record.folder => {
            let mut kept = record.clone();
            kept.folder = saved.folder;
            crate::meeting::write_whole(path, &kept.to_json())
        }
        _ => crate::meeting::write_whole(path, &record.to_json()),
    }
}

/// Writes `record`, a call joined from its two parts, over its first part's at `path`, in the folder
/// the first part is filed in, else the one the second part, at `later`, is; the folder it is in.
pub(crate) fn write_joined(
    path: &Path,
    record: &MeetingRecord,
    later: &Path,
) -> std::io::Result<Option<String>> {
    let _held = records();
    let folder_at = |path: &Path| {
        let text = std::fs::read_to_string(path).ok()?;
        MeetingRecord::from_json(&text)?.folder
    };
    let mut joined = record.clone();
    joined.folder = folder_at(path).or_else(|| folder_at(later));
    crate::meeting::write_whole(path, &joined.to_json())?;
    Ok(joined.folder)
}

/// Sets the meeting `id`'s folder on its record as it is on disk now.
fn refile(dir: &Path, id: &str, folder: Option<String>) -> Result<MeetingRecord, String> {
    let _held = records();
    let mut record = read_record(dir, id)?;
    record.folder = folder;
    let path = dir.join(stamp::record_file_name(id));
    crate::meeting::write_whole(&path, &record.to_json())
        .map_err(|error| format!("The meeting was not filed: {error}"))?;
    Ok(record)
}

/// The folder a meeting starting now in the calendar series `series` goes into.
pub(crate) fn at_start(app: &AppHandle, series: Option<&str>) -> Option<String> {
    let book = app.state::<Arc<Folders>>().read().ok()?;
    folders::folder_at_start(&book, series)
}

/// The name of the folder `id`, when one has it.
pub(crate) fn name_of(app: &AppHandle, id: Option<&str>) -> Option<String> {
    let book = app.state::<Arc<Folders>>().read().ok()?;
    Some(book.by_id(id?)?.name.clone())
}

/// The folders A to Z, each with how many meetings are in it.
pub fn list(app: &AppHandle) -> Result<Vec<protocol::Folder>, String> {
    let book = app.state::<Arc<Folders>>().read()?;
    let rows = app.state::<Arc<Meetings>>().rows();
    Ok(book
        .sorted()
        .into_iter()
        .map(|folder| protocol::Folder {
            id: folder.id.clone(),
            name: folder.name.clone(),
            meetings: rows
                .iter()
                .filter(|row| row.folder.as_deref() == Some(folder.id.as_str()))
                .count() as u32,
            series: folder.series.clone(),
        })
        .collect())
}

pub fn rename(app: &AppHandle, name: &str, new_name: &str) -> Result<String, String> {
    let state = app.state::<Arc<Folders>>();
    let _held = state.hold();
    let mut book = state.read()?;
    let before = book
        .named(name)
        .map(|folder| folder.name.clone())
        .ok_or_else(|| book.no_such(name))?;
    let after = book.rename(name, new_name)?.name.clone();
    state.save(&book)?;
    Ok(format!("Renamed {before} to {after}."))
}

/// Deletes the folder `name` and its series rules, and takes every meeting out of it; how many
/// were.
pub fn delete(app: &AppHandle, name: &str) -> Result<u32, String> {
    let state = app.state::<Arc<Folders>>();
    let _held = state.hold();
    let mut book = state.read()?;
    let gone = book.remove(name)?;
    let meetings = app.state::<Arc<Meetings>>();
    let dir = meetings.folder();
    // Its meetings, found while the folder is still saved: the list shows a folder no folder
    // has as none.
    let mut filed: Vec<String> = meetings
        .rows()
        .into_iter()
        .filter(|row| row.folder.as_deref() == Some(gone.id.as_str()))
        .map(|row| row.id)
        .collect();
    // The list leaves out the meeting recording; it may be in the folder too (`unfile` checks).
    filed.extend(meetings.recording_id());
    state.save(&book)?;
    let mut cleared = 0;
    for id in filed {
        let _held = records();
        let Ok(mut record) = read_record(dir, &id) else {
            continue;
        };
        if folders::unfile(&mut record, &gone.id) {
            let path = dir.join(stamp::record_file_name(&id));
            match crate::meeting::write_whole(&path, &record.to_json()) {
                Ok(()) => cleared += 1,
                // Its folder names no folder now, so it shows as in none all the same.
                Err(error) => {
                    tracing::warn!(%error, meeting = %id, "a meeting kept a deleted folder")
                }
            }
        }
    }
    tracing::info!(cleared, "meeting folder deleted");
    Ok(cleared)
}

/// Files the meeting `id` (the newest when none), as `meeting.file` asks; what was done, in
/// words.
pub fn file(
    app: &AppHandle,
    id: Option<&str>,
    folder: Option<&str>,
    series: Option<bool>,
) -> Result<String, String> {
    let state = app.state::<Arc<Folders>>();
    let _held = state.hold();
    let mut book = state.read()?;
    let meetings = app.state::<Arc<Meetings>>();
    let dir = meetings.folder();
    let id = resolve(dir, id)?;
    let record = read_record(dir, &id)?;
    let title = record.title.trim().to_owned();
    if series.is_some() && record.calendar_series.is_none() {
        return Err(
            "This meeting was not recorded in a calendar event, so it has no series; it can only be filed on its own."
                .into(),
        );
    }
    let mut made = None;
    let mut said = Vec::new();
    // Where it goes: `None` stays, `Some(None)` out of its folder.
    let to: Option<Option<String>> = match folder.map(str::trim) {
        None => None,
        Some("") => Some(None),
        Some(name) => Some(Some(match book.named(name) {
            Some(found) => found.id.clone(),
            None => {
                let new = book.make(name, new_id(&book))?;
                made = Some(format!("Made folder {}.", new.name));
                new.id.clone()
            }
        })),
    };
    let folder_now = to
        .clone()
        .unwrap_or_else(|| record.folder.clone())
        .filter(|id| book.by_id(id).is_some());
    if let (Some(wanted), Some(series_id)) = (series, record.calendar_series.as_deref()) {
        if wanted {
            let Some(into) = folder_now.as_deref() else {
                return Err(
                    "File the meeting in a folder first; then its later meetings can follow it."
                        .into(),
                );
            };
            book.give_series(into, series_id);
            let name = book.by_id(into).map(|f| f.name.clone()).unwrap_or_default();
            said.push(format!("Later meetings of this series go into {name}."));
        } else if book.take_series(series_id) {
            said.push("Later meetings of this series go into no folder.".into());
        } else {
            said.push("Later meetings of this series go into no folder already.".into());
        }
    }
    if series.is_some() || made.is_some() {
        state.save(&book)?;
    }
    let mut lines: Vec<String> = made.into_iter().collect();
    if let Some(to) = to {
        refile(dir, &id, to.clone())?;
        lines.push(match to.as_deref().and_then(|id| book.by_id(id)) {
            Some(folder) => format!("Filed \u{201C}{title}\u{201D} in {}.", folder.name),
            None => format!("\u{201C}{title}\u{201D} is in no folder now."),
        });
    }
    lines.extend(said);
    Ok(lines.join(" "))
}

/// A new folder's id: `f-` and 6 lowercase hex characters no folder has.
fn new_id(book: &Book) -> String {
    loop {
        let id = format!("f-{}", crate::new_uuid()[..6].to_lowercase());
        if book.by_id(&id).is_none() {
            return id;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("utter-folders-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a folder");
        dir
    }

    #[test]
    fn the_file_is_none_when_missing_refused_when_unreadable_and_written_whole() {
        let dir = folder("file");
        let store = Folders::new(&dir);
        assert_eq!(store.read(), Ok(Book::default()));
        let mut book = Book::default();
        book.make("BlueFern", new_id(&book)).expect("made");
        store.save(&book).expect("saved");
        assert_eq!(store.read(), Ok(book));
        // No temporary file is left beside it.
        let names: Vec<String> = std::fs::read_dir(&dir)
            .expect("listed")
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect();
        assert_eq!(names, [folders::FILE_NAME]);
        std::fs::write(dir.join(folders::FILE_NAME), "{ not json").expect("written");
        let refused = store.read().expect_err("refused");
        assert!(refused.contains(folders::FILE_NAME), "{refused}");
        assert_eq!(
            std::fs::read_to_string(dir.join(folders::FILE_NAME)).expect("kept"),
            "{ not json"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_write_up_keeps_the_folder_the_record_was_filed_in_meanwhile() {
        let dir = folder("keep");
        let id = "2026-11-29T10-00-00Z-AAAA";
        let held = MeetingRecord::new_call(id.into(), 0);
        let path = dir.join(stamp::record_file_name(id));
        write_record(&path, &held).expect("written");
        refile(&dir, id, Some("f-000001".into())).expect("filed");
        // The write-up's copy, read before the filing, is written over it.
        write_record(&path, &held).expect("written");
        assert_eq!(
            read_record(&dir, id).expect("read").folder.as_deref(),
            Some("f-000001")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
