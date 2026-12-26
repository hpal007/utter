//! Naming a meeting's far-side speaker (`meeting.name`), and, once, taking away what the voice
//! memory of earlier versions kept: `voices.json`, its model, and the names it gave.

use std::path::Path;
use std::sync::Arc;

use tauri::{AppHandle, Manager};
use utter_common::writeup::WriteUp;
use utter_core::meetings::naming;
use utter_core::meetings::record::{MeetingRecord, Status};
use utter_core::meetings::transcript::YOU_LABEL;

use crate::meeting::Meetings;
use crate::meeting_transcript;

/// The voices file earlier versions kept in the app's data folder.
const VOICES_FILE: &str = "voices.json";
/// The voiceprint model earlier versions kept in the models folder.
const VOICEPRINT_MODEL: &str = "wespeaker-resnet34-lm.onnx";

/// Why a speaker is not named during a write-up.
const WRITTEN_UP: &str =
    "This meeting is still being written up; name its speakers once it is done.";

/// Names the far-side speaker `label` of the meeting `id` names as `name`; an empty `name` takes
/// their name off.
pub fn name(app: &AppHandle, id: Option<&str>, label: u32, name: &str) -> Result<WriteUp, String> {
    let meetings = app.state::<Arc<Meetings>>();
    let dir = meetings.folder();
    let id = meeting_transcript::resolve(dir, id)?;
    // As every other change to a finished record, so none writes over the other's.
    let record =
        meeting_transcript::unless_written_up(&id, WRITTEN_UP, || named(dir, &id, label, name))?;
    tracing::info!(meeting = %id, label, "speaker named");
    let markdown = meeting_transcript::markdown_of(&record);
    Ok(WriteUp::of(&record, markdown))
}

/// The record of the meeting `id` in `dir` with its speaker `label` named, and written.
fn named(dir: &Path, id: &str, label: u32, name: &str) -> Result<MeetingRecord, String> {
    let mut record = meeting_transcript::read_record(dir, id)?;
    if matches!(record.status, Status::Recording | Status::Transcribing) {
        return Err(WRITTEN_UP.into());
    }
    let far = label != YOU_LABEL
        && record
            .speaker_turns
            .iter()
            .flatten()
            .any(|turn| turn.label == label);
    if !far {
        return Err(format!(
            "This meeting has no Speaker {label} on the far side; `utter meeting speakers` lists them."
        ));
    }
    if name.trim().is_empty() {
        naming::unname(&mut record, label);
    } else {
        naming::name(&mut record, label, name);
    }
    meeting_transcript::written(dir, &record);
    Ok(record)
}

/// What the voice memory of earlier versions left, taken away once: each meeting it named a
/// speaker in is written again without that name (reading a record drops it), then
/// `voices.json` and the voiceprint model are deleted. Nothing is done when neither is there.
pub(crate) fn forget_voice_memory(data_dir: &Path, models_dir: &Path) {
    let voices = data_dir.join(VOICES_FILE);
    if voices.exists() {
        let dir = data_dir.join("meetings");
        let mut written = 0;
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let Some(id) = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix(".meeting.json"))
            else {
                continue;
            };
            let kept = std::fs::read_to_string(&path).is_ok_and(|text| {
                text.contains("\"speakerVoices\"") || text.contains("\"speakerSuggestions\"")
            });
            if let (true, Ok(record)) = (kept, meeting_transcript::read_record(&dir, id)) {
                meeting_transcript::written(&dir, &record);
                written += 1;
            }
        }
        match std::fs::remove_file(&voices) {
            Ok(()) => tracing::info!(written, "voice memory taken away"),
            Err(error) => tracing::warn!(%error, "voices.json not deleted"),
        }
    }
    match std::fs::remove_file(models_dir.join(VOICEPRINT_MODEL)) {
        Ok(()) => tracing::info!("voiceprint model deleted"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => tracing::warn!(%error, "voiceprint model not deleted"),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::path::PathBuf;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("utter-naming-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a folder");
        dir
    }

    // The meeting voice memory named is written again without the name; the files go.
    #[test]
    fn voice_memory_is_taken_away_once() {
        let (data, models) = (folder("data"), folder("models"));
        let dir = data.join("meetings");
        std::fs::create_dir_all(&dir).unwrap();
        let id = "2026-10-18T10-00-00Z-AAAA";
        let path = dir.join(format!("{id}.meeting.json"));
        std::fs::write(
            &path,
            r#"{"id": "2026-10-18T10-00-00Z-AAAA", "startedAt": "2026-10-18T10:00:00Z",
                "status": "done", "speakerNames": {"1": "Rahul"},
                "speakerVoices": {"1": {"person": "p2", "name": "Rahul", "how": "recognised"}}}"#,
        )
        .unwrap();
        std::fs::write(data.join(VOICES_FILE), "{}").unwrap();
        std::fs::write(models.join(VOICEPRINT_MODEL), "onnx").unwrap();
        forget_voice_memory(&data, &models);
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(!saved.contains("speakerVoices") && !saved.contains("Rahul"));
        assert!(!data.join(VOICES_FILE).exists());
        assert!(!models.join(VOICEPRINT_MODEL).exists());
    }
}
