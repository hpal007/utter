//! A Words export imports and exports back byte for byte, and what Utter
//! writes passes `formats/dictionary-export.schema.json`.
//!
//! `tests/data/utter-words-export*.json` hold a learned word with heard forms, a replacement,
//! Devanagari, every JSON escape and a snippet with a URL.

#[path = "support/schema_check.rs"]
mod schema_check;

use utter_core::dictionary::Id;
use utter_core::dictionary::export::{self, Document};

fn data(name: &str) -> String {
    let path = format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Imported into an empty dictionary, then exported: the same bytes.
fn round_trip(name: &str) {
    let original = data(name);
    let incoming = export::decode(&original, 0).expect("an export");
    let merged = export::merge(
        &Document::default(),
        incoming,
        || panic!("every id in the file is kept"),
        0,
    )
    .expect("version 2");
    let written = export::encode(&merged.document.entries, &merged.document.snippets);
    assert_eq!(written, original, "{name} changed on the way through");
}

#[test]
fn an_export_comes_back_unchanged() {
    round_trip("utter-words-export.json");
}

#[test]
fn an_empty_export_comes_back_unchanged() {
    round_trip("utter-words-export-empty.json");
}

#[test]
fn what_utter_writes_passes_the_schema() {
    let schema = schema_check::load("dictionary-export.schema.json");
    let document = export::decode(&data("utter-words-export.json"), 0).expect("an export");
    let written = export::encode(&document.entries, &document.snippets);
    let value: serde_json::Value = serde_json::from_str(&written).expect("JSON");
    assert_eq!(
        schema_check::problems(&value, &schema),
        Vec::<String>::new()
    );
}

/// An old export of a renamed entry is added with its own id.
#[test]
fn an_import_never_duplicates_an_id() {
    let text = data("utter-words-export.json");
    let mut current = export::decode(&text, 0).expect("an export");
    current.entries[0].word = "Velmora Capital".into();
    let merged = export::merge(
        &current,
        export::decode(&text, 0).expect("an export"),
        || Id("NEW".into()),
        0,
    )
    .expect("merge");
    assert_eq!((merged.added, merged.updated), (1, 5));
    let ids: std::collections::HashSet<&Id> =
        merged.document.entries.iter().map(|e| &e.id).collect();
    assert_eq!(ids.len(), merged.document.entries.len());
}
