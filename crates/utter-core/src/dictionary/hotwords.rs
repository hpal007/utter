//! The hotwords the speech model listens for: the person's Words, and in a meeting the names of
//! those invited, written in the model's own tokens.

use std::collections::{HashMap, HashSet};

use super::{DictionaryEntry, bias_budget};
use crate::meetings::naming::Invitee;
use crate::unicode_text::canonical_key;

/// Words taken from invitees' names, beyond the Words.
pub const MAX_NAME_WORDS: usize = 20;
/// The fewest letters and digits a term needs: a shorter one ("AM", "A03") is only a token or two,
/// which the model then writes where nobody said it. An acronym ([`is_acronym`]) is let through.
pub const MIN_CHARACTERS: usize = 4;

/// Whether `term` is a short acronym the person added ("FDE", "PR"): two or three capital letters.
/// The model spells one a letter at a time, so it is kept though it is short and starts on one
/// letter. An invitee's name never is one: [`meeting_terms`] writes a name in capitals in title
/// case.
pub fn is_acronym(term: &str) -> bool {
    (2..=3).contains(&term.chars().count()) && term.chars().all(|c| c.is_ascii_uppercase())
}

/// What a stream transcribes, which sets how strictly its hotwords are chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    /// A dictation: one person, close to the microphone.
    Dictation,
    /// A meeting's turn, live or after the call. A turn's first token is favoured and the far
    /// side comes through a call, so a raised lone letter would be written where nobody said it.
    Meeting,
}

/// SentencePiece's word-start mark, which begins a token that begins a word.
const WORD_START: char = '\u{2581}';

/// The Words the budget keeps, in its order, for a dictation at `now` (Unix seconds).
pub fn dictation_terms(entries: &[DictionaryEntry], now: i64) -> Vec<String> {
    bias_budget::pack(entries, now, bias_budget::MAX_TERMS)
}

/// The Words the budget keeps, then the words of the invitees' names not already among them, at
/// most [`MAX_NAME_WORDS`]: a first name is said alone more often than the whole name. An
/// address (no name in the calendar) and an initial are left out.
pub fn meeting_terms(entries: &[DictionaryEntry], invited: &[Invitee], now: i64) -> Vec<String> {
    let mut terms = dictation_terms(entries, now);
    let mut seen: HashSet<String> = terms.iter().map(|t| canonical_key(t)).collect();
    let names = invited
        .iter()
        .filter(|invitee| !invitee.name.contains('@'))
        .flat_map(|invitee| invitee.name.split_whitespace())
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|word| word.chars().filter(|c| c.is_alphabetic()).count() > 1)
        .filter(|word| seen.insert(canonical_key(word)))
        .take(MAX_NAME_WORDS)
        .map(as_written)
        .collect::<Vec<_>>();
    terms.extend(names);
    terms
}

/// A name as the model writes one: a word in capitals ("COSTA") in title case, which the model
/// would otherwise take a letter at a time.
fn as_written(word: &str) -> String {
    if word.chars().any(char::is_lowercase)
        || word.chars().filter(|c| c.is_alphabetic()).count() < 2
    {
        return word.to_owned();
    }
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first
            .to_uppercase()
            .chain(chars.flat_map(char::to_lowercase))
            .collect()
    })
}

/// A speech model's tokens, read from its `tokens.txt` (`<token> <id>` a line).
#[derive(Debug, Clone, Default)]
pub struct Tokens {
    /// Each token's id.
    known: HashMap<String, u32>,
    /// The longest token, in characters.
    longest: usize,
}

/// How a word is split into tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Split {
    /// The fewest tokens, the longest first where two splits are as short.
    Fewest,
    /// The tokens whose ids sum lowest on a log scale: a SentencePiece vocabulary lists its
    /// commoner pieces first, so this is close to how the model itself writes a word.
    ByRank,
}

impl Tokens {
    /// The tokens in `tokens_txt`; special tokens such as `<blk>` are left out.
    pub fn parse(tokens_txt: &str) -> Self {
        let known: HashMap<String, u32> = tokens_txt
            .lines()
            .filter_map(|line| line.rsplit_once(' '))
            .filter(|(token, _)| {
                !token.is_empty() && !(token.starts_with('<') && token.ends_with('>'))
            })
            .filter_map(|(token, id)| Some((token.to_owned(), id.trim().parse().ok()?)))
            .collect();
        let longest = known.keys().map(|t| t.chars().count()).max().unwrap_or(0);
        Self { known, longest }
    }

    /// `term` as tokens, `how` split: each word with the word-start mark. `None` when a word
    /// cannot be written in them.
    pub fn split(&self, term: &str, how: Split) -> Option<Vec<String>> {
        let mut tokens = Vec::new();
        for word in term.split_whitespace() {
            tokens.extend(self.split_word(&format!("{WORD_START}{word}"), how)?);
        }
        (!tokens.is_empty()).then_some(tokens)
    }

    /// One word, its mark included, at the lowest cost `how` counts.
    fn split_word(&self, word: &str, how: Split) -> Option<Vec<String>> {
        let chars: Vec<char> = word.chars().collect();
        let n = chars.len();
        // best[i]: the lowest cost of chars[i..], and the length of its first token.
        let mut best: Vec<Option<(f64, usize)>> = vec![None; n + 1];
        best[n] = Some((0.0, 0));
        for i in (0..n).rev() {
            for len in (1..=self.longest.min(n - i)).rev() {
                let Some((rest, _)) = best[i + len] else {
                    continue;
                };
                let piece: String = chars[i..i + len].iter().collect();
                let Some(&id) = self.known.get(&piece) else {
                    continue;
                };
                let cost = rest
                    + match how {
                        Split::Fewest => 1.0,
                        Split::ByRank => f64::from(id).ln_1p(),
                    };
                if best[i].is_none_or(|(lowest, _)| cost < lowest) {
                    best[i] = Some((cost, len));
                }
            }
        }
        let mut tokens = Vec::new();
        let mut i = 0;
        while i < n {
            let (_, len) = best[i]?;
            tokens.push(chars[i..i + len].iter().collect());
            i += len;
        }
        Some(tokens)
    }
}

/// `terms` as sherpa-onnx takes a stream's hotwords with `modeling_unit` "tokens": each term
/// split both ways ([`Split`]), as the model writes a word more than one way, the tokens joined
/// by spaces and the splits by `/`. A split that starts on the bare word-start token starts on
/// the token after it, as the bare one begins most words and would be raised everywhere. A term
/// that cannot be written in the tokens, or a split sherpa would read otherwise (a `/`, a
/// leading `:`), is left out, as is a second split with the same tokens.
pub fn hotwords_text(tokens: &Tokens, reading: Reading, terms: &[String]) -> String {
    let bare = WORD_START.to_string();
    let mut seen = HashSet::new();
    terms
        .iter()
        .filter(|term| long_enough(term))
        .flat_map(|term| {
            [Split::Fewest, Split::ByRank]
                .map(|how| Some((is_acronym(term), tokens.split(term, how)?)))
        })
        .flatten()
        .map(|(acronym, mut split)| {
            if split.len() > 1 && split[0] == bare {
                split.remove(0);
            }
            (acronym, split)
        })
        .filter(|(acronym, split)| {
            *acronym || reading == Reading::Dictation || !starts_on_one_letter(split)
        })
        .map(|(_, split)| split)
        .filter(|split| {
            split
                .iter()
                .all(|t| !t.contains(['/', '\0']) && !t.starts_with(':'))
        })
        .map(|split| split.join(" "))
        .filter(|line| seen.insert(line.clone()))
        .collect::<Vec<_>>()
        .join("/")
}

/// `terms` as TinyASR's helper takes them, which splits them into its model's tokens itself: the
/// ones long enough to boost, each after a tab. One with a control character, which would break
/// the request's line, is left out.
pub fn hotwords_line(terms: &[String]) -> String {
    terms
        .iter()
        .filter(|term| long_enough(term) && !term.contains(char::is_control))
        .map(|term| format!("\t{term}"))
        .collect()
}

/// Whether `term` has enough letters and digits to boost ([`MIN_CHARACTERS`]), or is an acronym.
fn long_enough(term: &str) -> bool {
    is_acronym(term) || term.chars().filter(|c| c.is_alphanumeric()).count() >= MIN_CHARACTERS
}

/// Whether a split's first token is one letter or digit, the word-start mark aside.
fn starts_on_one_letter(split: &[String]) -> bool {
    split
        .first()
        .is_some_and(|first| first.trim_start_matches(WORD_START).chars().count() <= 1)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::dictionary::{Id, Kind, Source};

    const TOKENS: &str = "<unk> 0\n▁ 1\n▁G 2\n▁Ge 3\nm 4\nma 5\nmma 6\n▁Pri 7\nya 8\n▁Sh 9\narma 10\n\
                          ▁release 11\n▁no 12\ntes 13\n▁notes 14\n/ 15\n▁a 16\n<blk> 17\n";

    fn entry(word: &str, kind: Kind) -> DictionaryEntry {
        DictionaryEntry::new(Id(word.into()), word.into(), kind, None, Source::Manual)
    }

    fn strings(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    #[test]
    fn a_line_of_terms_leaves_out_the_short_and_the_ones_that_would_break_it() {
        let terms = strings(&[
            "Marigold",
            "AM9",
            "FDE",
            "two words",
            "bad\tterm",
            "bad\nterm",
        ]);
        assert_eq!(hotwords_line(&terms), "\tMarigold\tFDE\ttwo words");
        assert_eq!(hotwords_line(&[]), "");
    }

    #[test]
    fn a_word_is_split_into_the_fewest_tokens() {
        let tokens = Tokens::parse(TOKENS);
        assert_eq!(
            tokens.split("Gemma", Split::Fewest).unwrap(),
            ["▁Ge", "mma"]
        );
        assert_eq!(
            tokens.split("release notes", Split::Fewest).unwrap(),
            ["▁release", "▁notes"]
        );
    }

    #[test]
    fn of_two_splits_as_short_the_longer_first_token_wins() {
        let tokens = Tokens::parse("▁S 1\nharma 2\n▁Sh 3\narma 4\n");
        assert_eq!(
            tokens.split("Sharma", Split::Fewest).unwrap(),
            ["▁Sh", "arma"]
        );
    }

    #[test]
    fn by_rank_prefers_the_commoner_tokens() {
        // Two tokens either way; the earlier ids win, even over a longer first token.
        let tokens = Tokens::parse("▁ 1\nre 2\nlease 3\n▁rel 900\nease 901\n");
        assert_eq!(
            tokens.split("release", Split::Fewest).unwrap(),
            ["▁rel", "ease"]
        );
        assert_eq!(
            tokens.split("release", Split::ByRank).unwrap(),
            ["▁", "re", "lease"]
        );
    }

    #[test]
    fn a_word_the_tokens_cannot_write_is_none() {
        let tokens = Tokens::parse(TOKENS);
        assert!(tokens.split("Gemma4", Split::Fewest).is_none());
        assert!(tokens.split("", Split::ByRank).is_none());
    }

    #[test]
    fn special_tokens_are_not_used() {
        let tokens = Tokens::parse("<unk> 0\n▁<blk> 1\n");
        assert!(tokens.split("<unk>", Split::Fewest).is_none());
    }

    #[test]
    fn hotwords_are_tokens_joined_by_spaces_and_terms_by_slashes() {
        let tokens = Tokens::parse(TOKENS);
        let text = hotwords_text(
            &tokens,
            Reading::Dictation,
            &strings(&["Gemma", "release notes", "Gemma4", "Priya"]),
        );
        assert_eq!(text, "▁Ge mma/▁release ▁notes/▁Pri ya");
    }

    #[test]
    fn a_term_sherpa_would_misread_is_left_out() {
        let tokens = Tokens::parse("▁abcd 1\n/ 2\n▁: 3\n:bcde 4\n");
        let terms = strings(&["abcd/", "abcd"]);
        assert_eq!(hotwords_text(&tokens, Reading::Dictation, &terms), "▁abcd");
        assert_eq!(
            hotwords_text(&tokens, Reading::Dictation, &strings(&[":bcde"])),
            ""
        );
    }

    #[test]
    fn a_term_on_the_bare_word_start_starts_on_its_next_token() {
        let tokens = Tokens::parse("▁ 1\nR 2\nust 3\n");
        assert_eq!(
            tokens.split("Rust", Split::Fewest).unwrap(),
            ["▁", "R", "ust"]
        );
        assert_eq!(
            hotwords_text(&tokens, Reading::Dictation, &strings(&["Rust"])),
            "R ust"
        );
    }

    #[test]
    fn a_term_under_four_letters_and_digits_is_left_out() {
        let tokens = Tokens::parse("▁A 1\nM 2\n0 3\n3 4\nP 5\nI 6\n▁Am 7\n");
        let terms = strings(&["Am", "A03", "Api"]);
        assert_eq!(hotwords_text(&tokens, Reading::Dictation, &terms), "");
    }

    #[test]
    fn a_meeting_leaves_out_a_split_that_starts_on_one_letter() {
        let tokens = Tokens::parse("▁ 1\n▁K 2\nul 3\nkarni 4\n▁Ma 5\nria 6\n");
        let terms = strings(&["Kulkarni", "Maria"]);
        assert_eq!(
            hotwords_text(&tokens, Reading::Dictation, &terms),
            "▁K ul karni/▁Ma ria"
        );
        assert_eq!(hotwords_text(&tokens, Reading::Meeting, &terms), "▁Ma ria");
    }

    #[test]
    fn a_short_acronym_is_kept_though_it_starts_on_one_letter() {
        let tokens = Tokens::parse("▁F 1\nD 2\nE 3\n▁A 4\nM 5\n");
        let terms = strings(&["FDE", "AM", "Fde", "FDEX"]);
        assert_eq!(
            hotwords_text(&tokens, Reading::Meeting, &terms),
            "▁F D E/▁A M"
        );
        assert!(is_acronym("PR") && !is_acronym("P") && !is_acronym("Pr") && !is_acronym("F1"));
    }

    #[test]
    fn the_same_tokens_twice_are_one_hotword() {
        let tokens = Tokens::parse(TOKENS);
        assert_eq!(
            hotwords_text(&tokens, Reading::Dictation, &strings(&["Gemma", "Gemma"])),
            "▁Ge mma"
        );
    }

    #[test]
    fn dictation_takes_the_budgets_boost_words() {
        let entries = vec![entry("Gemma", Kind::Boost), entry("teh", Kind::Replacement)];
        assert_eq!(dictation_terms(&entries, 0), ["Gemma"]);
    }

    #[test]
    fn a_meeting_adds_the_words_of_invitees_names() {
        let entries = vec![entry("Gemma", Kind::Boost), entry("Priya", Kind::Boost)];
        let invited = vec![
            Invitee {
                name: "Priya Sharma".into(),
                address: None,
            },
            Invitee {
                name: "rahul@example.com".into(),
                address: None,
            },
            Invitee {
                name: "J. R. Tolkien".into(),
                address: None,
            },
            Invitee {
                name: "ELENA MARIA COSTA".into(),
                address: None,
            },
        ];
        assert_eq!(
            meeting_terms(&entries, &invited, 0),
            [
                "Gemma", "Priya", "Sharma", "Tolkien", "Elena", "Maria", "Costa"
            ]
        );
    }

    #[test]
    fn names_stop_at_their_budget() {
        let invited: Vec<Invitee> = (0..30)
            .map(|i| Invitee {
                name: format!("Name{i}"),
                address: None,
            })
            .collect();
        assert_eq!(meeting_terms(&[], &invited, 0).len(), MAX_NAME_WORDS);
    }
}
