//! Activity inference for cleanup: the question a model is asked about what the person is doing,
//! built from the app's name, identifier and window title (never the text in the field), and the
//! two sentences kept from its answer.

use crate::models::cloud_model;
use crate::unicode_text::{
    is_letter, is_number, is_whitespace_character, trim_whitespaces_and_newlines,
};
use unicode_segmentation::UnicodeSegmentation;

/// Whether the question goes out: asked for, to a model that can answer (never a cleanup model
/// on this computer, which hands it back), with a key where one is needed.
pub fn sends(infer: bool, asks_model: bool, needs_key: bool, api_key: &str) -> bool {
    infer && asks_model && (!needs_key || !trim_whitespaces_and_newlines(api_key).is_empty())
}

/// The question: the app's metadata only.
pub fn user_message(
    app_name: Option<&str>,
    bundle_id: Option<&str>,
    window: Option<&str>,
) -> String {
    format!(
        "Analyze the context and infer the user's current activity in exactly two sentences.\n\n\
         App: {}\nBundle ID: {}\nWindow: {}",
        app_name.unwrap_or("Unknown"),
        bundle_id.unwrap_or("Unknown"),
        window.unwrap_or("Unknown"),
    )
}

/// The answer as the CONTEXT line takes it: think blocks cut for a model that needs it, trimmed,
/// the first two sentences; `None` when nothing is left.
pub fn summary(raw: &str, model: &str) -> Option<String> {
    let content = if cloud_model::config(model).strip_think_tags {
        cloud_model::strip_think_tags(raw)
    } else {
        raw.to_owned()
    };
    let cleaned = trim_whitespaces_and_newlines(&content);
    (!cleaned.is_empty()).then(|| first_two_sentences(cleaned))
}

/// The first two sentences as written, or `value` whole when it has no more.
fn first_two_sentences(value: &str) -> String {
    let characters: Vec<(usize, &str)> = value.grapheme_indices(true).collect();
    let mut sentences = 0;
    let mut sentence_start = 0;
    for (position, (offset, character)) in characters.iter().enumerate() {
        let next_offset = offset + character.len();
        let next = characters.get(position + 1).map(|(_, c)| *c);
        if ends_sentence(character, next) {
            let sentence = &characters[sentence_start..=position];
            if sentence.iter().any(|(_, c)| is_letter(c) || is_number(c)) {
                sentences += 1;
                sentence_start = position + 1;
                if sentences == 2 {
                    let rest = &characters[position + 1..];
                    return if rest.iter().any(|(_, c)| is_letter(c) || is_number(c)) {
                        value[..next_offset].to_owned()
                    } else {
                        value.to_owned()
                    };
                }
            }
        }
    }
    value.to_owned()
}

/// `.`, `!` or `?` before whitespace or the end, so a file name's dot is not one; or `。`.
fn ends_sentence(character: &str, next: Option<&str>) -> bool {
    match character {
        "。" => true,
        "." | "!" | "?" => next.is_none_or(is_whitespace_character),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QWEN: &str = "qwen/qwen3.8-27b";

    #[test]
    fn asked_only_when_something_reads_it() {
        assert!(!sends(true, false, false, ""));
        assert!(sends(true, true, false, ""));
        assert!(!sends(true, true, true, " "));
        assert!(sends(true, true, true, "gsk_test"));
        assert!(!sends(false, true, true, "gsk_test"));
    }

    #[test]
    fn two_sentences_are_kept() {
        assert_eq!(
            summary(
                "The user is replying to an email about the product launch. They likely intend to confirm the next steps. This third sentence should be dropped.",
                QWEN
            )
            .as_deref(),
            Some(
                "The user is replying to an email about the product launch. They likely intend to confirm the next steps."
            )
        );
    }

    #[test]
    fn sentences_end_only_before_whitespace() {
        assert_eq!(
            summary(
                "The user is editing AppState.swift in Xcode. They are fixing a crash.",
                QWEN
            )
            .as_deref(),
            Some("The user is editing AppState.swift in Xcode. They are fixing a crash.")
        );
        assert_eq!(
            summary(
                "The user is editing AppState.swift in Xcode. They are fixing a crash in v2.1. Then they test.",
                QWEN
            )
            .as_deref(),
            Some("The user is editing AppState.swift in Xcode. They are fixing a crash in v2.1.")
        );
        assert_eq!(
            summary(
                "Is the user replying in Mail? They are writing to a colleague! A third sentence.",
                QWEN
            )
            .as_deref(),
            Some("Is the user replying in Mail? They are writing to a colleague!")
        );
        assert_eq!(
            summary("用户正在编辑文件。他们在修复错误。第三句。", QWEN).as_deref(),
            Some("用户正在编辑文件。他们在修复错误。")
        );
    }

    #[test]
    fn think_blocks_go_only_for_a_model_that_needs_it() {
        let reasoned = "<think>\nHidden chain of thought should never appear in context.\n</think>\nThe user is editing a project note in Utter. They likely intend to tighten the release wording.";
        assert_eq!(
            summary(reasoned, QWEN).as_deref(),
            Some(
                "The user is editing a project note in Utter. They likely intend to tighten the release wording."
            )
        );
        let kept =
            "<think>Visible for non-stripping models.</think> The user is writing a status update.";
        assert_eq!(summary(kept, "some/other-model").as_deref(), Some(kept));
        assert_eq!(summary("  \n", QWEN), None);
    }

    #[test]
    fn the_question_carries_the_apps_metadata_only() {
        assert_eq!(
            user_message(Some("Mail"), Some("com.apple.mail"), None),
            "Analyze the context and infer the user's current activity in exactly two sentences.\n\nApp: Mail\nBundle ID: com.apple.mail\nWindow: Unknown"
        );
    }
}
