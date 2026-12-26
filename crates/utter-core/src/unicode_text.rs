//! Unicode text primitives Utter trims, splits, folds and compares text with. Each one follows
//! the Swift or Foundation API named in its doc exactly, which serves as its specification; new
//! code need not use them. A Swift `Character` is a grapheme cluster, and Swift's `==` is
//! canonical equivalence.

use regex::Regex;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

/// `CharacterSet.whitespaces`: general category Zs, the tab, and U+200B ZERO WIDTH SPACE,
/// which Foundation also counts.
pub(crate) fn is_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200B}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
    )
}

/// `CharacterSet.newlines`: U+000A to U+000D, U+0085, U+2028 and U+2029.
pub(crate) fn is_newline(c: char) -> bool {
    matches!(
        c,
        '\n' | '\u{B}' | '\u{C}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

/// `CharacterSet.whitespacesAndNewlines`.
pub(crate) fn is_whitespace_or_newline(c: char) -> bool {
    is_whitespace(c) || is_newline(c)
}

/// `trimmingCharacters(in: .whitespaces)`: scalars taken off both ends.
pub(crate) fn trim_whitespaces(text: &str) -> &str {
    text.trim_matches(is_whitespace)
}

/// `trimmingCharacters(in: .whitespacesAndNewlines)`: scalars taken off both ends, so a
/// combining mark left after a trimmed space stays.
pub(crate) fn trim_whitespaces_and_newlines(text: &str) -> &str {
    text.trim_matches(is_whitespace_or_newline)
}

static PUNCTUATION_OR_SYMBOL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{P}\p{S}]$").expect("a valid pattern"));

/// `CharacterSet.punctuationCharacters` or `.symbols`: general category P or S.
pub(crate) fn is_punctuation_or_symbol(c: char) -> bool {
    let mut buffer = [0; 4];
    PUNCTUATION_OR_SYMBOL.is_match(c.encode_utf8(&mut buffer))
}

/// `Character.isWhitespace`: the cluster's first scalar is `White_Space` (U+200B is not).
pub(crate) fn is_whitespace_character(character: &str) -> bool {
    character.chars().next().is_some_and(char::is_whitespace)
}

/// `Character.isNumber`: the first scalar has a numeric type.
pub(crate) fn is_number(character: &str) -> bool {
    character.chars().next().is_some_and(char::is_numeric)
}

/// `Character.isLetter`: the first scalar is alphabetic.
pub(crate) fn is_letter(character: &str) -> bool {
    character.chars().next().is_some_and(char::is_alphabetic)
}

/// `Character.isUppercase`: an uppercase scalar, or a cased cluster its uppercase mapping
/// leaves unchanged.
pub(crate) fn is_uppercase(character: &str) -> bool {
    let mut scalars = character.chars();
    let (Some(first), single) = (scalars.next(), scalars.next().is_none()) else {
        return false;
    };
    if single && first.is_uppercase() {
        return true;
    }
    let upper_is_self = canonically_equal(&uppercased(character), character);
    let lower_is_self = canonically_equal(&lowercased(character), character);
    let cased = (single && (first.is_lowercase() || first.is_uppercase())) || !lower_is_self;
    upper_is_self && cased
}

/// `Character.isLowercase`: a lowercase scalar, or a cased cluster its lowercase mapping
/// leaves unchanged.
pub(crate) fn is_lowercase(character: &str) -> bool {
    let mut scalars = character.chars();
    let (Some(first), single) = (scalars.next(), scalars.next().is_none()) else {
        return false;
    };
    if single && first.is_lowercase() {
        return true;
    }
    let upper_is_self = canonically_equal(&uppercased(character), character);
    let lower_is_self = canonically_equal(&lowercased(character), character);
    let cased = (single && (first.is_lowercase() || first.is_uppercase())) || !upper_is_self;
    lower_is_self && cased
}

/// Upper or lower case.
pub(crate) fn is_cased(character: &str) -> bool {
    is_uppercase(character) || is_lowercase(character)
}

static PUNCTUATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\p{P}$").expect("a valid pattern"));

/// `CharacterSet.punctuationCharacters`: general category P.
pub(crate) fn is_punctuation(c: char) -> bool {
    let mut buffer = [0; 4];
    PUNCTUATION.is_match(c.encode_utf8(&mut buffer))
}

/// `Character.isPunctuation`: the cluster's first scalar is in general category P.
pub(crate) fn is_punctuation_character(character: &str) -> bool {
    character.chars().next().is_some_and(is_punctuation)
}

/// `Character.isNewline`: the cluster's first scalar is a newline.
pub(crate) fn is_newline_character(character: &str) -> bool {
    character.chars().next().is_some_and(is_newline)
}

/// `trimmingCharacters(in: .punctuationCharacters)`: scalars taken off both ends.
pub(crate) fn trim_punctuation(text: &str) -> &str {
    text.trim_matches(is_punctuation)
}

/// Swift's `count`: extended grapheme clusters.
pub(crate) fn character_count(text: &str) -> usize {
    text.graphemes(true).count()
}

/// Swift's `split(whereSeparator: \.isWhitespace)`: the runs of clusters between whitespace
/// clusters, each with its byte offset in `text`.
pub(crate) fn split_on_whitespace(text: &str) -> Vec<(usize, &str)> {
    let mut result = Vec::new();
    let mut run_start = None;
    for (index, grapheme) in text.grapheme_indices(true) {
        if is_whitespace_character(grapheme) {
            if let Some(start) = run_start.take() {
                result.push((start, &text[start..index]));
            }
        } else if run_start.is_none() {
            run_start = Some(index);
        }
    }
    if let Some(start) = run_start {
        result.push((start, &text[start..]));
    }
    result
}

/// Swift's `lowercased()`: each scalar's full lowercase mapping, with no context (a final
/// capital sigma becomes σ, where Rust's `str::to_lowercase` writes ς).
pub(crate) fn lowercased(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

/// Swift's `uppercased()`: each scalar's full uppercase mapping.
pub(crate) fn uppercased(text: &str) -> String {
    text.chars().flat_map(char::to_uppercase).collect()
}

/// Swift's `==` on strings and Characters: canonical equivalence, so "é" precomposed
/// equals "e" + U+0301.
pub(crate) fn canonically_equal(a: &str, b: &str) -> bool {
    a == b || a.nfd().eq(b.nfd())
}

/// A key equal for two strings exactly when Swift's `==` says they are, for comparing
/// many strings at once (a dictionary key, a lookup).
pub(crate) fn canonical_key(text: &str) -> String {
    text.nfd().collect()
}

static GRAPHEME_EXTEND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\p{Grapheme_Extend}$").expect("a valid pattern"));

/// Unicode's `Grapheme_Extend`: the marks Foundation's diacritic folding can drop.
fn is_extending(c: char) -> bool {
    if c.is_ascii() {
        return false;
    }
    let mut buffer = [0; 4];
    GRAPHEME_EXTEND.is_match(c.encode_utf8(&mut buffer))
}

/// Foundation's `folding(options: [.caseInsensitive, .diacriticInsensitive], locale:)`, as
/// measured on macOS: a scalar whose canonical decomposition starts below U+0510 is
/// decomposed; each run of extending marks is ordered by combining class; a mark is dropped after
/// a base below U+0510, and one of U+0300 to U+036F after anything; then case folding, and the
/// marks it brings are dropped the same way. So "José" is "jose", and Devanagari keeps its vowel
/// signs.
pub(crate) fn fold(text: &str) -> String {
    let stripped = drop_marks(&order_marks(&decompose_below_cyrillic_end(text)));
    let cased: String = stripped.chars().flat_map(case_fold).collect();
    drop_marks(&decompose_below_cyrillic_end(&cased))
}

/// Each scalar's canonical decomposition when its base is below U+0510, else the scalar.
fn decompose_below_cyrillic_end(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c);
            continue;
        }
        let mut parts = Vec::with_capacity(4);
        unicode_normalization::char::decompose_canonical(c, |d| parts.push(d));
        if parts.first().is_some_and(|&first| (first as u32) < 0x0510) {
            out.extend(parts);
        } else {
            out.push(c);
        }
    }
    out
}

/// Each run of extending marks sorted by canonical combining class, ties kept in order.
fn order_marks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run: Vec<char> = Vec::new();
    for c in text.chars() {
        if is_extending(c) {
            run.push(c);
            continue;
        }
        run.sort_by_key(|&m| unicode_normalization::char::canonical_combining_class(m));
        out.extend(run.drain(..));
        out.push(c);
    }
    run.sort_by_key(|&m| unicode_normalization::char::canonical_combining_class(m));
    out.extend(run);
    out
}

/// The extending marks Foundation drops: any after a base below U+0510, and U+0300 to U+036F
/// after anything at all.
fn drop_marks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut base: Option<char> = None;
    let mut seen = false;
    for c in text.chars() {
        if is_extending(c) {
            let latin_mark = matches!(c, '\u{0300}'..='\u{036F}');
            if (seen && latin_mark) || base.is_some_and(|b| (b as u32) < 0x0510) {
                continue;
            }
        } else {
            base = Some(c);
        }
        seen = true;
        out.push(c);
    }
    out
}

/// One scalar case-folded as Foundation does: its lowercase mapping, except where Foundation
/// folds further (measured: these 28 differ, every other scalar agrees).
fn case_fold(c: char) -> impl Iterator<Item = char> {
    let folded = CASE_FOLD_EXCEPTIONS
        .iter()
        .find(|(from, _)| *from == c)
        .map(|(_, to)| *to);
    let lower = folded.is_none().then(|| c.to_lowercase());
    folded
        .into_iter()
        .flat_map(str::chars)
        .chain(lower.into_iter().flatten())
}

const CASE_FOLD_EXCEPTIONS: &[(char, &str)] = &[
    ('\u{B5}', "\u{3BC}"),
    ('\u{DF}', "ss"),
    ('\u{149}', "\u{2BC}n"),
    ('\u{17F}', "s"),
    ('\u{345}', "\u{3B9}"),
    ('\u{3C2}', "\u{3C3}"),
    ('\u{3D0}', "\u{3B2}"),
    ('\u{3D1}', "\u{3B8}"),
    ('\u{3D5}', "\u{3C6}"),
    ('\u{3D6}', "\u{3C0}"),
    ('\u{3F0}', "\u{3BA}"),
    ('\u{3F1}', "\u{3C1}"),
    ('\u{3F5}', "\u{3B5}"),
    ('\u{587}', "\u{565}\u{582}"),
    ('\u{1E9A}', "a\u{2BE}"),
    ('\u{1E9E}', "ss"),
    ('\u{FB00}', "ff"),
    ('\u{FB01}', "fi"),
    ('\u{FB02}', "fl"),
    ('\u{FB03}', "ffi"),
    ('\u{FB04}', "ffl"),
    ('\u{FB05}', "st"),
    ('\u{FB06}', "st"),
    ('\u{FB13}', "\u{574}\u{576}"),
    ('\u{FB14}', "\u{574}\u{565}"),
    ('\u{FB15}', "\u{574}\u{56B}"),
    ('\u{FB16}', "\u{57E}\u{576}"),
    ('\u{FB17}', "\u{574}\u{56D}"),
];

/// Unicode's full case folding of one scalar (`CaseFolding.txt`, statuses C and F), as ICU's
/// case-insensitive regular expressions fold a literal and the text it is matched against: its
/// lowercase mapping, except the scalars in `FULL_CASE_FOLD_EXCEPTIONS`. Two strings fold alike
/// here exactly when their full case foldings are equal.
fn full_case_fold(c: char) -> impl Iterator<Item = char> {
    let folded = FULL_CASE_FOLD_EXCEPTIONS
        .binary_search_by_key(&c, |(from, _)| *from)
        .ok()
        .map(|index| FULL_CASE_FOLD_EXCEPTIONS[index].1);
    let lower = folded.is_none().then(|| c.to_lowercase());
    folded
        .into_iter()
        .flat_map(str::chars)
        .chain(lower.into_iter().flatten())
}

/// The scalars of `text` each fully case-folded, for matching as ICU's `(?i)` matches a literal.
pub(crate) fn full_case_folded(text: &str) -> Vec<char> {
    text.chars().flat_map(full_case_fold).collect()
}

/// Where a literal whose full case folding is `folded` ends when it matches `text` from byte
/// `at` in any case, as ICU's case-insensitive string match does: the text is folded a scalar at
/// a time, and a match may not end inside one scalar's folding ("ss" matches "ß", "s" does not).
pub(crate) fn full_case_match(text: &str, at: usize, folded: &[char]) -> Option<usize> {
    let mut want = folded.iter();
    let mut end = at;
    let mut rest = text[at..].chars();
    while want.len() > 0 {
        let c = rest.next()?;
        for f in full_case_fold(c) {
            if want.next() != Some(&f) {
                return None;
            }
        }
        end += c.len_utf8();
    }
    Some(end)
}

/// Swift's `caseInsensitiveCompare(_:) == .orderedSame`: equal once each is case-folded as
/// Foundation folds (so "Straße" is "STRASSE"), by canonical equivalence.
pub(crate) fn case_insensitive_equal(a: &str, b: &str) -> bool {
    let key = |text: &str| -> String {
        let folded: String = text.nfd().flat_map(case_fold).collect();
        folded.nfd().collect()
    };
    a == b || key(a) == key(b)
}

/// Each scalar whose full case folding, lowercased, is not its lowercase mapping, in scalar
/// order (generated from Python's `str.casefold`, Unicode 15.1).
const FULL_CASE_FOLD_EXCEPTIONS: &[(char, &str)] = &[
    ('\u{B5}', "\u{3BC}"),
    ('\u{DF}', "ss"),
    ('\u{149}', "\u{2BC}n"),
    ('\u{17F}', "s"),
    ('\u{1F0}', "j\u{30C}"),
    ('\u{345}', "\u{3B9}"),
    ('\u{390}', "\u{3B9}\u{308}\u{301}"),
    ('\u{3B0}', "\u{3C5}\u{308}\u{301}"),
    ('\u{3C2}', "\u{3C3}"),
    ('\u{3D0}', "\u{3B2}"),
    ('\u{3D1}', "\u{3B8}"),
    ('\u{3D5}', "\u{3C6}"),
    ('\u{3D6}', "\u{3C0}"),
    ('\u{3F0}', "\u{3BA}"),
    ('\u{3F1}', "\u{3C1}"),
    ('\u{3F5}', "\u{3B5}"),
    ('\u{587}', "\u{565}\u{582}"),
    ('\u{1C80}', "\u{432}"),
    ('\u{1C81}', "\u{434}"),
    ('\u{1C82}', "\u{43E}"),
    ('\u{1C83}', "\u{441}"),
    ('\u{1C84}', "\u{442}"),
    ('\u{1C85}', "\u{442}"),
    ('\u{1C86}', "\u{44A}"),
    ('\u{1C87}', "\u{463}"),
    ('\u{1C88}', "\u{A64B}"),
    ('\u{1E96}', "h\u{331}"),
    ('\u{1E97}', "t\u{308}"),
    ('\u{1E98}', "w\u{30A}"),
    ('\u{1E99}', "y\u{30A}"),
    ('\u{1E9A}', "a\u{2BE}"),
    ('\u{1E9B}', "\u{1E61}"),
    ('\u{1E9E}', "ss"),
    ('\u{1F50}', "\u{3C5}\u{313}"),
    ('\u{1F52}', "\u{3C5}\u{313}\u{300}"),
    ('\u{1F54}', "\u{3C5}\u{313}\u{301}"),
    ('\u{1F56}', "\u{3C5}\u{313}\u{342}"),
    ('\u{1F80}', "\u{1F00}\u{3B9}"),
    ('\u{1F81}', "\u{1F01}\u{3B9}"),
    ('\u{1F82}', "\u{1F02}\u{3B9}"),
    ('\u{1F83}', "\u{1F03}\u{3B9}"),
    ('\u{1F84}', "\u{1F04}\u{3B9}"),
    ('\u{1F85}', "\u{1F05}\u{3B9}"),
    ('\u{1F86}', "\u{1F06}\u{3B9}"),
    ('\u{1F87}', "\u{1F07}\u{3B9}"),
    ('\u{1F88}', "\u{1F00}\u{3B9}"),
    ('\u{1F89}', "\u{1F01}\u{3B9}"),
    ('\u{1F8A}', "\u{1F02}\u{3B9}"),
    ('\u{1F8B}', "\u{1F03}\u{3B9}"),
    ('\u{1F8C}', "\u{1F04}\u{3B9}"),
    ('\u{1F8D}', "\u{1F05}\u{3B9}"),
    ('\u{1F8E}', "\u{1F06}\u{3B9}"),
    ('\u{1F8F}', "\u{1F07}\u{3B9}"),
    ('\u{1F90}', "\u{1F20}\u{3B9}"),
    ('\u{1F91}', "\u{1F21}\u{3B9}"),
    ('\u{1F92}', "\u{1F22}\u{3B9}"),
    ('\u{1F93}', "\u{1F23}\u{3B9}"),
    ('\u{1F94}', "\u{1F24}\u{3B9}"),
    ('\u{1F95}', "\u{1F25}\u{3B9}"),
    ('\u{1F96}', "\u{1F26}\u{3B9}"),
    ('\u{1F97}', "\u{1F27}\u{3B9}"),
    ('\u{1F98}', "\u{1F20}\u{3B9}"),
    ('\u{1F99}', "\u{1F21}\u{3B9}"),
    ('\u{1F9A}', "\u{1F22}\u{3B9}"),
    ('\u{1F9B}', "\u{1F23}\u{3B9}"),
    ('\u{1F9C}', "\u{1F24}\u{3B9}"),
    ('\u{1F9D}', "\u{1F25}\u{3B9}"),
    ('\u{1F9E}', "\u{1F26}\u{3B9}"),
    ('\u{1F9F}', "\u{1F27}\u{3B9}"),
    ('\u{1FA0}', "\u{1F60}\u{3B9}"),
    ('\u{1FA1}', "\u{1F61}\u{3B9}"),
    ('\u{1FA2}', "\u{1F62}\u{3B9}"),
    ('\u{1FA3}', "\u{1F63}\u{3B9}"),
    ('\u{1FA4}', "\u{1F64}\u{3B9}"),
    ('\u{1FA5}', "\u{1F65}\u{3B9}"),
    ('\u{1FA6}', "\u{1F66}\u{3B9}"),
    ('\u{1FA7}', "\u{1F67}\u{3B9}"),
    ('\u{1FA8}', "\u{1F60}\u{3B9}"),
    ('\u{1FA9}', "\u{1F61}\u{3B9}"),
    ('\u{1FAA}', "\u{1F62}\u{3B9}"),
    ('\u{1FAB}', "\u{1F63}\u{3B9}"),
    ('\u{1FAC}', "\u{1F64}\u{3B9}"),
    ('\u{1FAD}', "\u{1F65}\u{3B9}"),
    ('\u{1FAE}', "\u{1F66}\u{3B9}"),
    ('\u{1FAF}', "\u{1F67}\u{3B9}"),
    ('\u{1FB2}', "\u{1F70}\u{3B9}"),
    ('\u{1FB3}', "\u{3B1}\u{3B9}"),
    ('\u{1FB4}', "\u{3AC}\u{3B9}"),
    ('\u{1FB6}', "\u{3B1}\u{342}"),
    ('\u{1FB7}', "\u{3B1}\u{342}\u{3B9}"),
    ('\u{1FBC}', "\u{3B1}\u{3B9}"),
    ('\u{1FBE}', "\u{3B9}"),
    ('\u{1FC2}', "\u{1F74}\u{3B9}"),
    ('\u{1FC3}', "\u{3B7}\u{3B9}"),
    ('\u{1FC4}', "\u{3AE}\u{3B9}"),
    ('\u{1FC6}', "\u{3B7}\u{342}"),
    ('\u{1FC7}', "\u{3B7}\u{342}\u{3B9}"),
    ('\u{1FCC}', "\u{3B7}\u{3B9}"),
    ('\u{1FD2}', "\u{3B9}\u{308}\u{300}"),
    ('\u{1FD3}', "\u{3B9}\u{308}\u{301}"),
    ('\u{1FD6}', "\u{3B9}\u{342}"),
    ('\u{1FD7}', "\u{3B9}\u{308}\u{342}"),
    ('\u{1FE2}', "\u{3C5}\u{308}\u{300}"),
    ('\u{1FE3}', "\u{3C5}\u{308}\u{301}"),
    ('\u{1FE4}', "\u{3C1}\u{313}"),
    ('\u{1FE6}', "\u{3C5}\u{342}"),
    ('\u{1FE7}', "\u{3C5}\u{308}\u{342}"),
    ('\u{1FF2}', "\u{1F7C}\u{3B9}"),
    ('\u{1FF3}', "\u{3C9}\u{3B9}"),
    ('\u{1FF4}', "\u{3CE}\u{3B9}"),
    ('\u{1FF6}', "\u{3C9}\u{342}"),
    ('\u{1FF7}', "\u{3C9}\u{342}\u{3B9}"),
    ('\u{1FFC}', "\u{3C9}\u{3B9}"),
    ('\u{FB00}', "ff"),
    ('\u{FB01}', "fi"),
    ('\u{FB02}', "fl"),
    ('\u{FB03}', "ffi"),
    ('\u{FB04}', "ffl"),
    ('\u{FB05}', "st"),
    ('\u{FB06}', "st"),
    ('\u{FB13}', "\u{574}\u{576}"),
    ('\u{FB14}', "\u{574}\u{565}"),
    ('\u{FB15}', "\u{574}\u{56B}"),
    ('\u{FB16}', "\u{57E}\u{576}"),
    ('\u{FB17}', "\u{574}\u{56D}"),
];

/// Swift's `hasPrefix`: whole clusters, compared by canonical equivalence.
pub(crate) fn has_prefix(text: &str, prefix: &str) -> bool {
    let mut characters = text.graphemes(true);
    prefix
        .graphemes(true)
        .all(|p| characters.next().is_some_and(|c| canonically_equal(c, p)))
}

/// Swift's `contains` on strings with Foundation imported (`range(of:) != nil`): a run of
/// whole clusters, compared by canonical equivalence; never the empty string.
pub(crate) fn contains(text: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    // ASCII without CR is one cluster per byte and has no other spelling.
    if text.is_ascii() && needle.is_ascii() && !text.contains('\r') {
        return text.contains(needle);
    }
    let hay: Vec<&str> = text.graphemes(true).collect();
    let want: Vec<&str> = needle.graphemes(true).collect();
    hay.windows(want.len())
        .any(|w| w.iter().zip(&want).all(|(a, b)| canonically_equal(a, b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_case_folding() {
        assert!(
            FULL_CASE_FOLD_EXCEPTIONS
                .windows(2)
                .all(|w| w[0].0 < w[1].0)
        );
        let fold = |text: &str| full_case_folded(text).into_iter().collect::<String>();
        assert_eq!(fold("STRAẞE Straße"), "strasse strasse");
        assert_eq!(fold("ᾼ ﬃ ſ ς"), "αι ffi s σ");
        assert_eq!(full_case_match("ßa", 0, &['s']), None);
        assert_eq!(full_case_match("ßa", 0, &['s', 's']), Some(2));
        assert!(case_insensitive_equal("Straße", "STRASSE"));
        assert!(!case_insensitive_equal("Straße", "STRASE"));
    }

    /// `NSString.range(of: "")` finds nothing.
    #[test]
    fn nothing_contains_the_empty_string() {
        assert!(!contains("abc", ""));
        assert!(!contains("", ""));
        assert!(contains("abc", "b"));
    }

    /// The sets as Swift 6 on macOS reports them (`CharacterSet.contains` over every
    /// scalar).
    const SWIFT_WHITESPACES: &[u32] = &[
        0x9, 0x20, 0xA0, 0x1680, 0x2000, 0x2001, 0x2002, 0x2003, 0x2004, 0x2005, 0x2006, 0x2007,
        0x2008, 0x2009, 0x200A, 0x200B, 0x202F, 0x205F, 0x3000,
    ];
    const SWIFT_NEWLINES: &[u32] = &[0xA, 0xB, 0xC, 0xD, 0x85, 0x2028, 0x2029];

    #[test]
    fn sets_match_foundation_for_every_scalar() {
        for c in (0..=0x10FFFF).filter_map(char::from_u32) {
            let v = c as u32;
            assert_eq!(is_whitespace(c), SWIFT_WHITESPACES.contains(&v), "{c:?}");
            assert_eq!(is_newline(c), SWIFT_NEWLINES.contains(&v), "{c:?}");
        }
    }

    #[test]
    fn trimming_takes_zero_width_space_and_works_on_scalars() {
        assert_eq!(trim_whitespaces_and_newlines(" \u{200B}a\u{200B}\n"), "a");
        assert_eq!(trim_whitespaces_and_newlines("a \u{301}"), "a \u{301}");
        assert_eq!(trim_whitespaces_and_newlines(" \u{301}a"), "\u{301}a");
        assert_eq!(trim_whitespaces("\ta\n"), "a\n");
    }

    #[test]
    fn punctuation_and_symbols() {
        for c in ['.', '!', '-', '«', '$', '+', '😀', '\u{1F3FD}'] {
            assert!(is_punctuation_or_symbol(c), "{c:?}");
        }
        for c in ['a', ' ', '\u{301}', 'न', '\u{200B}'] {
            assert!(!is_punctuation_or_symbol(c), "{c:?}");
        }
    }

    #[test]
    fn a_whitespace_cluster_is_judged_by_its_first_scalar() {
        assert!(is_whitespace_character(" \u{301}"));
        assert!(is_whitespace_character("\r\n"));
        assert!(!is_whitespace_character("\u{200B}"));
        assert_eq!(
            split_on_whitespace(" a \u{301}b  c"),
            [(1, "a"), (5, "b"), (8, "c")]
        );
        assert_eq!(split_on_whitespace("a\u{200B}b"), [(0, "a\u{200B}b")]);
        assert!(split_on_whitespace(" \n").is_empty());
    }

    #[test]
    fn character_kinds() {
        assert!(is_uppercase("A"));
        assert!(is_uppercase("E\u{301}"));
        assert!(!is_uppercase("a"));
        assert!(!is_uppercase("_"));
        assert!(!is_uppercase("1"));
        assert!(is_number("7"));
        assert!(is_letter("\u{94B}"));
    }

    /// Swift 6 on macOS: `isLowercase`, `isUppercase`, `isPunctuation`, `isNewline`.
    #[test]
    fn case_punctuation_and_newline_as_swift() {
        for (character, lower, upper, punctuation, newline) in [
            ("a", true, false, false, false),
            ("A", false, true, false, false),
            ("e\u{301}", true, false, false, false),
            ("E\u{301}", false, true, false, false),
            ("1", false, false, false, false),
            ("_", false, false, true, false),
            ("न", false, false, false, false),
            ("ß", true, false, false, false),
            ("\u{2160}", false, true, false, false),
            ("ς", true, false, false, false),
            (".", false, false, true, false),
            ("«", false, false, true, false),
            ("$", false, false, false, false),
            ("\r\n", false, false, false, true),
        ] {
            assert_eq!(is_lowercase(character), lower, "{character:?}");
            assert_eq!(is_uppercase(character), upper, "{character:?}");
            assert_eq!(is_cased(character), lower || upper, "{character:?}");
            assert_eq!(
                is_punctuation_character(character),
                punctuation,
                "{character:?}"
            );
            assert_eq!(is_newline_character(character), newline, "{character:?}");
        }
        assert_eq!(trim_punctuation("“Priya,”"), "Priya");
        assert_eq!(trim_punctuation("$5"), "$5");
    }

    /// Swift 6's `count` on macOS: a Devanagari conjunct is one Character.
    #[test]
    fn counts_clusters_as_swift_does() {
        assert_eq!(character_count("e\u{301}न्दी"), 2);
        assert_eq!(character_count("न्दी"), 1);
        assert_eq!(character_count("हिन्दी"), 2);
        assert_eq!(character_count("क्ष"), 1);
    }

    #[test]
    fn lowercasing_has_no_final_sigma() {
        assert_eq!(lowercased("ΣΑΣ"), "σασ");
    }

    /// Foundation's fold on macOS (`en_US`): every scalar alone, and 30,000 mixed Latin and
    /// Devanagari strings, matched these rules exactly.
    #[test]
    fn folds_case_and_diacritics_as_foundation() {
        for (text, folded) in [
            ("José", "jose"),
            ("MEETING", "meeting"),
            ("ß", "ss"),
            ("İstanbul", "istanbul"),
            ("ﬁ", "fi"),
            ("Ǆ", "ǆ"),
            ("e\u{301}", "e"),
            ("ΣΑΣ", "σασ"),
            ("a\u{308}\u{308}", "a"),
            ("Å", "a"),
            ("ø đ ł æ", "ø đ ł æ"),
            ("Ⅻ", "ⅻ"),
            ("①", "①"),
            ("मुझे कल आना है", "मुझे कल आना है"),
            ("क\u{93C}", "क\u{93C}"),
            ("\u{958}", "\u{958}"),
            ("\u{1F80}", "α"),
            ("\u{2260}", "="),
            ("\u{219A}", "\u{219A}"),
            ("\u{1FCD}", "\u{1FCD}"),
            ("\u{301}", "\u{301}"),
            ("\u{915}\u{301}", "\u{915}"),
            ("a\u{941}", "a"),
            ("\u{915}\u{93C}\u{944}", "\u{915}\u{944}\u{93C}"),
            ("\u{915}\u{93C}\u{94B}", "\u{915}\u{93C}\u{94B}"),
            ("👍🏽", "👍🏽"),
            (
                "\u{921}\u{93C}\u{948} M\u{F8}\u{327}c",
                "\u{921}\u{948}\u{93C} m\u{F8}c",
            ),
        ] {
            assert_eq!(fold(text), folded, "{text:?}");
        }
    }

    #[test]
    fn comparisons_are_canonical_and_whole_clusters() {
        assert!(canonically_equal("\u{e9}", "e\u{301}"));
        assert!(!canonically_equal("e", "e\u{301}"));
        assert!(canonically_equal("\u{212A}", "K"));
        assert_eq!(canonical_key("\u{e9}"), canonical_key("e\u{301}"));
        assert!(has_prefix("<<<NAME", "<<<"));
        assert!(!has_prefix("<<<\u{301}NAME", "<<<"));
        assert!(!has_prefix("<<", "<<<"));
        assert!(contains("said SELECTED_TEXT here", "SELECTED_TEXT"));
        assert!(!contains("said SELECTED_TEXT\u{301} here", "SELECTED_TEXT"));
        assert!(contains("caf\u{E9}", "e\u{301}"));
    }
}
