//! Fixture functions for the app module (see tests/fixtures.rs).

use super::Check;
use serde_json::{Map, Value};
use utter_core::app::counts::Counts;

pub const CHECKS: &[(&str, &str, Check)] = &[
    ("counts.json", "record", record),
    ("counts.json", "sorted", sorted),
];

fn record(input: &Value) -> Value {
    let mut counts = Counts::default();
    for record in input["records"].as_array().into_iter().flatten() {
        counts.record(
            record["key"].as_str().unwrap_or_default(),
            record["by"].as_i64().unwrap_or(1),
        );
    }
    let by_key: Map<String, Value> = counts
        .by_key
        .into_iter()
        .map(|(k, v)| (k, v.into()))
        .collect();
    by_key.into()
}

fn sorted(input: &Value) -> Value {
    let mut counts = Counts::default();
    for (key, count) in input["byKey"].as_object().into_iter().flatten() {
        counts.record(key, count.as_i64().unwrap_or_default());
    }
    counts
        .sorted()
        .into_iter()
        .map(|(k, _)| Value::from(k))
        .collect()
}
