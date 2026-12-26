//! Replacement rules applied to a transcript, and which boost words a transcript used.

use super::entry::{DictionaryEntry, Id, Kind};
use super::whole_word::{self, WholeWord};
use crate::unicode_text::character_count;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

/// The rewritten text, and which rules actually fired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub text: String,
    pub used_entry_ids: HashSet<Id>,
}

/// Replaces each replacement's word with what it writes: whole-word, case-insensitive,
/// longest rule first, in one pass, so a rule never rewrites another rule's output, and
/// never inside a snippet marker. Reports the rules that changed something.
pub fn apply_counting(text: &str, rules: &[DictionaryEntry]) -> Applied {
    let mut ordered: Vec<(&DictionaryEntry, &str)> = rules
        .iter()
        .filter(|rule| rule.kind == Kind::Replacement && !rule.word.is_empty())
        .filter_map(|rule| Some((rule, rule.write.as_deref()?)))
        .collect();
    ordered.sort_by_key(|(rule, _)| Reverse(character_count(&rule.word)));
    let words: Vec<&str> = ordered.iter().map(|(rule, _)| rule.word.as_str()).collect();
    let unchanged = || Applied {
        text: text.to_owned(),
        used_entry_ids: HashSet::new(),
    };
    if ordered.is_empty() {
        return unchanged();
    }
    let Some(matcher) = WholeWord::new(&words) else {
        return unchanged();
    };

    let mut rule_by_word: HashMap<String, (&Id, &str)> = HashMap::new();
    for (rule, write) in &ordered {
        rule_by_word
            .entry(key(&rule.word))
            .or_insert((&rule.id, write));
    }
    let mut output = text.to_owned();
    let mut used = HashSet::new();
    for range in matcher.find_all(text).into_iter().rev() {
        let Some((id, write)) = rule_by_word.get(&key(&output[range.clone()])) else {
            continue;
        };
        used.insert((*id).clone());
        output.replace_range(range, write);
    }
    Applied {
        text: output,
        used_entry_ids: used,
    }
}

/// Boost entries whose word appears whole-word, in any case, in `text`.
pub fn boosts_used(text: &str, rules: &[DictionaryEntry]) -> HashSet<Id> {
    rules
        .iter()
        .filter(|rule| rule.kind == Kind::Boost && !rule.word.is_empty())
        .filter(|rule| WholeWord::new(&[&rule.word]).is_some_and(|w| w.is_match(text)))
        .map(|rule| rule.id.clone())
        .collect()
}

/// A rule's lookup key, folded as the matcher folds, so a match always finds its rule.
fn key(word: &str) -> String {
    whole_word::match_key(word)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictionary::Source;

    fn rule(id: &str, word: &str, kind: Kind, write: Option<&str>) -> DictionaryEntry {
        DictionaryEntry::new(
            Id(id.into()),
            word.into(),
            kind,
            write.map(Into::into),
            Source::Manual,
        )
    }

    #[test]
    fn a_decomposed_spelling_finds_its_precomposed_rule() {
        let rules = [rule(
            "1",
            "Cafe\u{301}",
            Kind::Replacement,
            Some("Café Nero"),
        )];
        let applied = apply_counting("at the cafe\u{301} now", &rules);
        assert_eq!(applied.text, "at the Café Nero now");
        assert_eq!(applied.used_entry_ids, HashSet::from([Id("1".into())]));
    }

    #[test]
    fn devanagari_and_non_ascii_case() {
        let rules = [
            rule("1", "नमस्ते", Kind::Replacement, Some("Namaste")),
            rule("2", "ÉCOLE", Kind::Replacement, Some("école")),
        ];
        let applied = apply_counting("नमस्ते, École!", &rules);
        assert_eq!(applied.text, "Namaste, école!");
        assert_eq!(applied.used_entry_ids.len(), 2);
    }

    /// What the matcher finds by full case folding, the lookup finds too.
    #[test]
    fn a_match_by_case_folding_is_replaced() {
        let rules = [
            rule("1", "Straße", Kind::Replacement, Some("Street")),
            rule("2", "ΟΔΟΣ", Kind::Replacement, Some("road")),
        ];
        let applied = apply_counting("STRASSE and οδος", &rules);
        assert_eq!(applied.text, "Street and road");
        assert_eq!(applied.used_entry_ids.len(), 2);
    }

    #[test]
    fn a_rule_with_nothing_to_write_or_no_word_is_ignored() {
        let rules = [
            rule("1", "sig", Kind::Replacement, None),
            rule("2", "", Kind::Replacement, Some("x")),
            rule("3", "sig", Kind::Boost, Some("signature")),
        ];
        let applied = apply_counting("my sig", &rules);
        assert_eq!(applied.text, "my sig");
        assert!(applied.used_entry_ids.is_empty());
    }

    #[test]
    fn an_empty_write_deletes_the_word() {
        let rules = [rule("1", "um", Kind::Replacement, Some(""))];
        assert_eq!(apply_counting("so um yes", &rules).text, "so  yes");
    }

    #[test]
    fn of_two_rules_for_one_word_the_first_wins() {
        let rules = [
            rule("1", "sig", Kind::Replacement, Some("signature")),
            rule(
                "2",
                "SIG",
                Kind::Replacement,
                Some("Special Interest Group"),
            ),
        ];
        let applied = apply_counting("Sig", &rules);
        assert_eq!(applied.text, "signature");
        assert_eq!(applied.used_entry_ids, HashSet::from([Id("1".into())]));
    }

    #[test]
    fn boosts_ignore_replacements_and_markers() {
        let rules = [
            rule("1", "S1", Kind::Boost, None),
            rule("2", "sig", Kind::Replacement, Some("signature")),
        ];
        assert!(boosts_used("send [[S1]] and sig", &rules).is_empty());
        assert_eq!(
            boosts_used("s1 then", &rules),
            HashSet::from([Id("1".into())])
        );
    }
}
