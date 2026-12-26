//! Snapshots of every prompt the app can send (reference/guides/testing.md,
//! "Prompt rendering"): a change to one is reviewed, never silent.

use insta::assert_snapshot;
use serde_json::Value;
use utter_core::style::{AppCategory, ScriptPolicy, base_system_prompt, prompts};

/// `style-prompt.json`'s `baseSystemPrompt` cases, as (name, input).
fn base_cases() -> Vec<(String, Value)> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/style-prompt.json"
    );
    let text = std::fs::read_to_string(path).expect("style-prompt.json");
    let file: Value = serde_json::from_str(&text).expect("JSON");
    file["baseSystemPrompt"]
        .as_array()
        .expect("a list of cases")
        .iter()
        .map(|case| {
            let name = case["name"].as_str().expect("a name");
            (name.to_owned(), case["input"].clone())
        })
        .collect()
}

/// A snapshot name from a case name: lowercase words joined by `_`.
fn slug(name: &str) -> String {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("_")
}

fn base(input: &Value) -> String {
    base_system_prompt(
        ScriptPolicy::from_raw(input["script"].as_str().unwrap_or("")).unwrap_or_default(),
        input["transcript"].as_str().unwrap_or(""),
        AppCategory::from_raw(input["category"].as_str().unwrap_or("")).unwrap_or_default(),
    )
}

#[test]
fn base_system_prompts() {
    let cases = base_cases();
    assert_eq!(cases.len(), 7, "a new case needs its snapshot reviewed");
    for (name, input) in &cases {
        assert_snapshot!(format!("base_{}", slug(name)), base(input));
    }
}

#[test]
fn vocabulary() {
    assert_snapshot!(
        "vocabulary_terms",
        prompts::vocabulary::instruction(&["teck-stack", " Utter ", "", "Irena"])
            .expect("terms give a block")
    );
}

#[test]
fn meeting_user_message() {
    assert_snapshot!(
        "meeting_user_message",
        prompts::meeting::user_message(
            "Speaker 1: Can you send the table on Teams today?\nYou: Yes."
        )
    );
}

/// The prompts the app sends as they are.
#[test]
fn fixed_prompts() {
    assert_snapshot!("context", prompts::context::PROMPT);
    assert_snapshot!("snippet_marker_note", prompts::SNIPPET_MARKER_NOTE);
    assert_snapshot!("meeting_role", prompts::meeting::ROLE);
    assert_snapshot!("meeting_title", prompts::meeting::TITLE);
    assert_snapshot!("meeting_summary", prompts::meeting::SUMMARY);
    assert_snapshot!("meeting_combine", prompts::meeting::COMBINE);
    assert_snapshot!("meeting_questions", prompts::meeting::QUESTIONS);
    assert_snapshot!(
        "meeting_combine_questions",
        prompts::meeting::COMBINE_QUESTIONS
    );
    assert_snapshot!("meeting_gist", prompts::meeting::GIST);
    assert_snapshot!("meeting_tasks", prompts::meeting::TASKS);
    assert_snapshot!("meeting_notes", prompts::meeting::NOTES);
    assert_snapshot!("meeting_hinglish", prompts::meeting::HINGLISH);
}
