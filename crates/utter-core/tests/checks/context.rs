//! Fixture functions for the context module (see tests/fixtures.rs).

use super::Check;
use serde_json::{Value, json};
use utter_core::context::proper_noun_filter;
use utter_core::context::{cursor_window, dictation_join};

pub const CHECKS: &[(&str, &str, Check)] = &[
    ("cursor-window.json", "around", around),
    ("dictation-join.json", "join", join),
    ("proper-noun-filter.json", "isNameLike", is_name_like),
    ("proper-noun-filter.json", "candidates", candidates),
];

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|list| list.iter().map(|s| text(s).to_owned()).collect())
        .unwrap_or_default()
}

fn around(input: &Value) -> Value {
    let int = |key: &str| input[key].as_i64().unwrap_or(0);
    let (before, after) = cursor_window::around(
        text(&input["text"]),
        int("location"),
        int("length"),
        int("bound"),
    );
    json!({ "before": before, "after": after })
}

fn join(input: &Value) -> Value {
    dictation_join::join(
        text(&input["dictated"]),
        text(&input["before"]),
        text(&input["after"]),
        &strings(&input["properNouns"]),
    )
    .into()
}

fn is_name_like(input: &Value) -> Value {
    proper_noun_filter::is_name_like(text(input)).into()
}

fn candidates(input: &Value) -> Value {
    let limit = input["limit"].as_u64().map(|n| n as usize);
    json!(proper_noun_filter::candidates(
        &strings(&input["strings"]),
        limit
    ))
}
