//! Writes History's training-data export: a self-contained folder of `audio/`, `manifest.jsonl`,
//! `manifest.csv` and `README.md` in the dataset format.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use utter_core::export::dataset_record::{
    self, DatasetRecord, NO_RECORDING_SAVED, RECORDING_DELETED,
};

/// What a finished export holds, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub dictations: usize,
    pub recordings: usize,
    pub folder: PathBuf,
}

/// Why an export was not written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WriteError {
    #[error("There is nothing to export yet.")]
    NoRecords,
    #[error("{0}")]
    Write(String),
}

/// Writes `items` (each row with the recording it should carry) into a new folder named
/// `folder_name` in `destination`, suffixed ` 2`, ` 3`… when taken. The folder is built under a
/// hidden `.partial` name and moved into place at the end, so a failure leaves nothing behind.
pub fn write(
    items: &[(DatasetRecord, Option<PathBuf>)],
    destination: &Path,
    folder_name: &str,
) -> Result<Summary, WriteError> {
    if items.is_empty() {
        return Err(WriteError::NoRecords);
    }
    let partial = destination.join(format!(".{folder_name}.partial"));
    // A partial left behind by a crash is never resumed, only replaced.
    let _ = std::fs::remove_dir_all(&partial);
    let written = write_into(items, &partial);
    let moved = written.and_then(|recordings| {
        let folder = unique_folder(destination, folder_name);
        std::fs::rename(&partial, &folder)?;
        Ok(Summary {
            dictations: items.len(),
            recordings,
            folder,
        })
    });
    moved.map_err(|error| {
        let _ = std::fs::remove_dir_all(&partial);
        WriteError::Write(error.to_string())
    })
}

/// Fills `partial`; returns how many recordings were copied.
fn write_into(
    items: &[(DatasetRecord, Option<PathBuf>)],
    partial: &Path,
) -> std::io::Result<usize> {
    let audio = partial.join("audio");
    std::fs::create_dir_all(&audio)?;
    let mut json_lines = Vec::with_capacity(items.len());
    let mut csv_rows = vec![dataset_record::csv_header()];
    let mut taken = HashSet::new();
    let mut recordings = 0;
    for (record, source) in items {
        let record = match source {
            Some(source) if source.is_file() => {
                let source_name = source
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("recording.wav");
                let name = unique_name(record.export_audio_name(source_name), &mut taken);
                std::fs::copy(source, audio.join(&name))?;
                recordings += 1;
                record.with_audio(&format!("audio/{name}"), None)
            }
            Some(_) => record.with_audio("", Some(RECORDING_DELETED)),
            None => record.with_audio("", Some(NO_RECORDING_SAVED)),
        };
        json_lines.push(record.json_line());
        csv_rows.push(record.csv_row());
    }
    std::fs::write(partial.join("manifest.jsonl"), json_lines.join("\n") + "\n")?;
    std::fs::write(partial.join("manifest.csv"), csv_rows.join("\n") + "\n")?;
    std::fs::write(partial.join("README.md"), dataset_record::readme())?;
    Ok(recordings)
}

/// `name`, suffixed with a number if it is already in `taken`; the result is added to `taken`.
fn unique_name(name: &str, taken: &mut HashSet<String>) -> String {
    let mut candidate = name.to_owned();
    if taken.contains(&candidate) {
        let path = Path::new(name);
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
        let extension = path.extension().and_then(|e| e.to_str());
        let mut suffix = 2;
        loop {
            candidate = match extension {
                Some(ext) => format!("{stem}-{suffix}.{ext}"),
                None => format!("{stem}-{suffix}"),
            };
            if !taken.contains(&candidate) {
                break;
            }
            suffix += 1;
        }
    }
    taken.insert(candidate.clone());
    candidate
}

/// `destination/name`, suffixed ` 2`, ` 3`… when that path is taken.
fn unique_folder(destination: &Path, name: &str) -> PathBuf {
    let mut candidate = destination.join(name);
    let mut suffix = 2;
    while candidate.exists() {
        candidate = destination.join(format!("{name} {suffix}"));
        suffix += 1;
    }
    candidate
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOLDER: &str = "utter-dataset-2026-08-23";

    fn record(index: usize, audio: &str) -> DatasetRecord {
        DatasetRecord {
            audio: audio.into(),
            raw_transcript: format!("raw, {index}"),
            cleaned_text: format!("clean \"{index}\""),
            delivered_text: format!("clean \"{index}\""),
            total_ms: Some(index as i64 * 1000),
            ..DatasetRecord::new(
                &format!("0000000{index}-1234-5678-9abc-def012345678"),
                &format!("2026-08-23T12:30:4{index}Z"),
                "dictation",
            )
        }
    }

    /// A fresh folder for one test, removed when it ends.
    struct Temporary(PathBuf);

    impl Temporary {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("utter-dataset-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }

        fn folder(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::create_dir_all(&path).expect("folder");
            path
        }

        fn audio(&self, folder: &Path, name: &str, bytes: &str) -> PathBuf {
            let path = folder.join(name);
            std::fs::write(&path, bytes).expect("audio");
            path
        }
    }

    impl Drop for Temporary {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn contents(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(folder)
            .expect("readable")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn manifest(folder: &Path) -> Vec<DatasetRecord> {
        std::fs::read_to_string(folder.join("manifest.jsonl"))
            .expect("manifest")
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).expect("a row"))
            .collect()
    }

    #[test]
    fn two_records_with_their_recordings() {
        let t = Temporary::new("two");
        let first = t.audio(&t.0, "20260823-123045-aaaaaaaa.wav", "wav");
        let second = t.audio(&t.0, "20260823-123046-bbbbbbbb.wav", "wav");
        let out = t.folder("out");
        let items = [
            (record(1, "audio/20260823-123045-aaaaaaaa.wav"), Some(first)),
            (
                record(2, "audio/20260823-123046-bbbbbbbb.wav"),
                Some(second),
            ),
        ];
        let summary = write(&items, &out, FOLDER).expect("written");
        assert_eq!(
            summary,
            Summary {
                dictations: 2,
                recordings: 2,
                folder: out.join(FOLDER)
            }
        );
        let records = manifest(&summary.folder);
        assert_eq!(records.len(), 2);
        let csv = std::fs::read_to_string(summary.folder.join("manifest.csv")).expect("csv");
        assert_eq!(csv.lines().count(), 3);
        assert_eq!(
            csv.lines().next(),
            Some(dataset_record::csv_header().as_str())
        );
        assert_eq!(
            std::fs::read_to_string(summary.folder.join("README.md")).expect("readme"),
            dataset_record::readme()
        );
        for record in &records {
            assert!(
                summary.folder.join(&record.audio).is_file(),
                "{}",
                record.audio
            );
        }
        assert_eq!(contents(&out), [FOLDER], "no partial left behind");
    }

    #[test]
    fn a_missing_recording_still_exports_with_its_reason() {
        let t = Temporary::new("missing");
        let out = t.folder("out");
        let items = [
            (record(1, ""), None),
            (record(2, "audio/gone.wav"), Some(t.0.join("gone.wav"))),
        ];
        let summary = write(&items, &out, FOLDER).expect("written");
        assert_eq!(summary.recordings, 0);
        let records = manifest(&summary.folder);
        assert_eq!(records[0].audio, "");
        assert_eq!(
            records[0].audio_missing_reason.as_deref(),
            Some(NO_RECORDING_SAVED)
        );
        assert_eq!(records[1].audio, "");
        assert_eq!(
            records[1].audio_missing_reason.as_deref(),
            Some(RECORDING_DELETED)
        );
        assert!(contents(&summary.folder.join("audio")).is_empty());
    }

    #[test]
    fn two_recordings_of_one_name_both_arrive() {
        let t = Temporary::new("duplicate");
        let out = t.folder("out");
        let first = t.audio(&t.0, "one.wav", "first");
        let other = t.folder("other");
        let second = t.audio(&other, "one.wav", "second");
        let items = [
            (record(1, "audio/one.wav"), Some(first)),
            (record(2, "audio/one.wav"), Some(second)),
        ];
        let summary = write(&items, &out, FOLDER).expect("written");
        let audio: Vec<String> = manifest(&summary.folder)
            .into_iter()
            .map(|r| r.audio)
            .collect();
        assert_eq!(audio, ["audio/one.wav", "audio/one-2.wav"]);
        assert_eq!(
            contents(&summary.folder.join("audio")),
            ["one-2.wav", "one.wav"]
        );
        assert_eq!(
            std::fs::read_to_string(summary.folder.join("audio/one-2.wav")).expect("second"),
            "second"
        );
    }

    #[test]
    fn a_second_export_is_suffixed() {
        let t = Temporary::new("second");
        let out = t.folder("out");
        let source = t.audio(&t.0, "one.wav", "wav");
        let items = [(record(1, "audio/one.wav"), Some(source))];
        let name = |s: Summary| {
            s.folder
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
        };
        assert_eq!(
            name(write(&items, &out, FOLDER).expect("1")).as_deref(),
            Some(FOLDER)
        );
        assert_eq!(
            name(write(&items, &out, FOLDER).expect("2")),
            Some(format!("{FOLDER} 2"))
        );
        assert_eq!(
            name(write(&items, &out, FOLDER).expect("3")),
            Some(format!("{FOLDER} 3"))
        );
    }

    #[test]
    fn nothing_to_export_writes_nothing() {
        let t = Temporary::new("empty");
        let out = t.folder("out");
        assert_eq!(write(&[], &out, FOLDER), Err(WriteError::NoRecords));
        assert!(contents(&out).is_empty());
    }

    /// A recording that cannot be read part way through.
    #[cfg(unix)]
    #[test]
    fn a_failure_leaves_nothing_behind() {
        use std::os::unix::fs::PermissionsExt;
        let t = Temporary::new("failure");
        let out = t.folder("out");
        let readable = t.audio(&t.0, "one.wav", "wav");
        let unreadable = t.audio(&t.0, "two.wav", "wav");
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000))
            .expect("permissions");
        let items = [
            (record(1, "audio/one.wav"), Some(readable)),
            (record(2, "audio/two.wav"), Some(unreadable.clone())),
        ];
        let result = write(&items, &out, FOLDER);
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o644))
            .expect("permissions");
        assert!(matches!(result, Err(WriteError::Write(_))), "{result:?}");
        assert!(contents(&out).is_empty());
    }
}
