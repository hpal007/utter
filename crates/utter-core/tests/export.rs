//! The training export's checks: rows conform to
//! `formats/dataset-record.schema.json`, whose columns, order, types and meanings
//! match the README.

#[path = "support/schema_check.rs"]
mod schema_check;

use serde_json::Value;
use utter_core::export::dataset_record::{
    self, COLUMNS, DatasetRecord, NO_RECORDING_SAVED, RECORDING_DELETED, Recording,
};
use utter_core::history::item::Item;
use utter_core::models::engine_label;

/// 2026-08-23 12:30:45 UTC.
const MOMENT_MS: i64 = 1_787_488_245_000;

/// An engine label with spaces, parentheses and a colon in one value.
fn fallback_engine() -> String {
    engine_label::after_failed(
        engine_label::LOCAL,
        &engine_label::cloud("groq", "whisper-large-v3"),
    )
}

/// Every CSV hazard in one row: a comma, a quote, a newline, a carriage return, and both kinds of
/// edge whitespace.
fn awkward() -> DatasetRecord {
    DatasetRecord {
        audio: "audio/a.wav".into(),
        audio_seconds: Some(2.5),
        raw_transcript: "one, two".into(),
        cleaned_text: "say \"hi\"".into(),
        delivered_text: "line one\nline two".into(),
        final_text_is_raw: true,
        transform_name: Some("Polish".into()),
        selected_text: Some("trailing ".into()),
        app: Some("  Notes".into()),
        bundle_id: Some("com.apple.Notes".into()),
        failed: true,
        failure_reason: Some("Error: broke\r\n".into()),
        context_ms: Some(12),
        transcription_ms: Some(340),
        transcription_engine: Some(fallback_engine()),
        cleanup_ms: Some(900),
        cleanup_engine: Some(engine_label::LOCAL.into()),
        delivery_ms: Some(20),
        total_ms: Some(3456),
        ..DatasetRecord::new("id-1", "2026-08-23T12:30:45Z", "dictation")
    }
}

fn sparse() -> DatasetRecord {
    DatasetRecord::new("x", "2026-08-23T12:30:45Z", "dictation")
}

fn item() -> Item {
    Item {
        id: "4F2A1C9D-1234-5678-9ABC-DEF012345678".into(),
        recorded_ms: MOMENT_MS,
        raw_transcript: "kal milte hain".into(),
        cleaned_text: "Kal milte hain.".into(),
        delivered_text: Some("Kal milte hain.".into()),
        failure_reason: None,
        transcription_ms: Some(300),
        transcription_engine: Some(engine_label::local_model("nemotron-3.5-1120ms")),
        cleanup_ms: Some(200),
        cleanup_engine: Some(engine_label::local_file("cleanup.gguf")),
        delivery_ms: Some(5),
        language: Some("hi-Latn".into()),
        language_source: Some("detected".into()),
        audio_file: Some("4F2A1C9D-1234-5678-9ABC-DEF012345678.wav".into()),
        app: Some("Microsoft Teams".into()),
        bundle_id: Some("ms-teams.exe".into()),
        context_ms: Some(12),
        delivery_outcome: Some("landed".into()),
        ..Item::default()
    }
}

fn index(column: &str) -> usize {
    dataset_record::columns()
        .iter()
        .position(|c| *c == column)
        .expect("a column")
}

fn json(record: &DatasetRecord) -> Value {
    serde_json::from_str(&record.json_line()).expect("a JSON line")
}

/// Minimal RFC 4180 reader.
fn parse_csv(row: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = row.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    current.push('"');
                    chars.next();
                } else {
                    in_quotes = false;
                }
            } else {
                current.push(c);
            }
        } else if c == '"' {
            in_quotes = true;
        } else if c == ',' {
            fields.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    fields.push(current);
    fields
}

#[test]
fn rows_conform_to_the_schema_and_the_readme_matches_it() {
    let schema = schema_check::load("dataset-record.schema.json");
    let required: Vec<&str> = schema["required"]
        .as_array()
        .expect("required")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(required, dataset_record::columns(), "schema column order");
    for (name, kind, meaning) in COLUMNS {
        let rule = &schema["properties"][*name];
        assert_eq!(
            &schema_check::types(rule).join(" \\| "),
            kind,
            "type of {name}"
        );
        assert_eq!(
            rule["description"].as_str(),
            Some(*meaning),
            "meaning of {name}"
        );
    }

    let built = dataset_record::record_for(&item(), Recording::Present { seconds: Some(2.0) });
    for (name, record) in [
        ("awkward", awkward()),
        ("sparse", sparse()),
        ("built", built),
    ] {
        assert_eq!(
            schema_check::problems(&json(&record), &schema),
            Vec::<String>::new(),
            "{name} conforms"
        );
    }
    let wrong_kind = DatasetRecord::new("x", "2026-08-23T12:30:45Z", "dictated");
    assert_eq!(schema_check::problems(&json(&wrong_kind), &schema).len(), 1);
    let bad_time = DatasetRecord {
        audio: "a.wav".into(),
        ..DatasetRecord::new("x", "2026-08-23 12:30", "dictation")
    };
    assert_eq!(schema_check::problems(&json(&bad_time), &schema).len(), 2);
}

#[test]
fn columns_in_order() {
    assert_eq!(
        dataset_record::columns(),
        [
            "id",
            "timestamp",
            "kind",
            "audio",
            "audio_missing_reason",
            "audio_seconds",
            "raw_transcript",
            "cleaned_text",
            "delivered_text",
            "final_text_is_raw",
            "transform_name",
            "selected_text",
            "app",
            "bundle_id",
            "failed",
            "failure_reason",
            "context_ms",
            "transcription_ms",
            "transcription_engine",
            "cleanup_ms",
            "cleanup_engine",
            "delivery_ms",
            "total_ms",
            "language",
            "language_source",
            "corrected_text"
        ]
    );
    assert_eq!(
        dataset_record::csv_header(),
        dataset_record::columns().join(",")
    );
    assert_eq!(
        parse_csv(&dataset_record::csv_header()).len(),
        COLUMNS.len()
    );
    // The JSON line's keys come in the same order.
    let line = sparse().json_line();
    let positions: Vec<usize> = dataset_record::columns()
        .iter()
        .map(|c| line.find(&format!("\"{c}\":")).expect("key present"))
        .collect();
    assert!(positions.windows(2).all(|w| w[0] < w[1]), "{line}");
}

#[test]
fn csv_quoting() {
    let row = awkward().csv_row();
    let fields = parse_csv(&row);
    assert_eq!(fields.len(), COLUMNS.len());
    assert!(row.starts_with("id-1,2026-08-23T12:30:45Z,dictation,audio/a.wav,"));
    assert!(row.contains("\"one, two\""));
    assert!(row.contains("\"say \"\"hi\"\"\""));
    assert!(row.contains("\"line one\nline two\""));
    assert!(row.contains("\"  Notes\""));
    assert!(row.contains("\"trailing \""));
    assert_eq!(fields[index("raw_transcript")], "one, two");
    assert_eq!(fields[index("cleaned_text")], "say \"hi\"");
    assert_eq!(fields[index("delivered_text")], "line one\nline two");
    assert_eq!(fields[index("app")], "  Notes");
    assert_eq!(fields[index("selected_text")], "trailing ");
    assert_eq!(fields[index("failure_reason")], "Error: broke\r\n");
    assert_eq!(fields[index("final_text_is_raw")], "true");
    assert_eq!(fields[index("failed")], "true");
    assert_eq!(fields[index("audio_seconds")], "2.5");
    assert_eq!(fields[index("total_ms")], "3456");
    let whole = DatasetRecord {
        audio_seconds: Some(3.0),
        ..sparse()
    };
    assert_eq!(parse_csv(&whole.csv_row())[index("audio_seconds")], "3.0");
}

#[test]
fn json_line() {
    let line = awkward().json_line();
    assert!(!line.contains(['\n', '\r']), "one line");
    assert!(line.contains("audio/a.wav"), "slashes unescaped");
    let decoded: DatasetRecord = serde_json::from_str(&line).expect("decodes");
    assert_eq!(decoded, awkward());
}

#[test]
fn nulls() {
    let record = sparse();
    let line = record.json_line();
    let object = json(&record);
    let keys: Vec<&str> = object
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    let mut expected = dataset_record::columns();
    expected.sort_unstable();
    let mut keys = keys;
    keys.sort_unstable();
    assert_eq!(keys, expected, "every column present");
    let fields = parse_csv(&record.csv_row());
    for column in [
        "audio_missing_reason",
        "audio_seconds",
        "transform_name",
        "selected_text",
        "app",
        "bundle_id",
        "failure_reason",
        "context_ms",
        "transcription_ms",
        "transcription_engine",
        "cleanup_ms",
        "cleanup_engine",
        "delivery_ms",
        "total_ms",
        "language",
        "language_source",
        "corrected_text",
    ] {
        assert!(line.contains(&format!("\"{column}\":null")), "{column}");
        assert_eq!(fields[index(column)], "", "{column}");
    }
}

#[test]
fn engines() {
    assert_eq!(index("transcription_engine"), index("transcription_ms") + 1);
    assert_eq!(index("cleanup_engine"), index("cleanup_ms") + 1);
    let row = awkward().csv_row();
    let fields = parse_csv(&row);
    assert!(
        row.contains(&format!(",{},", fallback_engine())),
        "unquoted"
    );
    assert_eq!(fields[index("transcription_engine")], fallback_engine());
    assert_eq!(fields[index("cleanup_engine")], engine_label::LOCAL);
    let line = awkward().json_line();
    assert!(line.contains(&format!(
        "\"transcription_engine\":\"{}\"",
        fallback_engine()
    )));
    let skipped = DatasetRecord {
        cleanup_engine: Some(engine_label::NONE.into()),
        ..sparse()
    };
    assert_eq!(
        parse_csv(&skipped.csv_row())[index("cleanup_engine")],
        engine_label::NONE
    );
    let readme = dataset_record::readme();
    for label in [engine_label::LOCAL, engine_label::NONE, &fallback_engine()] {
        assert!(readme.contains(&format!("`{label}`")), "{label}");
    }
}

#[test]
fn setting_audio() {
    let cleared = awkward().with_audio("", Some(RECORDING_DELETED));
    assert_eq!(cleared.audio, "");
    assert_eq!(
        cleared.audio_missing_reason.as_deref(),
        Some(RECORDING_DELETED)
    );
    assert_eq!(cleared.with_audio("audio/a.wav", None), awkward());
    assert_eq!(awkward().export_audio_name("source.wav"), "a.wav");
    assert_eq!(sparse().export_audio_name("source.wav"), "source.wav");
}

#[test]
fn names() {
    assert_eq!(
        dataset_record::iso_timestamp(MOMENT_MS),
        "2026-08-23T12:30:45Z"
    );
    assert_eq!(
        dataset_record::audio_file_name("4F2A1C9D-1234-5678-9ABC-DEF012345678", MOMENT_MS),
        "20260823-123045-4f2a1c9d.wav"
    );
    assert_eq!(
        dataset_record::dataset_folder_name(MOMENT_MS),
        "utter-dataset-2026-08-23"
    );
    assert_eq!(dataset_record::iso_timestamp(0), "1970-01-01T00:00:00Z");
    assert_eq!(
        dataset_record::iso_timestamp(951_782_399_000),
        "2000-02-28T23:59:59Z"
    );
    assert_eq!(
        dataset_record::iso_timestamp(951_868_800_000),
        "2000-03-01T00:00:00Z"
    );
}

#[test]
fn readme() {
    let readme = dataset_record::readme();
    for column in dataset_record::columns() {
        assert!(readme.contains(&format!("| `{column}` |")), "{column}");
    }
    for file in ["audio/", "manifest.jsonl", "manifest.csv", "README.md"] {
        assert!(readme.contains(file), "{file}");
    }
    assert!(readme.contains(NO_RECORDING_SAVED));
    assert!(readme.contains(RECORDING_DELETED));
}

/// Delivered text is what was pasted, and the total is latency, not speech.
#[test]
fn a_history_row_becomes_a_dataset_row() {
    let record = dataset_record::record_for(&item(), Recording::Present { seconds: Some(2.0) });
    assert_eq!(record.id, "4F2A1C9D-1234-5678-9ABC-DEF012345678");
    assert_eq!(record.timestamp, "2026-08-23T12:30:45Z");
    assert_eq!(record.kind, "dictation");
    assert_eq!(record.audio, "audio/20260823-123045-4f2a1c9d.wav");
    assert_eq!(record.audio_missing_reason, None);
    assert_eq!(record.delivered_text, "Kal milte hain.");
    assert_eq!(record.total_ms, Some(517));
    assert!(!record.failed);
    assert_eq!(record.app.as_deref(), Some("Microsoft Teams"));
    assert_eq!(record.bundle_id.as_deref(), Some("ms-teams.exe"));
    assert_eq!(record.context_ms, Some(12));

    let undelivered = Item {
        recorded_ms: dataset_record::DELIVERED_TEXT_COLUMN_ADDED_MS,
        delivered_text: None,
        failure_reason: Some("Error: The text could not be pasted.".into()),
        context_ms: None,
        transcription_ms: None,
        cleanup_ms: None,
        delivery_ms: None,
        ..item()
    };
    let record = dataset_record::record_for(&undelivered, Recording::NotSaved);
    assert_eq!(record.delivered_text, "");
    assert!(record.failed);
    assert_eq!(record.total_ms, None);
    assert_eq!(record.audio, "");
    assert_eq!(
        record.audio_missing_reason.as_deref(),
        Some(NO_RECORDING_SAVED)
    );
    let record = dataset_record::record_for(&item(), Recording::Deleted);
    assert_eq!(
        record.audio_missing_reason.as_deref(),
        Some(RECORDING_DELETED)
    );
}

/// A failure exports as its status, "Error: " and the reason, however the row stored it.
#[test]
fn a_failure_exports_with_the_error_prefix() {
    for stored in ["Rate limited", "Error: Rate limited"] {
        let failed = Item {
            failure_reason: Some(stored.into()),
            ..item()
        };
        let record = dataset_record::record_for(&failed, Recording::NotSaved);
        assert_eq!(
            record.failure_reason.as_deref(),
            Some("Error: Rate limited")
        );
    }
}

/// Delivered text is the stored string, empty when nothing was delivered, and for a row from
/// before the column the cleaned text.
#[test]
fn delivered_text_falls_back_for_older_rows() {
    let row = |at: i64, delivered: Option<&str>| Item {
        recorded_ms: at,
        delivered_text: delivered.map(str::to_owned),
        ..item()
    };
    let added = dataset_record::DELIVERED_TEXT_COLUMN_ADDED_MS;
    assert_eq!(
        dataset_record::delivered_text(&row(added + 86_400_000, Some(" clean."))),
        " clean."
    );
    assert_eq!(
        dataset_record::delivered_text(&row(added + 86_400_000, None)),
        ""
    );
    assert_eq!(
        dataset_record::delivered_text(&row(added - 86_400_000, None)),
        "Kal milte hain."
    );
}
