//! One dictation flattened for training, in the dataset format
//! (`formats/dataset-record.schema.json`), and the rules that turn a History row into one.

use crate::history::item::{Item, failure_status};
use crate::time::Civil;
use crate::unicode_text;
use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;

/// One row of `manifest.jsonl`: every key on every line, nulls included, in the schema's order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatasetRecord {
    pub id: String,
    pub timestamp: String,
    pub kind: String,
    pub audio: String,
    pub audio_missing_reason: Option<String>,
    pub audio_seconds: Option<f64>,
    pub raw_transcript: String,
    pub cleaned_text: String,
    pub delivered_text: String,
    pub final_text_is_raw: bool,
    pub transform_name: Option<String>,
    pub selected_text: Option<String>,
    pub app: Option<String>,
    pub bundle_id: Option<String>,
    pub failed: bool,
    pub failure_reason: Option<String>,
    pub context_ms: Option<i64>,
    pub transcription_ms: Option<i64>,
    pub transcription_engine: Option<String>,
    pub cleanup_ms: Option<i64>,
    pub cleanup_engine: Option<String>,
    pub delivery_ms: Option<i64>,
    pub total_ms: Option<i64>,
    pub language: Option<String>,
    pub language_source: Option<String>,
    pub corrected_text: Option<String>,
}

/// Why a row carries no recording: none was kept.
pub const NO_RECORDING_SAVED: &str = "no recording saved";
/// Why a row carries no recording: it was kept, and is gone.
pub const RECORDING_DELETED: &str = "recording deleted";

/// Each column's name, type and meaning, in order: the README's table, and word for word the
/// schema's `type` and `description`.
pub const COLUMNS: &[(&str, &str, &str)] = &[
    (
        "id",
        "string",
        "Stable identifier for the dictation, unchanged across exports.",
    ),
    (
        "timestamp",
        "string",
        "When the dictation was recorded, ISO 8601 in UTC.",
    ),
    ("kind", "string", "`dictation`, `rewrite` or `transform`."),
    (
        "audio",
        "string",
        "Path to the recording relative to this folder, empty when there is none.",
    ),
    (
        "audio_missing_reason",
        "string \\| null",
        "Why `audio` is empty: `no recording saved` or `recording deleted`.",
    ),
    (
        "audio_seconds",
        "number \\| null",
        "Length of the recording in seconds.",
    ),
    (
        "raw_transcript",
        "string",
        "What the speech model returned, before any cleanup.",
    ),
    (
        "cleaned_text",
        "string",
        "What the language model made of the transcript.",
    ),
    (
        "delivered_text",
        "string",
        "The text actually typed into the app, empty when nothing was delivered.",
    ),
    (
        "final_text_is_raw",
        "boolean",
        "True when the person undid the AI edit, so the raw transcript was delivered.",
    ),
    (
        "transform_name",
        "string \\| null",
        "Name of the Transform that produced this row.",
    ),
    (
        "selected_text",
        "string \\| null",
        "The text a rewrite or transform was given to work on.",
    ),
    (
        "app",
        "string \\| null",
        "Name of the app the text was delivered to.",
    ),
    (
        "bundle_id",
        "string \\| null",
        "Bundle identifier of that app.",
    ),
    (
        "failed",
        "boolean",
        "True when the dictation did not complete.",
    ),
    (
        "failure_reason",
        "string \\| null",
        "What went wrong, in the provider's own words.",
    ),
    (
        "context_ms",
        "integer \\| null",
        "Milliseconds spent gathering context around the cursor.",
    ),
    (
        "transcription_ms",
        "integer \\| null",
        "Milliseconds spent turning audio into text.",
    ),
    (
        "transcription_engine",
        "string \\| null",
        "What produced the transcript: `local` on this Mac, `groq:whisper-large-v3` in the cloud, `groq:whisper-large-v3 (after local failed)` when the cloud took over after an on-device attempt threw, or `none` when the stage did not run. Null on dictations recorded before local mode.",
    ),
    (
        "cleanup_ms",
        "integer \\| null",
        "Milliseconds spent cleaning the transcript up.",
    ),
    (
        "cleanup_engine",
        "string \\| null",
        "What produced the cleaned text, in the same words as `transcription_engine`. A `(after <source> failed)` marker names the source whose request failed first, so `server@127.0.0.1:8888|qwen3-8b (after cloud failed)` is the fallback server having cleaned it up after the cloud provider could not; `none (after cloud failed)` is cleanup attempted and delivered nothing, and plain `none` is cleanup skipped or undone. Null on dictations recorded before local mode.",
    ),
    (
        "delivery_ms",
        "integer \\| null",
        "Milliseconds spent writing the text into the app.",
    ),
    (
        "total_ms",
        "integer \\| null",
        "The four stage timings above added up: the end-to-end figure History and Insights show.",
    ),
    (
        "language",
        "string \\| null",
        "BCP-47 tag of the language spoken: `en`, `hi`, or `hi-Latn` for Hindi in Latin letters. Null on dictations recorded before it existed and when nothing could tell.",
    ),
    (
        "language_source",
        "string \\| null",
        "Where `language` came from: `provider` (the transcription service reported it), `setting` (the Spoken Language setting was pinned), or `detected` (a script test over the transcript, so `en` there means Latin script and may be romanized Hindi).",
    ),
    (
        "corrected_text",
        "string \\| null",
        "The text as the person corrected it in History, a human-verified pair with `raw_transcript`. Null unless they did.",
    ),
];

impl DatasetRecord {
    /// A row with only what every row has; the rest empty or null.
    pub fn new(id: &str, timestamp: &str, kind: &str) -> Self {
        Self {
            id: id.into(),
            timestamp: timestamp.into(),
            kind: kind.into(),
            audio: String::new(),
            audio_missing_reason: None,
            audio_seconds: None,
            raw_transcript: String::new(),
            cleaned_text: String::new(),
            delivered_text: String::new(),
            final_text_is_raw: false,
            transform_name: None,
            selected_text: None,
            app: None,
            bundle_id: None,
            failed: false,
            failure_reason: None,
            context_ms: None,
            transcription_ms: None,
            transcription_engine: None,
            cleanup_ms: None,
            cleanup_engine: None,
            delivery_ms: None,
            total_ms: None,
            language: None,
            language_source: None,
            corrected_text: None,
        }
    }

    /// A copy pointing at a different recording, or at none with a reason.
    pub fn with_audio(&self, path: &str, missing_reason: Option<&str>) -> Self {
        Self {
            audio: path.into(),
            audio_missing_reason: missing_reason.map(str::to_owned),
            ..self.clone()
        }
    }

    /// The recording's name in the export: the row's own, else the source file's.
    pub fn export_audio_name<'a>(&'a self, source_file_name: &'a str) -> &'a str {
        match self.audio.rsplit('/').next() {
            Some(name) if !name.is_empty() => name,
            _ => source_file_name,
        }
    }

    /// One line of `manifest.jsonl`, slashes unescaped.
    pub fn json_line(&self) -> String {
        serde_json::to_string(self).expect("a record always serializes")
    }

    /// One line of `manifest.csv`, RFC 4180 quoted.
    pub fn csv_row(&self) -> String {
        let int = |v: Option<i64>| v.map(|n| n.to_string());
        let fields: [Option<String>; 26] = [
            Some(self.id.clone()),
            Some(self.timestamp.clone()),
            Some(self.kind.clone()),
            Some(self.audio.clone()),
            self.audio_missing_reason.clone(),
            // Always with a decimal point: `2.5`, `3.0`.
            self.audio_seconds.map(|s| format!("{s:?}")),
            Some(self.raw_transcript.clone()),
            Some(self.cleaned_text.clone()),
            Some(self.delivered_text.clone()),
            Some(self.final_text_is_raw.to_string()),
            self.transform_name.clone(),
            self.selected_text.clone(),
            self.app.clone(),
            self.bundle_id.clone(),
            Some(self.failed.to_string()),
            self.failure_reason.clone(),
            int(self.context_ms),
            int(self.transcription_ms),
            self.transcription_engine.clone(),
            int(self.cleanup_ms),
            self.cleanup_engine.clone(),
            int(self.delivery_ms),
            int(self.total_ms),
            self.language.clone(),
            self.language_source.clone(),
            self.corrected_text.clone(),
        ];
        fields
            .iter()
            .map(|f| csv_field(f.as_deref()))
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// Every column name, in order.
pub fn columns() -> Vec<&'static str> {
    COLUMNS.iter().map(|(name, _, _)| *name).collect()
}

/// `manifest.csv`'s header row.
pub fn csv_header() -> String {
    columns().join(",")
}

/// An RFC 4180 field, quoted when it holds a quote, comma, newline or edge whitespace.
fn csv_field(value: Option<&str>) -> String {
    let Some(value) = value.filter(|v| !v.is_empty()) else {
        return String::new();
    };
    let edge = |g: Option<&str>| g.is_some_and(unicode_text::is_whitespace_character);
    let needs_quotes = value.contains(['"', ',', '\n', '\r'])
        || edge(value.graphemes(true).next())
        || edge(value.graphemes(true).next_back());
    if !needs_quotes {
        return value.to_owned();
    }
    format!("\"{}\"", value.replace('"', "\"\""))
}

// Names.

/// The UTC date and time of Unix milliseconds.
fn utc(ms: i64) -> Civil {
    Civil::from_seconds(ms.div_euclid(1000))
}

/// ISO 8601 in UTC, to the second: `2026-08-23T12:30:45Z`.
pub fn iso_timestamp(ms: i64) -> String {
    crate::time::iso8601(ms.div_euclid(1000))
}

/// A chronologically sortable recording name with an id prefix, in UTC:
/// `20260823-123045-4f2a1c9d.wav`.
pub fn audio_file_name(id: &str, ms: i64) -> String {
    let t = utc(ms);
    let prefix: String = id
        .chars()
        .filter(char::is_ascii_hexdigit)
        .map(|c| c.to_ascii_lowercase())
        .take(8)
        .collect();
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}-{prefix}.wav",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

/// The export's folder name, dated in UTC: `utter-dataset-2026-08-23`.
pub fn dataset_folder_name(ms: i64) -> String {
    format!("utter-dataset-{}", utc(ms).date())
}

// From History.

/// What became of a row's recording.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Recording {
    /// None was kept.
    NotSaved,
    /// It was kept and is no longer on disk.
    Deleted,
    /// On disk, this long.
    Present { seconds: Option<f64> },
}

/// When History began storing the delivered text (2026-09-01T00:00:00Z), in milliseconds.
pub const DELIVERED_TEXT_COLUMN_ADDED_MS: i64 = 1_788_220_800_000;

/// What was pasted: the stored string, empty when nothing was delivered. A row older than the
/// `delivered_text` column falls back to the text History shows.
pub fn delivered_text(item: &Item) -> String {
    match &item.delivered_text {
        Some(delivered) => delivered.clone(),
        None if item.recorded_ms < DELIVERED_TEXT_COLUMN_ADDED_MS => item.final_text().to_owned(),
        None => String::new(),
    }
}

/// A History row as a dataset row, with the person's Undo AI Edit and correction.
pub fn record_for(item: &Item, recording: Recording) -> DatasetRecord {
    let (audio, missing, seconds) = match recording {
        Recording::NotSaved => (String::new(), Some(NO_RECORDING_SAVED), None),
        Recording::Deleted => (String::new(), Some(RECORDING_DELETED), None),
        Recording::Present { seconds } => (
            format!("audio/{}", audio_file_name(&item.id, item.recorded_ms)),
            None,
            seconds,
        ),
    };
    DatasetRecord {
        audio,
        audio_missing_reason: missing.map(str::to_owned),
        audio_seconds: seconds,
        raw_transcript: item.raw_transcript.clone(),
        cleaned_text: item.cleaned_text.clone(),
        delivered_text: delivered_text(item),
        failed: item.failed(),
        failure_reason: item.failure_reason.as_deref().map(failure_status),
        app: item.app.clone(),
        bundle_id: item.bundle_id.clone(),
        context_ms: item.context_ms,
        transcription_ms: item.transcription_ms,
        transcription_engine: item.transcription_engine.clone(),
        cleanup_ms: item.cleanup_ms,
        cleanup_engine: item.cleanup_engine.clone(),
        delivery_ms: item.delivery_ms,
        total_ms: item.total_ms(),
        language: item.language.clone(),
        language_source: item.language_source.clone(),
        transform_name: item.transform_name.clone(),
        selected_text: item.selected_text.clone(),
        final_text_is_raw: item.final_text_is_raw,
        corrected_text: item.corrected_text.clone(),
        ..DatasetRecord::new(
            &item.id,
            &iso_timestamp(item.recorded_ms),
            item.intent.kind(),
        )
    }
}

// The README.

/// The export's `README.md`: the layout, then every column's type and meaning.
pub fn readme() -> String {
    let rows: Vec<String> = COLUMNS
        .iter()
        .map(|(name, kind, meaning)| format!("| `{name}` | {kind} | {meaning} |"))
        .collect();
    format!(
        "# Utter training dataset

One row per dictation this computer still holds. `manifest.jsonl` is canonical:
one JSON object per line, every key present on every line. `manifest.csv`
carries the same rows and the same columns in the same order, RFC 4180
quoted, as a convenience for spreadsheets.

## Layout

```
audio/            one WAV per dictation whose recording is still on disk
manifest.jsonl    one JSON object per line, keys as below
manifest.csv      the same rows with a header row
README.md         this file
```

`audio` is a path relative to this folder. It is empty when there is no
recording, and `audio_missing_reason` then says `{NO_RECORDING_SAVED}` or
`{RECORDING_DELETED}`. Missing values are `null` in JSONL and empty in CSV;
every reader must tolerate them, because entries recorded before a field
existed, or by an app that does not record it, have nothing to report.

## Columns

| Column | Type | Meaning |
| --- | --- | --- |
{}

Nothing here left this computer. Recordings and text are in the clear.",
        rows.join("\n")
    )
}
