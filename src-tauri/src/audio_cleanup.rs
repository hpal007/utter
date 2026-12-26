//! Deletes old audio for good while its words stay, as Settings → General says: a meeting's two
//! recorded halves once it started longer ago than `delete_meeting_audio_after` keeps (its
//! record then says when), and a dictation's recording in History once it was recorded longer
//! ago than `delete_dictation_audio_after` keeps. Runs at launch,
//! once a day after, and when either setting changes. A meeting recording, being transcribed or
//! having its summary written is left alone, and so is one that has no transcript because it was
//! never made or failed: its audio is all there is of it.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tauri::{AppHandle, Manager};
use utter_core::meetings::record::{MeetingRecord, Status};
use utter_core::meetings::stamp;

use crate::commands::HistoryState;
use crate::meeting::Meetings;
use crate::meeting_gists::ids;
use crate::meeting_transcript::{read_record, unless_written_up, written};
use crate::settings::SettingsStore;

/// How often the clean-up runs after launch.
const EVERY: Duration = Duration::from_secs(24 * 3600);

/// Runs the clean-up now and then once a day, on a thread of its own.
pub fn start(app: AppHandle) {
    let spawned = std::thread::Builder::new()
        .name("utter-audio-cleanup".into())
        .spawn(move || {
            loop {
                run(&app);
                std::thread::sleep(EVERY);
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "the audio clean-up could not start");
    }
}

/// Runs the clean-up once, on a thread of its own, as when a setting changed.
pub fn run_now(app: &AppHandle) {
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("utter-audio-cleanup-now".into())
        .spawn(move || run(&app));
    if let Err(error) = spawned {
        tracing::warn!(%error, "the audio clean-up could not start");
    }
}

/// Deletes the audio the two settings no longer keep.
fn run(app: &AppHandle) {
    let settings = app.state::<Arc<SettingsStore>>().get();
    let now_ms = crate::history::now_ms();
    if let Some(cutoff) = settings.delete_meeting_audio_after.cutoff_ms(now_ms) {
        let meetings = app.state::<Arc<Meetings>>();
        let recording = meetings.recording_id();
        let removed = meeting_audio(meetings.folder(), cutoff, now_ms, recording.as_deref());
        if removed > 0 {
            tracing::info!(removed, "old meeting audio deleted");
        }
    }
    if let Some(cutoff) = settings.delete_dictation_audio_after.cutoff_ms(now_ms) {
        match app.state::<HistoryState>().get() {
            Ok(history) => match history.delete_audio_before(cutoff) {
                Ok(0) => {}
                Ok(removed) => tracing::info!(removed, "old History audio deleted"),
                Err(error) => tracing::warn!(%error, "old History audio not deleted"),
            },
            Err(error) => tracing::warn!(%error, "old History audio not deleted"),
        }
    }
}

/// Deletes the halves of each meeting in `dir` that started before `cutoff_ms`, except the one
/// `recording` and any being transcribed or written up; returns how many meetings lost audio.
pub(crate) fn meeting_audio(
    dir: &Path,
    cutoff_ms: i64,
    now_ms: i64,
    recording: Option<&str>,
) -> usize {
    let mut removed = 0;
    for id in ids(dir) {
        if recording == Some(id.as_str()) {
            continue;
        }
        // Refused while it is transcribed or written up: it is looked at again next time.
        let deleted = unless_written_up(&id, "busy", || delete_halves(dir, &id, cutoff_ms, now_ms));
        if let Ok(true) = deleted {
            removed += 1;
        }
    }
    removed
}

/// Deletes the meeting `id`'s halves if it started before `cutoff_ms` and is finished, and
/// writes on its record when they went; whether any did.
fn delete_halves(dir: &Path, id: &str, cutoff_ms: i64, now_ms: i64) -> Result<bool, String> {
    let mut record = read_record(dir, id)?;
    if matches!(record.status, Status::Recording | Status::Transcribing)
        || record.in_progress().is_some()
        || never_transcribed(&record)
        || record.started_at.saturating_mul(1000) >= cutoff_ms
    {
        return Ok(false);
    }
    let halves = [
        record
            .mic_file_name
            .clone()
            .unwrap_or_else(|| stamp::mic_file_name(id)),
        record
            .system_file_name
            .clone()
            .unwrap_or_else(|| stamp::system_file_name(id)),
    ];
    let mut deleted = false;
    for name in halves {
        let path = dir.join(name);
        if !path.is_file() {
            continue;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => deleted = true,
            Err(error) => {
                tracing::warn!(%error, file = %path.display(), "meeting audio not deleted");
            }
        }
    }
    if deleted && record.audio_deleted_at.is_none() {
        record.audio_deleted_at = Some(now_ms.div_euclid(1000));
        written(dir, &record);
    }
    Ok(deleted)
}

/// Whether `record` has no transcript because none was made, not because no words were heard.
fn never_transcribed(record: &MeetingRecord) -> bool {
    record.status == Status::Failed
        && record.speaker_turns.is_none()
        && record.transcript_text.is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const DAY_MS: i64 = 86_400_000;
    /// 1 Dec 2026, in Unix milliseconds.
    const NOW_MS: i64 = 1_796_083_200_000;

    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("utter-audio-cleanup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("folder");
        dir
    }

    /// A finished meeting started `days` ago, with both halves and a transcript.
    fn meeting(dir: &Path, id: &str, days: i64, status: Status) {
        let mut record = MeetingRecord::new_call(id.to_owned(), (NOW_MS - days * DAY_MS) / 1000);
        record.status = status;
        record.mic_file_name = Some(stamp::mic_file_name(id));
        record.system_file_name = Some(stamp::system_file_name(id));
        record.transcript_text = Some("We ship on Friday.".to_owned());
        record.notes = Some("ask about the price".to_owned());
        written(dir, &record);
        std::fs::write(dir.join(stamp::mic_file_name(id)), b"RIFF").expect("mic");
        std::fs::write(dir.join(stamp::system_file_name(id)), b"RIFF").expect("system");
    }

    fn has_audio(dir: &Path, id: &str) -> bool {
        dir.join(stamp::mic_file_name(id)).is_file()
            || dir.join(stamp::system_file_name(id)).is_file()
    }

    #[test]
    fn only_meetings_older_than_the_cutoff_lose_their_audio_and_keep_their_words() {
        let dir = folder("age");
        meeting(&dir, "old", 31, Status::Done);
        meeting(&dir, "new", 29, Status::Done);
        let cutoff = NOW_MS - 30 * DAY_MS;
        assert_eq!(meeting_audio(&dir, cutoff, NOW_MS, None), 1);
        assert!(!has_audio(&dir, "old"));
        assert!(has_audio(&dir, "new"));
        let old = read_record(&dir, "old").expect("record kept");
        assert_eq!(old.audio_deleted_at, Some(NOW_MS / 1000));
        assert_eq!(old.transcript_text.as_deref(), Some("We ship on Friday."));
        assert_eq!(old.notes.as_deref(), Some("ask about the price"));
        assert!(
            dir.join(utter_core::meetings::markdown::file_name("old"))
                .is_file()
        );
        assert_eq!(
            read_record(&dir, "new").expect("record").audio_deleted_at,
            None
        );
        // Run again: nothing more goes, and the date stays.
        assert_eq!(
            meeting_audio(&dir, cutoff + DAY_MS, NOW_MS + DAY_MS, None),
            0
        );
        assert_eq!(
            read_record(&dir, "old").expect("record").audio_deleted_at,
            Some(NOW_MS / 1000)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_meeting_never_transcribed_keeps_its_audio() {
        let dir = folder("untranscribed");
        meeting(&dir, "failed", 40, Status::Failed);
        let mut record = read_record(&dir, "failed").expect("record");
        let cutoff = NOW_MS - 30 * DAY_MS;
        let words = record.transcript_text.take();
        written(&dir, &record);
        assert_eq!(meeting_audio(&dir, cutoff, NOW_MS, None), 0);
        assert!(has_audio(&dir, "failed"));
        // Failed when transcribed again: the transcript from before stays, so the audio goes.
        record.transcript_text = words;
        written(&dir, &record);
        assert_eq!(meeting_audio(&dir, cutoff, NOW_MS, None), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_busy_meeting_keeps_its_audio() {
        let dir = folder("busy");
        meeting(&dir, "recording", 40, Status::Recording);
        meeting(&dir, "transcribing", 40, Status::Transcribing);
        meeting(&dir, "live", 40, Status::Done);
        let cutoff = NOW_MS - 30 * DAY_MS;
        assert_eq!(meeting_audio(&dir, cutoff, NOW_MS, Some("live")), 0);
        for id in ["recording", "transcribing", "live"] {
            assert!(has_audio(&dir, id), "{id}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
