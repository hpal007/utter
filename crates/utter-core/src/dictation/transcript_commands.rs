//! The spoken commands a dictation may end with: the end-phrase, then "press enter".

use super::spoken_send;
use crate::unicode_text::trim_whitespaces_and_newlines;
use regex::Regex;
use std::sync::LazyLock;

/// A transcript with its trailing spoken command removed, and whether Return follows the paste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsingResult {
    pub transcript: String,
    pub should_press_enter_after_paste: bool,
}

/// A trailing "press enter", matching what the ICU regex engine matches. `ß` is spelled out
/// because ICU folds "press" fully ("preß", "PREẞ") while Rust's `(?i)` folds one character at
/// a time.
static TRAILING_PRESS_ENTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[ \t\r\n,;:\-]+)pre(?:ss|ß)[ \t\r\n]+enter[\s\p{P}]*$")
        .expect("a valid pattern")
});

/// The transcript trimmed, with a trailing end-phrase or "press enter" taken off. The
/// end-phrase is checked first.
pub fn parse(
    transcript: &str,
    press_enter_command_enabled: bool,
    send_phrase: Option<&str>,
) -> ParsingResult {
    if let Some(phrase) = send_phrase
        && let Some(found) = spoken_send::match_phrase(transcript, phrase)
    {
        return ParsingResult {
            transcript: trim_whitespaces_and_newlines(&found.stripped).to_owned(),
            should_press_enter_after_paste: true,
        };
    }
    if press_enter_command_enabled && let Some(command) = TRAILING_PRESS_ENTER.find(transcript) {
        let stripped = [&transcript[..command.start()], &transcript[command.end()..]].concat();
        return ParsingResult {
            transcript: trim_whitespaces_and_newlines(&stripped).to_owned(),
            should_press_enter_after_paste: true,
        };
    }
    ParsingResult {
        transcript: trim_whitespaces_and_newlines(transcript).to_owned(),
        should_press_enter_after_paste: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_terminators_after_the_command_go_with_it() {
        for tail in ["\u{B}\u{B}", "\u{85}\u{85}", "\u{A0}", "\u{2028}"] {
            let result = parse(&format!("a press enter{tail}"), true, None);
            assert_eq!(result.transcript, "a", "{tail:?}");
            assert!(result.should_press_enter_after_paste);
        }
    }

    #[test]
    fn zero_width_space_is_not_punctuation_after_the_command() {
        let result = parse("a press enter\u{200B}", true, None);
        assert_eq!(result.transcript, "a press enter");
        assert!(!result.should_press_enter_after_paste);
    }

    #[test]
    fn case_folds_as_icu_does() {
        assert!(parse("a pre\u{17F}s enter", true, None).should_press_enter_after_paste);
        assert!(!parse("a PRESS\u{A0}enter", true, None).should_press_enter_after_paste);
    }

    #[test]
    fn sharp_s_folds_fully_as_icu_does() {
        for spoken in ["a preß enter", "a PREẞ ENTER", "a pre\u{17F}\u{17F} enter"] {
            let result = parse(spoken, true, None);
            assert_eq!(result.transcript, "a", "{spoken}");
            assert!(result.should_press_enter_after_paste);
        }
        assert!(!parse("a preßs enter", true, None).should_press_enter_after_paste);
    }
}
