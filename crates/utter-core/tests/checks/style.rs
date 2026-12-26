//! Fixture functions for the style module (see tests/fixtures.rs).

use super::Check;
use serde_json::{Value, json};
use std::fs;
use utter_core::style::{
    AppCategory, CleanupLevel, ScriptPolicy, base_system_prompt, prompt_echo, prompts,
    structured_output, style_resolution,
};

pub const CHECKS: &[(&str, &str, Check)] = &[
    ("style-prompt.json", "storedLevel", stored_level),
    ("style-prompt.json", "category", category),
    ("style-windows.json", "category", category),
    ("style-prompt.json", "baseSystemPrompt", base_system),
    ("style-prompt.json", "vocabulary", vocabulary),
    ("script-policy.json", "applies", applies),
    ("prompt-echo.json", "stripFences", strip_fences),
    ("prompt-echo.json", "survives", survives),
    ("prompt-echo.json", "fenceName", fence_name),
    (
        "structured-output.json",
        "enumerationStart",
        enumeration_start,
    ),
    ("structured-output.json", "render", render),
    ("structured-output.json", "wordCount", word_count),
];

/// What `expected` stands for, for the two functions whose fixtures give it in another form:
/// prompt files to join, and the value filling `{{terms}}`.
pub const EXPECTED: &[(&str, &str, Check)] = &[
    ("style-prompt.json", "baseSystemPrompt", joined_prompt_files),
    ("style-prompt.json", "vocabulary", filled_vocabulary),
];

fn text(input: &Value) -> &str {
    input.as_str().unwrap_or("")
}

fn stored_level(input: &Value) -> Value {
    json!(CleanupLevel::stored(text(input)).map(CleanupLevel::as_str))
}

fn category(input: &Value) -> Value {
    json!(style_resolution::category(input.as_str()).as_str())
}

fn base_system(input: &Value) -> Value {
    let script = ScriptPolicy::from_raw(text(&input["script"])).unwrap_or(ScriptPolicy::Roman);
    let category = AppCategory::from_raw(text(&input["category"])).unwrap_or(AppCategory::Other);
    json!(base_system_prompt(
        script,
        text(&input["transcript"]),
        category,
    ))
}

fn vocabulary(input: &Value) -> Value {
    let terms: Vec<&str> = input
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    json!(prompts::vocabulary::instruction(&terms))
}

/// A prompt file's text, less its final newline, read from disk.
fn prompt_file(name: &str) -> String {
    let path = format!("{}/prompts/{name}.txt", env!("CARGO_MANIFEST_DIR"));
    let mut text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    text.pop();
    text
}

/// One part of an assembled prompt: a file's name, or `{file, leaveOut}` for
/// that file without the lines starting with each `leaveOut`.
fn expected_part(part: &Value) -> String {
    if let Some(name) = part.as_str() {
        return prompt_file(name);
    }
    let starts: Vec<&str> = part["leaveOut"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    prompt_file(text(&part["file"]))
        .split('\n')
        .filter(|line| !starts.iter().any(|s| line.starts_with(s)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn joined_prompt_files(expected: &Value) -> Value {
    let parts: Vec<String> = expected
        .as_array()
        .map(|a| a.iter().map(expected_part).collect())
        .unwrap_or_default();
    json!(parts.join("\n\n"))
}

fn filled_vocabulary(expected: &Value) -> Value {
    json!(
        expected
            .as_str()
            .map(|terms| prompt_file("vocabulary").replace("{{terms}}", terms))
    )
}

fn applies(input: &Value) -> Value {
    json!(ScriptPolicy::applies(text(input)))
}

fn strip_fences(input: &Value) -> Value {
    json!(prompt_echo::strip_fences(text(input)))
}

fn survives(input: &Value) -> Value {
    json!(prompt_echo::survives(text(input)))
}

fn fence_name(input: &Value) -> Value {
    json!(prompt_echo::fence_name(text(input)))
}

/// Split at single spaces, empty pieces dropped.
fn enumeration_start(input: &Value) -> Value {
    let words: Vec<&str> = text(input).split(' ').filter(|w| !w.is_empty()).collect();
    json!(structured_output::enumeration_start(&words))
}

fn render(input: &Value) -> Value {
    json!(structured_output::render(text(input)))
}

fn word_count(input: &Value) -> Value {
    json!(structured_output::word_count(text(input)))
}
