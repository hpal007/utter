//! The Writing page's search: the trimmed query as a substring, ignoring case; an empty query keeps
//! everything.

use super::entry::{DictionaryEntry, Snippet};
use crate::unicode_text::{
    contains, is_punctuation_or_symbol, lowercased, trim_whitespaces_and_newlines,
};
use std::cmp::Ordering;
use unicode_normalization::UnicodeNormalization;

/// Entries sorted by word ignoring case, kept when the word, what it is written as, or its kind
/// contains the query.
pub fn entries<'a>(entries: &'a [DictionaryEntry], query: &str) -> Vec<&'a DictionaryEntry> {
    let mut sorted: Vec<&DictionaryEntry> = entries.iter().collect();
    sorted.sort_by(|a, b| compare_words(&a.word, &b.word));
    let needle = normalized(query);
    if needle.is_empty() {
        return sorted;
    }
    sorted
        .into_iter()
        .filter(|e| {
            contains(&lowercased(&e.word), &needle)
                || contains(&lowercased(e.write.as_deref().unwrap_or("")), &needle)
                || contains(&lowercased(e.kind.title()), &needle)
        })
        .collect()
}

/// Snippets in their own order, kept when the trigger or the text it expands to contains the
/// query.
pub fn snippets<'a>(snippets: &'a [Snippet], query: &str) -> Vec<&'a Snippet> {
    let needle = normalized(query);
    snippets
        .iter()
        .filter(|s| {
            needle.is_empty()
                || contains(&lowercased(&s.command), &needle)
                || contains(&lowercased(&s.payload), &needle)
        })
        .collect()
}

/// Whether `query` filters anything at all.
pub fn is_active(query: &str) -> bool {
    !normalized(query).is_empty()
}

/// The query trimmed and lowercased.
fn normalized(query: &str) -> String {
    lowercased(trim_whitespaces_and_newlines(query))
}

/// Orders words as a case-insensitive localized compare does (Unicode collation at secondary
/// strength): the Unicode Collation Algorithm's first level (letters, digits and punctuation,
/// accents and case set aside), then its second (accents), never case. Words equal at both are
/// `Equal`, and the stable sort keeps their order. The weights are DUCET's for ASCII, Latin-1, Latin Extended-A,
/// the combining diacritics, the common dashes and quotes, and the euro and rupee signs; another
/// character takes the weights of its compatibility decomposition ("ﬁ" is "fi"), else sorts just
/// before the digits when it is punctuation, a symbol or a space, and after every letter here when
/// it is not, in scalar order.
fn compare_words(a: &str, b: &str) -> Ordering {
    let (a, b) = (collation_elements(a), collation_elements(b));
    let primaries = |elements: &[(u64, u16)]| -> Vec<u64> {
        elements.iter().map(|e| e.0).filter(|&p| p != 0).collect()
    };
    let secondaries = |elements: &[(u64, u16)]| -> Vec<u16> {
        elements.iter().map(|e| e.1).filter(|&s| s != 0).collect()
    };
    primaries(&a)
        .cmp(&primaries(&b))
        .then_with(|| secondaries(&a).cmp(&secondaries(&b)))
}

/// Primary weights past DUCET's: the scalar below, the ordering bucket above.
const SCALAR_BITS: u32 = 21;
/// DUCET's weight for U+0030 DIGIT ZERO.
const DIGIT_ZERO: u64 = 0x1F98;

/// Each scalar of `text`, lowercased and canonically decomposed, as (primary, secondary) weights.
fn collation_elements(text: &str) -> Vec<(u64, u16)> {
    let mut elements = Vec::with_capacity(text.len());
    for c in lowercased(text).nfd() {
        push_elements(c, &mut elements);
    }
    elements
}

/// Appends the collation elements of one scalar: from the table, else from its compatibility
/// decomposition, else a synthetic weight in scalar order.
fn push_elements(c: char, elements: &mut Vec<(u64, u16)>) {
    if let Ok(index) = DUCET.binary_search_by_key(&c, |(from, _)| *from) {
        let weights = DUCET[index].1.iter();
        elements.extend(weights.map(|&(p, s)| (if p == 0 { 0 } else { p << SCALAR_BITS }, s)));
        return;
    }
    let mut parts = Vec::with_capacity(4);
    unicode_normalization::char::decompose_compatible(c, |part| parts.push(part));
    if parts != [c] {
        for part in lowercased(&parts.into_iter().collect::<String>()).nfd() {
            push_elements(part, elements);
        }
        return;
    }
    let bucket = if c.is_whitespace() || is_punctuation_or_symbol(c) {
        DIGIT_ZERO - 1
    } else {
        u64::from(u32::MAX)
    };
    elements.push(((bucket << SCALAR_BITS) | u64::from(u32::from(c)), 0x20));
}

/// DUCET 13.0 (`allkeys.txt`): each lowercase, undecomposable scalar in U+0020 to U+017F, U+0300
/// to U+036F and U+2010 to U+2027, and U+20AC and U+20B9, with its (primary, secondary) weights.
const DUCET: &[(char, &[(u64, u16)])] = &[
    ('\u{20}', &[(0x209, 0x20)]),
    ('\u{21}', &[(0x267, 0x20)]),
    ('\u{22}', &[(0x31D, 0x20)]),
    ('\u{23}', &[(0x3AC, 0x20)]),
    ('\u{24}', &[(0x1F64, 0x20)]),
    ('\u{25}', &[(0x3AD, 0x20)]),
    ('\u{26}', &[(0x3A9, 0x20)]),
    ('\u{27}', &[(0x316, 0x20)]),
    ('\u{28}', &[(0x328, 0x20)]),
    ('\u{29}', &[(0x329, 0x20)]),
    ('\u{2A}', &[(0x3A1, 0x20)]),
    ('\u{2B}', &[(0x666, 0x20)]),
    ('\u{2C}', &[(0x223, 0x20)]),
    ('\u{2D}', &[(0x20D, 0x20)]),
    ('\u{2E}', &[(0x27E, 0x20)]),
    ('\u{2F}', &[(0x3A6, 0x20)]),
    ('\u{30}', &[(0x1F98, 0x20)]),
    ('\u{31}', &[(0x1F99, 0x20)]),
    ('\u{32}', &[(0x1F9A, 0x20)]),
    ('\u{33}', &[(0x1F9B, 0x20)]),
    ('\u{34}', &[(0x1F9C, 0x20)]),
    ('\u{35}', &[(0x1F9D, 0x20)]),
    ('\u{36}', &[(0x1F9E, 0x20)]),
    ('\u{37}', &[(0x1F9F, 0x20)]),
    ('\u{38}', &[(0x1FA0, 0x20)]),
    ('\u{39}', &[(0x1FA1, 0x20)]),
    ('\u{3A}', &[(0x240, 0x20)]),
    ('\u{3B}', &[(0x23A, 0x20)]),
    ('\u{3C}', &[(0x66A, 0x20)]),
    ('\u{3D}', &[(0x66B, 0x20)]),
    ('\u{3E}', &[(0x66C, 0x20)]),
    ('\u{3F}', &[(0x26D, 0x20)]),
    ('\u{40}', &[(0x3A0, 0x20)]),
    ('\u{5B}', &[(0x32A, 0x20)]),
    ('\u{5C}', &[(0x3A7, 0x20)]),
    ('\u{5D}', &[(0x32B, 0x20)]),
    ('\u{5E}', &[(0x4B7, 0x20)]),
    ('\u{5F}', &[(0x20B, 0x20)]),
    ('\u{60}', &[(0x4B4, 0x20)]),
    ('\u{61}', &[(0x1FA2, 0x20)]),
    ('\u{62}', &[(0x1FBC, 0x20)]),
    ('\u{63}', &[(0x1FD6, 0x20)]),
    ('\u{64}', &[(0x1FEB, 0x20)]),
    ('\u{65}', &[(0x2007, 0x20)]),
    ('\u{66}', &[(0x2042, 0x20)]),
    ('\u{67}', &[(0x2051, 0x20)]),
    ('\u{68}', &[(0x2075, 0x20)]),
    ('\u{69}', &[(0x2090, 0x20)]),
    ('\u{6A}', &[(0x20AB, 0x20)]),
    ('\u{6B}', &[(0x20C4, 0x20)]),
    ('\u{6C}', &[(0x20D6, 0x20)]),
    ('\u{6D}', &[(0x2109, 0x20)]),
    ('\u{6E}', &[(0x2118, 0x20)]),
    ('\u{6F}', &[(0x213C, 0x20)]),
    ('\u{70}', &[(0x216B, 0x20)]),
    ('\u{71}', &[(0x2180, 0x20)]),
    ('\u{72}', &[(0x2193, 0x20)]),
    ('\u{73}', &[(0x21D2, 0x20)]),
    ('\u{74}', &[(0x21F7, 0x20)]),
    ('\u{75}', &[(0x2217, 0x20)]),
    ('\u{76}', &[(0x2247, 0x20)]),
    ('\u{77}', &[(0x2259, 0x20)]),
    ('\u{78}', &[(0x2264, 0x20)]),
    ('\u{79}', &[(0x2270, 0x20)]),
    ('\u{7A}', &[(0x2286, 0x20)]),
    ('\u{7B}', &[(0x32C, 0x20)]),
    ('\u{7C}', &[(0x66E, 0x20)]),
    ('\u{7D}', &[(0x32D, 0x20)]),
    ('\u{7E}', &[(0x670, 0x20)]),
    ('\u{A0}', &[(0x209, 0x20)]),
    ('\u{A1}', &[(0x268, 0x20)]),
    ('\u{A2}', &[(0x1F63, 0x20)]),
    ('\u{A3}', &[(0x1F65, 0x20)]),
    ('\u{A4}', &[(0x1F62, 0x20)]),
    ('\u{A5}', &[(0x1F66, 0x20)]),
    ('\u{A6}', &[(0x66F, 0x20)]),
    ('\u{A7}', &[(0x39A, 0x20)]),
    ('\u{A8}', &[(0x4BB, 0x20)]),
    ('\u{A9}', &[(0x5D2, 0x20)]),
    ('\u{AA}', &[(0x1FA2, 0x20)]),
    ('\u{AB}', &[(0x326, 0x20)]),
    ('\u{AC}', &[(0x66D, 0x20)]),
    ('\u{AD}', &[(0x0, 0x0)]),
    ('\u{AE}', &[(0x5D4, 0x20)]),
    ('\u{AF}', &[(0x4B8, 0x20)]),
    ('\u{B0}', &[(0x52A, 0x20)]),
    ('\u{B1}', &[(0x667, 0x20)]),
    ('\u{B2}', &[(0x1F9A, 0x20)]),
    ('\u{B3}', &[(0x1F9B, 0x20)]),
    ('\u{B4}', &[(0x4B5, 0x20)]),
    ('\u{B5}', &[(0x2330, 0x20)]),
    ('\u{B6}', &[(0x39C, 0x20)]),
    ('\u{B7}', &[(0x293, 0x20)]),
    ('\u{B8}', &[(0x4BE, 0x20)]),
    ('\u{B9}', &[(0x1F99, 0x20)]),
    ('\u{BA}', &[(0x213C, 0x20)]),
    ('\u{BB}', &[(0x327, 0x20)]),
    ('\u{BC}', &[(0x1F99, 0x20), (0x676, 0x20), (0x1F9C, 0x20)]),
    ('\u{BD}', &[(0x1F99, 0x20), (0x676, 0x20), (0x1F9A, 0x20)]),
    ('\u{BE}', &[(0x1F9B, 0x20), (0x676, 0x20), (0x1F9C, 0x20)]),
    ('\u{BF}', &[(0x26E, 0x20)]),
    ('\u{D7}', &[(0x669, 0x20)]),
    ('\u{DF}', &[(0x21D2, 0x20), (0x0, 0x118), (0x21D2, 0x20)]),
    ('\u{E6}', &[(0x1FA2, 0x20), (0x0, 0x118), (0x2007, 0x20)]),
    ('\u{F0}', &[(0x1FEB, 0x20), (0x0, 0x118)]),
    ('\u{F7}', &[(0x668, 0x20)]),
    ('\u{F8}', &[(0x213C, 0x20), (0x0, 0x2F)]),
    ('\u{FE}', &[(0x22B5, 0x20)]),
    ('\u{111}', &[(0x1FEB, 0x20), (0x0, 0x39)]),
    ('\u{127}', &[(0x2075, 0x20), (0x0, 0x39)]),
    ('\u{131}', &[(0x2094, 0x20)]),
    ('\u{133}', &[(0x2090, 0x20), (0x20AB, 0x20)]),
    ('\u{138}', &[(0x218F, 0x20)]),
    ('\u{140}', &[(0x20D6, 0x20), (0x0, 0x118)]),
    ('\u{142}', &[(0x20D6, 0x20), (0x0, 0x39)]),
    ('\u{149}', &[(0x22E3, 0x20), (0x2118, 0x20)]),
    ('\u{14B}', &[(0x2137, 0x20)]),
    ('\u{153}', &[(0x213C, 0x20), (0x0, 0x118), (0x2007, 0x20)]),
    ('\u{167}', &[(0x21FC, 0x20)]),
    ('\u{17F}', &[(0x21D2, 0x20), (0x0, 0x119)]),
    ('\u{300}', &[(0x0, 0x25)]),
    ('\u{301}', &[(0x0, 0x24)]),
    ('\u{302}', &[(0x0, 0x27)]),
    ('\u{303}', &[(0x0, 0x2D)]),
    ('\u{304}', &[(0x0, 0x32)]),
    ('\u{305}', &[(0x0, 0x3A)]),
    ('\u{306}', &[(0x0, 0x26)]),
    ('\u{307}', &[(0x0, 0x2E)]),
    ('\u{308}', &[(0x0, 0x2B)]),
    ('\u{309}', &[(0x0, 0x3B)]),
    ('\u{30A}', &[(0x0, 0x29)]),
    ('\u{30B}', &[(0x0, 0x2C)]),
    ('\u{30C}', &[(0x0, 0x28)]),
    ('\u{30D}', &[(0x0, 0x33)]),
    ('\u{30E}', &[(0x0, 0x33)]),
    ('\u{30F}', &[(0x0, 0x3C)]),
    ('\u{310}', &[(0x0, 0x3D)]),
    ('\u{311}', &[(0x0, 0x3E)]),
    ('\u{312}', &[(0x0, 0x33)]),
    ('\u{313}', &[(0x0, 0x22)]),
    ('\u{314}', &[(0x0, 0x23)]),
    ('\u{315}', &[(0x0, 0x33)]),
    ('\u{316}', &[(0x0, 0x34)]),
    ('\u{317}', &[(0x0, 0x34)]),
    ('\u{318}', &[(0x0, 0x34)]),
    ('\u{319}', &[(0x0, 0x34)]),
    ('\u{31A}', &[(0x0, 0x33)]),
    ('\u{31B}', &[(0x0, 0x3F)]),
    ('\u{31C}', &[(0x0, 0x34)]),
    ('\u{31D}', &[(0x0, 0x34)]),
    ('\u{31E}', &[(0x0, 0x34)]),
    ('\u{31F}', &[(0x0, 0x34)]),
    ('\u{320}', &[(0x0, 0x34)]),
    ('\u{321}', &[(0x0, 0x40)]),
    ('\u{322}', &[(0x0, 0x41)]),
    ('\u{323}', &[(0x0, 0x42)]),
    ('\u{324}', &[(0x0, 0x43)]),
    ('\u{325}', &[(0x0, 0x44)]),
    ('\u{326}', &[(0x0, 0x45)]),
    ('\u{327}', &[(0x0, 0x30)]),
    ('\u{328}', &[(0x0, 0x31)]),
    ('\u{329}', &[(0x0, 0x34)]),
    ('\u{32A}', &[(0x0, 0x34)]),
    ('\u{32B}', &[(0x0, 0x34)]),
    ('\u{32C}', &[(0x0, 0x34)]),
    ('\u{32D}', &[(0x0, 0x46)]),
    ('\u{32E}', &[(0x0, 0x47)]),
    ('\u{32F}', &[(0x0, 0x34)]),
    ('\u{330}', &[(0x0, 0x48)]),
    ('\u{331}', &[(0x0, 0x49)]),
    ('\u{332}', &[(0x0, 0x21)]),
    ('\u{333}', &[(0x0, 0x34)]),
    ('\u{334}', &[(0x0, 0x4A)]),
    ('\u{335}', &[(0x0, 0x39)]),
    ('\u{336}', &[(0x0, 0x35)]),
    ('\u{337}', &[(0x0, 0x35)]),
    ('\u{338}', &[(0x0, 0x2F)]),
    ('\u{339}', &[(0x0, 0x4B)]),
    ('\u{33A}', &[(0x0, 0x34)]),
    ('\u{33B}', &[(0x0, 0x34)]),
    ('\u{33C}', &[(0x0, 0x34)]),
    ('\u{33D}', &[(0x0, 0x33)]),
    ('\u{33E}', &[(0x0, 0x33)]),
    ('\u{33F}', &[(0x0, 0x33)]),
    ('\u{342}', &[(0x0, 0x2A)]),
    ('\u{345}', &[(0x0, 0x4C)]),
    ('\u{346}', &[(0x0, 0x33)]),
    ('\u{347}', &[(0x0, 0x34)]),
    ('\u{348}', &[(0x0, 0x34)]),
    ('\u{349}', &[(0x0, 0x34)]),
    ('\u{34A}', &[(0x0, 0x33)]),
    ('\u{34B}', &[(0x0, 0x33)]),
    ('\u{34C}', &[(0x0, 0x33)]),
    ('\u{34D}', &[(0x0, 0x34)]),
    ('\u{34E}', &[(0x0, 0x34)]),
    ('\u{34F}', &[(0x0, 0x0)]),
    ('\u{350}', &[(0x0, 0x33)]),
    ('\u{351}', &[(0x0, 0x33)]),
    ('\u{352}', &[(0x0, 0x33)]),
    ('\u{353}', &[(0x0, 0x34)]),
    ('\u{354}', &[(0x0, 0x34)]),
    ('\u{355}', &[(0x0, 0x34)]),
    ('\u{356}', &[(0x0, 0x34)]),
    ('\u{357}', &[(0x0, 0x33)]),
    ('\u{358}', &[(0x0, 0x4D)]),
    ('\u{359}', &[(0x0, 0x34)]),
    ('\u{35A}', &[(0x0, 0x34)]),
    ('\u{35B}', &[(0x0, 0x33)]),
    ('\u{35C}', &[(0x0, 0x34)]),
    ('\u{35D}', &[(0x0, 0x33)]),
    ('\u{35E}', &[(0x0, 0x33)]),
    ('\u{35F}', &[(0x0, 0x34)]),
    ('\u{360}', &[(0x0, 0x4E)]),
    ('\u{361}', &[(0x0, 0x4F)]),
    ('\u{362}', &[(0x0, 0x34)]),
    ('\u{363}', &[(0x1FA2, 0x20)]),
    ('\u{364}', &[(0x2007, 0x20)]),
    ('\u{365}', &[(0x2090, 0x20)]),
    ('\u{366}', &[(0x213C, 0x20)]),
    ('\u{367}', &[(0x2217, 0x20)]),
    ('\u{368}', &[(0x1FD6, 0x20)]),
    ('\u{369}', &[(0x1FEB, 0x20)]),
    ('\u{36A}', &[(0x2075, 0x20)]),
    ('\u{36B}', &[(0x2109, 0x20)]),
    ('\u{36C}', &[(0x2193, 0x20)]),
    ('\u{36D}', &[(0x21F7, 0x20)]),
    ('\u{36E}', &[(0x2247, 0x20)]),
    ('\u{36F}', &[(0x2264, 0x20)]),
    ('\u{2010}', &[(0x213, 0x20)]),
    ('\u{2011}', &[(0x213, 0x20)]),
    ('\u{2012}', &[(0x214, 0x20)]),
    ('\u{2013}', &[(0x215, 0x20)]),
    ('\u{2014}', &[(0x216, 0x20)]),
    ('\u{2015}', &[(0x217, 0x20)]),
    ('\u{2016}', &[(0x394, 0x20)]),
    ('\u{2017}', &[(0x20C, 0x20)]),
    ('\u{2018}', &[(0x317, 0x20)]),
    ('\u{2019}', &[(0x318, 0x20)]),
    ('\u{201A}', &[(0x319, 0x20)]),
    ('\u{201B}', &[(0x31A, 0x20)]),
    ('\u{201C}', &[(0x31E, 0x20)]),
    ('\u{201D}', &[(0x31F, 0x20)]),
    ('\u{201E}', &[(0x320, 0x20)]),
    ('\u{201F}', &[(0x321, 0x20)]),
    ('\u{2020}', &[(0x3B3, 0x20)]),
    ('\u{2021}', &[(0x3B4, 0x20)]),
    ('\u{2022}', &[(0x3B9, 0x20)]),
    ('\u{2023}', &[(0x3BA, 0x20)]),
    ('\u{2024}', &[(0x27E, 0x20)]),
    ('\u{2025}', &[(0x27E, 0x20), (0x27E, 0x20)]),
    ('\u{2026}', &[(0x27E, 0x20), (0x27E, 0x20), (0x27E, 0x20)]),
    ('\u{2027}', &[(0x3BB, 0x20)]),
    ('\u{20AC}', &[(0x1F83, 0x20)]),
    ('\u{20B9}', &[(0x1F90, 0x20)]),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The order Perl's `Unicode::Collate` (DUCET 13.0, level 2, non-ignorable) gives; equal
    /// words keep their order.
    #[test]
    fn sorts_as_the_collation_algorithm_does() {
        let mut words = [
            "résumé",
            "resume",
            "Resume",
            "rèsume",
            "Zebra",
            "zebra",
            "Äpfel",
            "apple",
            "Apfel",
            "Øre",
            "ore",
            "oz",
            "Straße",
            "strasse",
            "Stras",
            "łódź",
            "lodz",
            "_private",
            "-dash",
            "—dash",
            ".dot",
            "~tilde",
            "#hash",
            "9lives",
            "10x",
            "co-op",
            "coop",
            "co op",
            "cœur",
            "coeur",
            "Ærø",
            "aero",
            "naïve",
            "naive",
            "ﬁx",
            "fix",
            "αλφα",
            "привет",
            "ёлка",
            "елка",
            "नमस्ते",
            "東京",
            "C++",
            "C#",
            "c",
            "Þór",
            "thor",
            "€uro",
            "$dollar",
        ];
        words.sort_by(|a, b| compare_words(a, b));
        assert_eq!(
            words,
            [
                "_private",
                "-dash",
                "—dash",
                ".dot",
                "#hash",
                "~tilde",
                "$dollar",
                "€uro",
                "10x",
                "9lives",
                "aero",
                "Ærø",
                "Apfel",
                "Äpfel",
                "apple",
                "c",
                "C#",
                "C++",
                "co op",
                "co-op",
                "coeur",
                "cœur",
                "coop",
                "ﬁx",
                "fix",
                "lodz",
                "łódź",
                "naive",
                "naïve",
                "ore",
                "Øre",
                "oz",
                "resume",
                "Resume",
                "résumé",
                "rèsume",
                "Stras",
                "strasse",
                "Straße",
                "thor",
                "Zebra",
                "zebra",
                "Þór",
                "αλφα",
                "елка",
                "ёлка",
                "привет",
                "नमस्ते",
                "東京",
            ]
        );
    }
}
