//! Snippet triggers in a transcript: triggers become `[[S1]]` markers before cleanup and markers
//! become payloads after it. Payloads are never scanned.

use super::entry::{DictionaryEntry, Snippet};
use super::whole_word::WholeWord;
use crate::unicode_text::{canonical_key, character_count, is_whitespace_or_newline, lowercased};
use regex::Regex;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// One punctuation character (Unicode General Category P).
static PUNCTUATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\p{P}").expect("valid pattern"));

/// What a transcript's snippets come to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prepared {
    /// No trigger in the transcript.
    None,
    /// The transcript is only this snippet's trigger.
    WholeUtterance(Snippet),
    /// The transcript with each trigger replaced by a marker, and the payload by marker.
    Inline {
        marked: String,
        payloads: BTreeMap<String, String>,
    },
}

/// Lowercased, punctuation stripped, single-spaced: how a spoken trigger compares.
pub fn spoken_form(text: &str) -> String {
    DictionaryEntry::normalize(&PUNCTUATION.replace_all(&lowercased(text), ""))
}

/// Finds the snippets in `transcript`: the whole of it (any case, punctuation ignored), or
/// each trigger, longest first, whole-word and in any case, swapped for `[[S1]]`, `[[S2]]`…
pub fn prepare(transcript: &str, snippets: &[Snippet]) -> Prepared {
    let trimmed = transcript.trim_matches(is_whitespace_or_newline);
    if trimmed.is_empty() || snippets.is_empty() {
        return Prepared::None;
    }

    let spoken = canonical_key(&spoken_form(trimmed));
    if let Some(whole) = snippets
        .iter()
        .find(|snippet| canonical_key(&spoken_form(&snippet.command)) == spoken)
    {
        return Prepared::WholeUtterance(whole.clone());
    }

    let mut ordered: Vec<&Snippet> = snippets
        .iter()
        .filter(|snippet| !DictionaryEntry::clean(&snippet.command).is_empty())
        .collect();
    ordered.sort_by_key(|snippet| Reverse(character_count(&snippet.command)));
    let mut marked = trimmed.to_owned();
    let mut payloads = BTreeMap::new();
    for snippet in ordered {
        let Some(matcher) = WholeWord::new(&[DictionaryEntry::clean(&snippet.command)]) else {
            continue;
        };
        let ranges = matcher.find_all(&marked);
        if ranges.is_empty() {
            continue;
        }
        let marker = format!("[[S{}]]", payloads.len() + 1);
        for range in ranges.into_iter().rev() {
            marked.replace_range(range, &marker);
        }
        payloads.insert(marker, snippet.payload.clone());
    }
    if payloads.is_empty() {
        Prepared::None
    } else {
        Prepared::Inline { marked, payloads }
    }
}

/// Whether `text` still carries every marker `prepared` put in.
pub fn kept_every_marker(text: &str, prepared: &Prepared) -> bool {
    match prepared {
        Prepared::Inline { payloads, .. } => payloads.keys().all(|marker| text.contains(marker)),
        _ => true,
    }
}

/// Swaps markers for payloads in `cleaned`, or in the marked transcript when `cleaned` lost a
/// marker. One pass, so a payload is never rescanned.
pub fn splice(cleaned: &str, prepared: &Prepared) -> String {
    let Prepared::Inline { marked, payloads } = prepared else {
        return cleaned.to_owned();
    };
    let mut rest = if kept_every_marker(cleaned, prepared) {
        cleaned
    } else {
        marked.as_str()
    };
    let mut output = String::with_capacity(rest.len());
    while let Some(at) = rest.find("[[") {
        output.push_str(&rest[..at]);
        let tail = &rest[at..];
        match payloads
            .iter()
            .find(|(marker, _)| tail.starts_with(marker.as_str()))
        {
            Some((marker, payload)) => {
                output.push_str(payload);
                rest = &tail[marker.len()..];
            }
            None => {
                output.push('[');
                rest = &tail[1..];
            }
        }
    }
    output.push_str(rest);
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictionary::Id;

    fn snippet(command: &str, payload: &str) -> Snippet {
        Snippet {
            id: Id(command.into()),
            command: command.into(),
            payload: payload.into(),
        }
    }

    #[test]
    fn the_whole_utterance_ignores_punctuation_case_and_spacing() {
        let snippets = [snippet("My  Address", "1 Main St")];
        assert_eq!(
            prepare("  my address!\n", &snippets),
            Prepared::WholeUtterance(snippets[0].clone())
        );
        assert_eq!(prepare("   ", &snippets), Prepared::None);
        assert_eq!(prepare("my address", &[]), Prepared::None);
    }

    #[test]
    fn the_whole_utterance_compares_canonically() {
        let snippets = [snippet("cafe\u{301} order", "x")];
        assert_eq!(
            prepare("Café order.", &snippets),
            Prepared::WholeUtterance(snippets[0].clone())
        );
    }

    #[test]
    fn spoken_form_strips_punctuation_in_any_script() {
        assert_eq!(spoken_form("  Hello, World! "), "hello world");
        assert_eq!(spoken_form("नमस्ते। दोस्त"), "नमस्ते दोस्त");
        assert_eq!(spoken_form("ΟΔΟΣ"), "οδοσ");
    }

    #[test]
    fn a_trigger_with_only_spaces_is_skipped() {
        let snippets = [snippet("  ", "x"), snippet("sig", "- H")];
        assert_eq!(
            prepare("my sig", &snippets),
            Prepared::Inline {
                marked: "my [[S1]]".into(),
                payloads: BTreeMap::from([("[[S1]]".into(), "- H".into())]),
            }
        );
    }

    #[test]
    fn every_occurrence_shares_one_marker() {
        let prepared = prepare("sig and SIG", &[snippet("sig", "- H")]);
        assert_eq!(
            splice("Sig and [[S1]] and [[S1]].", &prepared),
            "Sig and - H and - H."
        );
        assert!(kept_every_marker("[[S1]]", &prepared));
        assert!(!kept_every_marker("S1", &prepared));
    }

    #[test]
    fn a_marker_after_a_stray_bracket_is_still_spliced() {
        let prepared = prepare("send sig", &[snippet("sig", "- H")]);
        assert_eq!(splice("Send [[[S1]]", &prepared), "Send [- H");
    }

    #[test]
    fn without_snippets_the_text_is_unchanged() {
        assert_eq!(splice("as is [[S1]]", &Prepared::None), "as is [[S1]]");
    }
}
