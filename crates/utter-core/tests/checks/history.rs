//! Fixture checks for History's edit vector, search, spelling folds and Devanagari reading
//! (run by tests/fixtures.rs).

use super::Check;
use serde_json::{Value, json};
use utter_core::history::edit_vector::EditVector;
use utter_core::history::item::{Item, Row};
use utter_core::history::search::{self, SpellingIndex};
use utter_core::history::{devanagari_roman, spelling_fold};

pub const CHECKS: &[(&str, &str, Check)] = &[
    ("edit-vector.json", "describe", describe),
    ("edit-vector.json", "parse", parse),
    ("history-search.json", "filter", filter),
    ("spelling-fold.json", "collapse", collapse),
    ("spelling-fold.json", "phonetic", phonetic),
    ("devanagari-roman.json", "roman", roman),
];

fn count(input: &Value, key: &str) -> i64 {
    input[key].as_i64().unwrap_or_default()
}

fn counts(vector: EditVector) -> Value {
    json!({
        "matched": vector.matched,
        "substituted": vector.substituted,
        "deleted": vector.deleted,
        "inserted": vector.inserted,
    })
}

fn describe(input: &Value) -> Value {
    let vector = EditVector {
        matched: count(input, "matched"),
        substituted: count(input, "substituted"),
        deleted: count(input, "deleted"),
        inserted: count(input, "inserted"),
    };
    json!({
        "serialized": vector.serialized(),
        "deliveredTokens": vector.delivered_tokens(),
        "editedFraction": vector.edited_fraction(),
        "isUntouched": vector.is_untouched(),
    })
}

fn parse(input: &Value) -> Value {
    EditVector::parse(input.as_str().unwrap_or_default()).map_or(Value::Null, counts)
}

/// Each row's name is stored as its id, which search reads only to cache folds.
fn filter(input: &Value) -> Value {
    let rows: Vec<Row> = input["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| {
            let text = |key: &str| row[key].as_str().unwrap_or_default().to_owned();
            Row::new(Item {
                id: text("name"),
                recorded_ms: 0,
                raw_transcript: text("raw"),
                cleaned_text: text("cleaned"),
                ..Item::default()
            })
        })
        .collect();
    let query = input["query"].as_str().unwrap_or_default();
    search::filter(&rows, query, &mut SpellingIndex::default())
        .into_iter()
        .map(|row| Value::from(row.item.id.clone()))
        .collect()
}

fn collapse(input: &Value) -> Value {
    spelling_fold::collapse(input.as_str().unwrap_or_default()).into()
}

fn phonetic(input: &Value) -> Value {
    spelling_fold::phonetic(input.as_str().unwrap_or_default()).into()
}

fn roman(input: &Value) -> Value {
    devanagari_roman::roman(input.as_str().unwrap_or_default()).into()
}
