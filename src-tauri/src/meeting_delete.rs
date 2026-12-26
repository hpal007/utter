//! Deleting a meeting from the window (`meeting.delete`): the app holds it for [`UNDO_TIME`], off
//! the list, while Undo (`meeting.delete_undo`) can keep it; then its record, its Markdown and its
//! two recorded halves go to the Trash, where Finder's Put Back returns them. The wait is the
//! app's own, so closing the window does not end it, and quitting moves what still waits at once.
//! Refused while it records or is written up. The day's note is not its own, so it stays. A
//! meeting discarded at Stop (`meeting_keep`) goes to the Trash the same way.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use tauri_specta::Event;
use utter_core::meetings::{markdown, stamp};

use crate::meeting::Meetings;
use crate::meeting_transcript::{read_record, resolve, unless_written_up};

/// How long a deleted meeting can be kept by Undo before it goes to the Trash.
const UNDO_TIME: Duration = Duration::from_secs(5);

/// Why a meeting being written up is not deleted.
pub(crate) const BEING_WRITTEN_UP: &str =
    "This meeting is being written up; delete it once it is done.";

/// Sent to the window when a deleted meeting's time for Undo is over.
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
pub struct MeetingDeleted {
    pub id: String,
    /// Why it was not moved to the Trash, or what of it stayed behind; `None` when all of it
    /// went.
    pub problem: Option<String>,
}

/// A deleted meeting not in the Trash yet.
#[derive(Debug)]
struct Held {
    id: String,
    /// Tells this delete from an earlier one of the same meeting that was undone.
    ticket: u64,
    /// Its files are being moved: too late for Undo.
    moving: bool,
}

#[derive(Debug, Default)]
struct Waiting {
    held: Vec<Held>,
    tickets: u64,
}

/// The meetings deleted and not in the Trash yet. Each is ended once: kept by Undo, or taken to
/// be moved by its timer or by quitting, whichever comes first.
#[derive(Debug, Default)]
pub struct Deleting {
    waiting: Mutex<Waiting>,
    /// A meeting was moved, or could not be.
    moved: Condvar,
}

impl Deleting {
    /// Holds the meeting `id` for Undo; the ticket its timer takes it by, or `None` when it is
    /// held already.
    fn hold(&self, id: &str) -> Option<u64> {
        let mut waiting = self.lock();
        if waiting.held.iter().any(|held| held.id == id) {
            return None;
        }
        waiting.tickets += 1;
        let ticket = waiting.tickets;
        waiting.held.push(Held {
            id: id.to_owned(),
            ticket,
            moving: false,
        });
        Some(ticket)
    }

    /// Keeps the meeting `id`; false when it is not held, or is already being moved.
    fn undo(&self, id: &str) -> bool {
        let mut waiting = self.lock();
        let before = waiting.held.len();
        waiting.held.retain(|held| held.id != id || held.moving);
        waiting.held.len() < before
    }

    /// Takes the meeting held as `ticket` to move it; `None` once it was kept or taken.
    fn take(&self, ticket: u64) -> Option<Moving<'_>> {
        let mut waiting = self.lock();
        let held = waiting
            .held
            .iter_mut()
            .find(|held| held.ticket == ticket && !held.moving)?;
        held.moving = true;
        Some(Moving {
            deleting: self,
            id: held.id.clone(),
            ticket,
        })
    }

    /// The meetings deleted and not in the Trash yet, which the lists leave out.
    pub fn ids(&self) -> Vec<String> {
        self.lock()
            .held
            .iter()
            .map(|held| held.id.clone())
            .collect()
    }

    /// The tickets of the meetings Undo could still keep.
    fn tickets(&self) -> Vec<u64> {
        self.lock()
            .held
            .iter()
            .filter(|held| !held.moving)
            .map(|held| held.ticket)
            .collect()
    }

    /// Waits for the meetings being moved now.
    fn wait_until_moved(&self) {
        let _waiting = self
            .moved
            .wait_while(self.lock(), |waiting| {
                waiting.held.iter().any(|held| held.moving)
            })
            .unwrap_or_else(PoisonError::into_inner);
    }

    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A deleted meeting whose files are being moved; on the lists again, if it is still there, once
/// this is dropped.
struct Moving<'a> {
    deleting: &'a Deleting,
    id: String,
    ticket: u64,
}

impl Drop for Moving<'_> {
    fn drop(&mut self) {
        let ticket = self.ticket;
        self.deleting
            .lock()
            .held
            .retain(|held| held.ticket != ticket);
        self.deleting.moved.notify_all();
    }
}

/// Deletes the meeting `id`: holds it for [`UNDO_TIME`], then moves it to the Trash and tells the
/// window how that went ([`MeetingDeleted`]).
pub fn delete(app: &AppHandle, id: &str) -> Result<(), String> {
    let meetings = app.state::<Arc<Meetings>>();
    let id = resolve(meetings.folder(), Some(id))?;
    let ticket = hold(&meetings, &id)?;
    let handle = app.clone();
    let timer = std::thread::Builder::new()
        .name("utter-meeting-delete".into())
        .spawn(move || {
            std::thread::sleep(UNDO_TIME);
            let meetings = handle.state::<Arc<Meetings>>();
            let Some(moving) = meetings.deleting().take(ticket) else {
                return;
            };
            let problem = move_now(&meetings, &moving, utter_platform::trash::trash);
            let id = moving.id.clone();
            // Off the held ones first: the window asks for the list again when told.
            drop(moving);
            if let Err(error) = (MeetingDeleted { id, problem }).emit(&handle) {
                tracing::warn!(%error, "the window was not told of the deleted meeting");
            }
        });
    if let Err(error) = timer {
        meetings.deleting().undo(&id);
        return Err(format!("The meeting was not deleted: {error}"));
    }
    Ok(())
}

/// Keeps the meeting `id` deleted a moment ago; an error once it is too late.
pub fn undo(app: &AppHandle, id: &str) -> Result<(), String> {
    if !app.state::<Arc<Meetings>>().deleting().undo(id) {
        return Err(format!(
            "Too late to undo. The meeting can be put back from the {}.",
            utter_platform::trash::NAME
        ));
    }
    tracing::info!(meeting = %id, "the meeting is kept; its delete was undone");
    Ok(())
}

/// At quit: the meetings still held go to the Trash by `trash` now, as the person asked, and
/// one whose move is under way is waited for.
pub fn quit(meetings: &Meetings, trash: impl Fn(&Path) -> Result<(), String>) {
    let deleting = meetings.deleting();
    for ticket in deleting.tickets() {
        if let Some(moving) = deleting.take(ticket) {
            move_now(meetings, &moving, &trash);
        }
    }
    deleting.wait_until_moved();
}

/// Holds the meeting `id` for Undo, unless it records or is written up.
fn hold(meetings: &Meetings, id: &str) -> Result<u64, String> {
    if meetings.recording_id().as_deref() == Some(id) {
        return Err("This meeting is recording; stop it before deleting it.".into());
    }
    unless_written_up(id, BEING_WRITTEN_UP, || {
        meetings
            .deleting()
            .hold(id)
            .ok_or_else(|| "This meeting is already being deleted.".to_owned())
    })
}

/// Moves the meeting taken to the Trash by `trash`, its record first so the list drops it even
/// when a half cannot be moved. Answers why it stayed, or what of it did. One being written up
/// again since it was deleted stays.
fn move_now(
    meetings: &Meetings,
    moving: &Moving<'_>,
    trash: impl Fn(&Path) -> Result<(), String>,
) -> Option<String> {
    let id = &moving.id;
    let moved = unless_written_up(id, BEING_WRITTEN_UP, || {
        to_trash(meetings.folder(), id, trash)
    });
    match moved {
        Ok(stayed) if stayed.is_empty() => None,
        Ok(stayed) => Some(format!(
            "Deleted, but {} stayed in the meetings folder.",
            stayed.join(" and ")
        )),
        Err(why) => {
            tracing::warn!(meeting = %id, %why, "the meeting was not deleted");
            Some(why)
        }
    }
}

/// The end of the name of an empty file that says a meeting was deleted: its audio, where some
/// could not be moved to the Trash, is not taken for a recording that lost its record.
const DELETED_SUFFIX: &str = ".deleted";

fn deleted_mark(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}{DELETED_SUFFIX}"))
}

/// Marks the meeting `id` as deleted, before its files go.
pub(crate) fn mark(dir: &Path, id: &str) {
    if let Err(error) = std::fs::write(deleted_mark(dir, id), "") {
        tracing::warn!(%error, meeting = %id, "the meeting is not marked as deleted");
    }
}

/// Takes the meeting `id`'s mark off, unless its record is gone and some of its audio is not.
pub(crate) fn settle_mark(dir: &Path, id: &str) {
    let halves = [stamp::mic_file_name(id), stamp::system_file_name(id)];
    if dir.join(stamp::record_file_name(id)).exists()
        || !halves.iter().any(|half| dir.join(half).exists())
    {
        let _ = std::fs::remove_file(deleted_mark(dir, id));
    }
}

/// Whether the meeting `id` was deleted and some of its audio stayed in `dir`.
pub(crate) fn is_deleted(dir: &Path, id: &str) -> bool {
    deleted_mark(dir, id).exists()
}

/// At launch: a deleted meeting's mark goes once its audio has, or its record was put back.
pub(crate) fn settle(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for name in entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
    {
        if let Some(id) = name.strip_suffix(DELETED_SUFFIX) {
            settle_mark(dir, id);
        }
    }
}

/// Moves the meeting `id`'s files in `dir` to the Trash with `trash`, its record first. An error
/// when the record could not be moved, so nothing was; else the names of the files that stayed,
/// with the meeting marked as deleted.
pub(crate) fn to_trash(
    dir: &Path,
    id: &str,
    trash: impl Fn(&Path) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let record = read_record(dir, id)?;
    let files = [
        stamp::record_file_name(id),
        markdown::file_name(id),
        record
            .mic_file_name
            .unwrap_or_else(|| stamp::mic_file_name(id)),
        record
            .system_file_name
            .unwrap_or_else(|| stamp::system_file_name(id)),
    ];
    // No filing writes the record back while it goes to the Trash.
    let _held = crate::folders::records();
    // Before the record goes, so a crash before its audio has gone does not bring it back.
    mark(dir, id);
    let mut stayed = Vec::new();
    for name in &files {
        let path = dir.join(name);
        if !path.exists() {
            continue;
        }
        if let Err(error) = trash(&path) {
            tracing::warn!(%error, file = %path.display(), "meeting file not moved to the Trash");
            // Nothing moved yet: the meeting is left whole.
            if name == &files[0] {
                settle_mark(dir, id);
                return Err(format!(
                    "It could not be moved to the {}: {error}",
                    utter_platform::trash::NAME
                ));
            }
            stayed.push(name.clone());
        }
    }
    settle_mark(dir, id);
    tracing::info!(meeting = %id, "meeting moved to the Trash");
    Ok(stayed)
}

#[cfg(test)]
mod tests {
    use utter_core::meetings::MeetingRecord;

    use super::*;

    /// A meetings folder with the meetings `ids` in it, each a record alone, and a folder to
    /// stand in for the Trash.
    fn meetings(name: &str, ids: &[&str]) -> (PathBuf, Meetings) {
        let dir = std::env::temp_dir().join(format!("utter-delete-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let meetings = Meetings::new(&dir, &dir.join("models"));
        std::fs::create_dir_all(meetings.folder()).expect("meetings folder");
        std::fs::create_dir_all(dir.join("Trash")).expect("trash");
        for id in ids {
            let record = MeetingRecord::new_call((*id).into(), 1_764_493_200);
            let path = meetings.folder().join(stamp::record_file_name(id));
            std::fs::write(path, record.to_json()).expect("record");
        }
        (dir, meetings)
    }

    fn into_trash(dir: &Path) -> impl Fn(&Path) -> Result<(), String> {
        let trash = dir.join("Trash");
        move |path| {
            std::fs::rename(path, trash.join(path.file_name().expect("name")))
                .map_err(|error| error.to_string())
        }
    }

    fn listed(meetings: &Meetings) -> Vec<String> {
        meetings.rows().into_iter().map(|row| row.id).collect()
    }

    /// A half the Trash refuses stays, and the next launch does not make a recovered call of it;
    /// its record put back from the Trash, the meeting is one again.
    #[test]
    fn a_deleted_meeting_whose_audio_stayed_does_not_come_back() {
        let (dir, meetings) = meetings("stayed", &[A]);
        let folder = meetings.folder().to_owned();
        let mic = folder.join(stamp::mic_file_name(A));
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut wav = hound::WavWriter::create(&mic, spec).expect("wav");
        wav.write_sample(1i16).expect("sample");
        wav.finalize().expect("wav");
        let trash = into_trash(&dir);
        let stayed = to_trash(&folder, A, |path| match path == mic {
            true => Err("in use".into()),
            false => trash(path),
        });
        assert_eq!(stayed, Ok(vec![stamp::mic_file_name(A)]));

        let relaunched = Meetings::new(&dir, &dir.join("models"));
        assert_eq!(listed(&relaunched), Vec::<String>::new());
        assert!(mic.exists());

        let record = stamp::record_file_name(A);
        std::fs::rename(dir.join("Trash").join(&record), folder.join(&record)).expect("put back");
        let relaunched = Meetings::new(&dir, &dir.join("models"));
        assert_eq!(listed(&relaunched), [A]);
        assert!(!is_deleted(&folder, A));
    }

    const A: &str = "2026-12-01T09-00-00Z-AAAA";
    const B: &str = "2026-12-01T10-00-00Z-BBBB";

    #[test]
    fn a_deleted_meeting_is_off_the_list_until_undo_keeps_it() {
        let (dir, meetings) = meetings("undo", &[A]);
        let ticket = hold(&meetings, A).expect("held");
        assert!(hold(&meetings, A).is_err(), "held once");
        assert_eq!(listed(&meetings), Vec::<String>::new());
        assert!(meetings.deleting().undo(A));
        assert_eq!(listed(&meetings), [A]);
        // Its timer, and quitting, find nothing to move.
        assert!(meetings.deleting().take(ticket).is_none());
        quit(&meetings, |_| panic!("a kept meeting was moved"));
        assert_eq!(listed(&meetings), [A]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Undone and deleted again, a meeting waits its whole time again: the first delete's timer
    /// does not end it.
    #[test]
    fn an_earlier_deletes_timer_does_not_end_a_later_one() {
        let deleting = Deleting::default();
        let first = deleting.hold(A).expect("held");
        assert!(deleting.undo(A));
        let second = deleting.hold(A).expect("held again");
        assert!(deleting.take(first).is_none());
        assert!(deleting.take(second).is_some());
    }

    #[test]
    fn undo_is_refused_once_the_files_are_being_moved() {
        let deleting = Deleting::default();
        let ticket = deleting.hold(A).expect("held");
        let moving = deleting.take(ticket).expect("taken");
        assert!(deleting.take(ticket).is_none(), "moved once");
        assert!(!deleting.undo(A));
        assert_eq!(deleting.ids(), [A], "off the list while it moves");
        drop(moving);
        assert!(deleting.ids().is_empty());
        assert!(!deleting.undo(A));
    }

    /// Quitting moves the meetings still held, and only those.
    #[test]
    fn quitting_moves_what_still_waits() {
        let (dir, meetings) = meetings("quit", &[A, B]);
        hold(&meetings, A).expect("held");
        quit(&meetings, into_trash(&dir));
        assert_eq!(listed(&meetings), [B]);
        let trashed = dir.join("Trash").join(stamp::record_file_name(A));
        assert!(trashed.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Quitting waits for a move its timer began, so the app does not end halfway through one.
    #[test]
    fn quitting_waits_for_a_move_under_way() {
        let (dir, meetings) = meetings("under-way", &[A]);
        let ticket = hold(&meetings, A).expect("held");
        let moving = meetings.deleting().take(ticket).expect("taken");
        std::thread::scope(|scope| {
            let quitting = scope.spawn(|| quit(&meetings, |_| panic!("moved twice")));
            std::thread::sleep(Duration::from_millis(50));
            assert!(!quitting.is_finished());
            assert_eq!(move_now(&meetings, &moving, into_trash(&dir)), None);
            drop(moving);
        });
        assert_eq!(listed(&meetings), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A meeting the Trash refuses is whole and on the list again, and says why.
    #[test]
    fn a_meeting_the_trash_refuses_is_back_on_the_list() {
        let (dir, meetings) = meetings("refused", &[A]);
        let ticket = hold(&meetings, A).expect("held");
        let moving = meetings.deleting().take(ticket).expect("taken");
        let problem = move_now(&meetings, &moving, |_| Err("the disk said no".into()));
        assert!(problem.is_some_and(|why| why.contains("the disk said no")));
        drop(moving);
        assert_eq!(listed(&meetings), [A]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
