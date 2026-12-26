//! Fixture functions for the diff module (see tests/fixtures.rs).

use super::Check;
use serde_json::{Value, json};
use utter_core::diff::word_diff;

pub const CHECKS: &[(&str, &str, Check)] = &[("word-diff.json", "segments", segments)];

fn old_and_new(input: &Value) -> (&str, &str) {
    (
        input["old"].as_str().unwrap_or_default(),
        input["new"].as_str().unwrap_or_default(),
    )
}

fn segments(input: &Value) -> Value {
    let (old, new) = old_and_new(input);
    word_diff::segments(old, new)
        .into_iter()
        .map(|segment| json!({ "kind": segment.kind.as_str(), "text": segment.text }))
        .collect()
}
