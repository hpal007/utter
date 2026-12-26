//! Fixture functions for the meetings module (see tests/fixtures.rs).

use super::Check;
use serde_json::{Value, json};
use utter_core::meetings::notes::{self, NoteLine};

pub const CHECKS: &[(&str, &str, Check)] = &[
    ("meeting-notes.json", "lines", lines),
    ("meeting-notes.json", "timed", timed),
    ("meeting-notes.json", "cleanFilled", clean_filled),
];

fn lines(input: &Value) -> Value {
    notes::lines(input.as_str().unwrap_or_default()).into()
}

fn timed(input: &Value) -> Value {
    let previous: Vec<NoteLine> = input["previous"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|line| NoteLine {
            text: line["text"].as_str().unwrap_or_default().to_owned(),
            at: line["at"].as_f64(),
            filled: line["filled"].as_str().map(str::to_owned),
        })
        .collect();
    notes::timed(
        input["notes"].as_str().unwrap_or_default(),
        &previous,
        input["now"].as_f64(),
    )
    .into_iter()
    .map(|line| json!({"text": line.text, "at": line.at, "filled": line.filled}))
    .collect()
}

fn clean_filled(input: &Value) -> Value {
    notes::clean_filled(input.as_str().unwrap_or_default()).into()
}
