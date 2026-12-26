//! Numbers said in words, read as values and written as figures the way a person types them.
//!
//! [`written`] rewrites a transcript line: "thirty two percent" as "32%", "twenty thirty" as
//! "2030", "eight ninety three" as "893", "fifty lakh" as "50 lakh", "five lakh rupees" as
//! "₹5 lakh", "quarter one, twenty seven" as "Q1 '27", "five thirty pm" as "5:30 pm". English,
//! Hindi in Devanagari, and English said in Devanagari. It is rules alone, never a model, so no
//! number is made up: a run of number words it cannot read one way is left as said, and so is a
//! number below ten said alone ("two buckets", "the one who").
//!
//! [`values`] is every value the words of a line could mean, to check a summary's numbers against
//! what was said; [`figures`] the numbers a summary writes in figures.

use std::collections::HashSet;

/// A word of a spoken number.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Word {
    /// Nought to ninety-nine said as one word: "seven", "fifteen", "पच्चीस".
    Small(u64),
    /// Twenty to ninety, which a unit may follow: "twenty five".
    Tens(u64),
    Hundred,
    /// Thousand and up.
    Scale(u64),
}

/// `text` with each run of number words it can read written as a figure; everything else, its
/// spacing and punctuation as it was.
pub fn written(text: &str) -> String {
    let tokens = tokens(text);
    let start = text.len() - text.trim_start().len();
    let mut out = String::from(&text[..start]);
    let mut at = 0;
    while at < tokens.len() {
        let found = quarter(&tokens, at)
            .map(|(end, figure)| (end, Some(figure)))
            .or_else(|| number(&tokens, at));
        match found {
            // A run of number words read no one way: left as said, all of it.
            Some((end, None)) => {
                for token in &tokens[at..end] {
                    out.push_str(token.whole);
                    out.push_str(token.space);
                }
                at = end;
            }
            Some((end, Some(figure))) => {
                let last = &tokens[end - 1];
                out.push_str(tokens[at].lead);
                out.push_str(&figure);
                out.push_str(last.trail);
                out.push_str(last.space);
                at = end;
            }
            None => {
                out.push_str(tokens[at].whole);
                out.push_str(tokens[at].space);
                at += 1;
            }
        }
    }
    out
}

/// Every value, in whole hundredths, that `text` could say: its figures once written, and each
/// stretch of number words read on its own, so "six four hundred" gives 400 as well as 6 and 4.
pub fn values(text: &str) -> HashSet<u64> {
    let mut said: HashSet<u64> = figures(&written(text)).into_iter().collect();
    let mut run: Vec<Word> = Vec::new();
    let mut flush = |run: &mut Vec<Word>| {
        for from in 0..run.len() {
            for to in from + 1..=run.len().min(from + LONGEST_STRETCH) {
                if let Some(value) = read(&run[from..to]) {
                    said.insert(value.saturating_mul(100));
                }
            }
        }
        run.clear();
    };
    for token in tokens(text) {
        if let Some(words) = words_of(token.core) {
            run.extend(words);
        } else if !(fold(token.core) == "and" && !run.is_empty()) {
            flush(&mut run);
        }
    }
    flush(&mut run);
    said
}

/// The most number words [`values`] reads as one stretch: more is no one number.
const LONGEST_STRETCH: usize = 8;

/// The numbers written in figures in `text`, as whole hundredths: "2,500", "1.5", "2 crore"
/// (and 2 itself), "₹500", and a year said short ("'27" as 27 and 2027). A figure joined to
/// letters, as in a name ("A01", "Tools1", "B2B"), or after "Speaker", is not a number.
pub fn figures(text: &str) -> Vec<u64> {
    let mut numbers = Vec::new();
    let words: Vec<&str> = text.split_whitespace().collect();
    for (at, said) in words.iter().enumerate() {
        let bare = said.trim_matches(|c: char| !c.is_alphanumeric() && c != '.' && c != ',');
        let bare = bare.trim_matches(|c: char| c == '.' || c == ',');
        let bare = bare.trim_start_matches('₹');
        let Some(value) = figure(bare) else {
            continue;
        };
        if at > 0 && words[at - 1].eq_ignore_ascii_case("speaker") {
            continue;
        }
        numbers.push(value);
        let short_year = said.starts_with(['\'', '\u{2019}']) && bare.len() == 2;
        if short_year {
            numbers.push(value + 2_000 * 100);
        }
        let next = words.get(at + 1).map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        });
        if let Some(Word::Scale(scale)) = next.as_deref().map(fold).as_deref().and_then(word) {
            numbers.push(value.saturating_mul(scale));
        }
    }
    numbers
}

/// `word` as a figure in whole hundredths ("2,500", "1.5", "०५"), or `None` for anything else.
pub(crate) fn figure(word: &str) -> Option<u64> {
    if word.is_empty()
        || !word
            .chars()
            .all(|c| digit(c).is_some() || c == ',' || c == '.')
    {
        return None;
    }
    let (whole, fraction) = word.split_once('.').unwrap_or((word, ""));
    if whole.is_empty() || fraction.contains(['.', ',']) || fraction.chars().count() > 2 {
        return None;
    }
    let mut value: u64 = 0;
    for c in whole.chars().filter(|&c| c != ',') {
        value = value.checked_mul(10)?.checked_add(digit(c)?)?;
    }
    let mut hundredths = value.checked_mul(100)?;
    for (place, c) in fraction.chars().enumerate() {
        hundredths = hundredths.checked_add(digit(c)? * if place == 0 { 10 } else { 1 })?;
    }
    Some(hundredths)
}

/// An ASCII or Devanagari digit's value.
fn digit(c: char) -> Option<u64> {
    match c {
        '0'..='9' => Some(u64::from(c) - u64::from('0')),
        '०'..='९' => Some(u64::from(c) - u64::from('०')),
        _ => None,
    }
}

/// A word as said: what is before it (`lead`) and after it (`trail`) that is not part of it,
/// and the space that follows.
#[derive(Debug)]
struct Token<'a> {
    whole: &'a str,
    lead: &'a str,
    core: &'a str,
    trail: &'a str,
    space: &'a str,
}

/// The words of `text`, each with the space after it.
fn tokens(text: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let (whole, after) = rest.split_at(end);
        let gap = after.len() - after.trim_start().len();
        let (space, next) = after.split_at(gap);
        let kept = |c: char| c.is_alphanumeric() || is_mark(c);
        let (lead, core, trail) = match (whole.find(kept), whole.rfind(kept)) {
            (Some(first), Some(last)) => {
                let last = last + whole[last..].chars().next().map_or(0, char::len_utf8);
                (&whole[..first], &whole[first..last], &whole[last..])
            }
            _ => (whole, "", ""),
        };
        tokens.push(Token {
            whole,
            lead,
            core,
            trail,
            space,
        });
        rest = next;
    }
    tokens
}

/// Whether a run of number words ends between `tokens[at - 1]` and `tokens[at]`: punctuation
/// is between them.
fn parted(tokens: &[Token], at: usize) -> bool {
    !tokens[at - 1].trail.is_empty() || !tokens[at].lead.is_empty()
}

/// A Devanagari sign kept inside a word (a vowel sign, the nukta, the virama), but not a danda.
fn is_mark(c: char) -> bool {
    ('\u{0900}'..='\u{097F}').contains(&c) && !matches!(c, '\u{0964}' | '\u{0965}')
}

/// A word as the number words are spelled here: lower case, no nukta, chandrabindu as anusvara.
fn fold(word: &str) -> String {
    word.to_lowercase()
        .chars()
        .filter(|&c| c != '\u{093C}')
        .map(|c| match c {
            '\u{0901}' => '\u{0902}',
            // A letter with its nukta written as one: the letter alone.
            '\u{0958}' => 'क',
            '\u{0959}' => 'ख',
            '\u{095A}' => 'ग',
            '\u{095B}' => 'ज',
            '\u{095C}' => 'ड',
            '\u{095D}' => 'ढ',
            '\u{095E}' => 'फ',
            '\u{095F}' => 'य',
            other => other,
        })
        .collect()
}

/// The number words a word is, "twenty-five" as two; `None` when any part is not one.
fn words_of(core: &str) -> Option<Vec<Word>> {
    if core.is_empty() {
        return None;
    }
    core.split('-').map(|part| word(&fold(part))).collect()
}

/// `folded` as a number word: English, Hindi in either script, or English said in Devanagari.
fn word(folded: &str) -> Option<Word> {
    if HUNDRED.contains(&folded) {
        return Some(Word::Hundred);
    }
    if let Some((scale, _)) = SCALES.iter().find(|(_, words)| words.contains(&folded)) {
        return Some(Word::Scale(*scale));
    }
    let small = |n: usize| Some(Word::Small(n as u64));
    if let Some(n) = ENGLISH.iter().position(|&w| w == folded) {
        return small(n);
    }
    if let Some(n) = HINDI.iter().position(|&w| w == folded) {
        return small(n);
    }
    if let Some((n, _)) = SPOKEN.iter().find(|(_, words)| words.contains(&folded)) {
        return small(*n);
    }
    ENGLISH_TENS
        .iter()
        .position(|&w| w == folded)
        .or_else(|| TENS_SPOKEN.iter().position(|&w| w == folded))
        .map(|t| Word::Tens(20 + 10 * t as u64))
}

/// A number under a hundred at `at`: "twenty five", "twenty", "seven", "पच्चीस". With where it
/// ends, and whether it was a tens and a unit.
fn group(words: &[Word], at: usize) -> Option<(u64, usize, bool)> {
    match *words.get(at)? {
        Word::Tens(tens) => match words.get(at + 1) {
            Some(&Word::Small(unit)) if (1..10).contains(&unit) => {
                Some((tens + unit, at + 2, true))
            }
            _ => Some((tens, at + 1, false)),
        },
        Word::Small(n) => Some((n, at + 1, false)),
        _ => None,
    }
}

/// A number under a thousand at `at`: "two hundred and five", "twenty five hundred", "hundred".
fn hundreds(words: &[Word], at: usize) -> Option<(u64, usize)> {
    let (mut value, mut end) = group(words, at).map_or((0, at), |(n, end, _)| (n, end));
    if words.get(end) == Some(&Word::Hundred) {
        value = value.max(1) * 100;
        end += 1;
        if let Some((n, after, _)) = group(words, end) {
            value += n;
            end = after;
        }
    }
    (end > at).then_some((value, end))
}

/// A run of number words read as one number.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Reading {
    value: u64,
    /// The largest scale said, if any.
    scale: Option<u64>,
    /// How many scales were said: "two lakh fifty thousand" has two.
    scales: usize,
    /// The run ends with a scale: "fifty lakh".
    ends_with_scale: bool,
    /// The run starts with a scale, as "thousand rupees" does.
    bare_scale: bool,
    /// Read as two numbers said side by side: "twenty thirty", "eight ninety three".
    side_by_side: bool,
    /// It says hundred or a scale.
    scaled: bool,
}

/// `words` as one number: hundreds then smaller and smaller scales ("two lakh fifty thousand
/// five hundred"), or two numbers said side by side as a year or a price ("twenty thirty",
/// "nineteen ninety", "eight ninety three"); `None` when they are not one number.
fn reading(words: &[Word]) -> Option<Reading> {
    let mut total: u64 = 0;
    let mut at = 0;
    let mut below = u64::MAX;
    let mut read = Reading {
        value: 0,
        scale: None,
        scales: 0,
        ends_with_scale: false,
        bare_scale: matches!(words.first(), Some(Word::Scale(_))),
        side_by_side: false,
        scaled: words
            .iter()
            .any(|w| matches!(w, Word::Hundred | Word::Scale(_))),
    };
    while at < words.len() {
        let (value, end) = match hundreds(words, at) {
            Some(found) => found,
            None if at == 0 => (1, 0),
            None => return side_by_side(words),
        };
        match words.get(end) {
            None => {
                read.value = total.checked_add(value)?;
                return Some(read);
            }
            Some(&Word::Scale(scale)) if scale < below => {
                total = total.checked_add(value.checked_mul(scale)?)?;
                below = scale;
                read.scale.get_or_insert(scale);
                read.scales += 1;
                at = end + 1;
            }
            _ => return side_by_side(words),
        }
    }
    read.value = total;
    read.ends_with_scale = true;
    Some(read)
}

/// Two numbers said side by side as one: a year ("twenty thirty", "nineteen ninety") or a
/// hundreds-and-tens ("eight ninety three"). "thirty forty" and "five thirty" are not one.
fn side_by_side(words: &[Word]) -> Option<Reading> {
    let (first, middle, _) = group(words, 0)?;
    let (second, end, two_words) = group(words, middle)?;
    let year = matches!(first, 19 | 20) && (10..100).contains(&second);
    let price = (1..10).contains(&first) && two_words;
    (end == words.len() && (year || price)).then_some(Reading {
        value: first * 100 + second,
        scale: None,
        scales: 0,
        ends_with_scale: false,
        bare_scale: false,
        side_by_side: true,
        scaled: false,
    })
}

/// `words` as one value, for [`values`].
fn read(words: &[Word]) -> Option<u64> {
    reading(words).map(|read| read.value)
}

/// A run of number words, as [`number`] collects it.
#[derive(Default)]
struct Run {
    words: Vec<Word>,
    /// The digits said after "point".
    decimals: String,
    /// The scale said after the decimals: "two point five crore".
    decimal_scale: Option<usize>,
    /// The tokens it takes.
    end: usize,
}

/// The run of number words at `at`, "a hundred", "one hundred and twenty", "two point five
/// crore" among them; `None` when `tokens[at]` starts none.
fn run(tokens: &[Token], at: usize) -> Option<Run> {
    let next_word = |j: usize| -> Option<Word> {
        if j >= tokens.len() || parted(tokens, j) {
            return None;
        }
        words_of(tokens[j].core)?.first().copied()
    };
    let mut run = Run::default();
    let mut decimals = false;
    let mut j = at;
    while j < tokens.len() {
        if j > at && parted(tokens, j) {
            break;
        }
        let folded = fold(tokens[j].core);
        let words = words_of(tokens[j].core);
        if decimals {
            match words.as_deref() {
                Some([Word::Small(d)]) if *d < 10 => {
                    run.decimals.push(char::from(b'0' + *d as u8));
                }
                Some([Word::Scale(_)]) if !run.decimals.is_empty() => {
                    run.decimal_scale = Some(j);
                    j += 1;
                    break;
                }
                _ => break,
            }
            j += 1;
            continue;
        }
        let scale_next = matches!(next_word(j + 1), Some(Word::Hundred | Word::Scale(_)));
        if j == at && folded == "a" && scale_next {
            run.words.push(Word::Small(1));
        } else if folded == "and"
            && matches!(run.words.last(), Some(Word::Hundred | Word::Scale(_)))
            && matches!(next_word(j + 1), Some(Word::Small(_) | Word::Tens(_)))
        {
            // "one hundred and twenty": the "and" goes with the number.
        } else if folded == "point"
            && !run.words.is_empty()
            && matches!(next_word(j + 1), Some(Word::Small(d)) if d < 10)
        {
            decimals = true;
        } else if let Some(words) = words {
            run.words.extend(words);
        } else {
            break;
        }
        j += 1;
    }
    run.end = j;
    (!run.words.is_empty()).then_some(run)
}

/// The run of number words at `at` written as a figure, with what it said after it (percent,
/// rupees, a time of day), and the token after them; no figure to leave it as said, and `None`
/// when no run starts at `at`.
fn number(tokens: &[Token], at: usize) -> Option<(usize, Option<String>)> {
    if let Some((end, figure)) = figure_with_unit(tokens, at) {
        return Some((end, Some(figure)));
    }
    let run = run(tokens, at)?;
    let as_said = Some((run.end, None));
    if named(tokens, at, run.end) {
        return as_said;
    }
    let after = |j: usize| -> Option<String> {
        (j < tokens.len() && !parted(tokens, j)).then(|| fold(tokens[j].core))
    };
    let next = after(run.end);
    let time_follows = next.as_deref().is_some_and(|w| TIME_MARKS.contains(&w));
    if let Some(clock) = time_follows.then(|| time(&run.words)).flatten() {
        return Some((run.end, Some(clock)));
    }
    let Some(read) = reading(&run.words) else {
        return as_said;
    };
    let figure = if run.decimals.is_empty() {
        let unit_follows = next
            .as_deref()
            .is_some_and(|w| unit(w, after(run.end + 1).as_deref()).is_some());
        if read.bare_scale || (read.value < 10 && !read.scaled && !unit_follows) {
            return as_said;
        }
        plain(&read, tokens, run.end)
    } else {
        if read.scales > 0 || read.side_by_side {
            return as_said;
        }
        let mut figure = format!("{}.{}", grouped(read.value, false), run.decimals);
        if let Some(scale) = run.decimal_scale {
            figure = format!("{figure} {}", tokens[scale].core);
        }
        figure
    };
    let (end, figure) = with_unit(tokens, run.end, figure);
    Some((end, Some(figure)))
}

/// A figure already written, followed by percent or rupees: "40 percent" as "40%".
fn figure_with_unit(tokens: &[Token], at: usize) -> Option<(usize, String)> {
    let core = tokens[at].core;
    figure(core)?;
    let next =
        (at + 1 < tokens.len() && !parted(tokens, at + 1)).then(|| fold(tokens[at + 1].core))?;
    let following =
        (at + 2 < tokens.len() && !parted(tokens, at + 2)).then(|| fold(tokens[at + 2].core));
    unit(&next, following.as_deref())?;
    Some(with_unit(tokens, at + 1, core.to_owned()))
}

/// `figure` with the percent or currency said at `tokens[at]` put on it, and the token after;
/// as it is, and `at`, when none is.
fn with_unit(tokens: &[Token], at: usize, figure: String) -> (usize, String) {
    let next = (at < tokens.len() && !parted(tokens, at)).then(|| fold(tokens[at].core));
    let following =
        (at + 1 < tokens.len() && !parted(tokens, at + 1)).then(|| fold(tokens[at + 1].core));
    match next.as_deref().and_then(|w| unit(w, following.as_deref())) {
        Some(Unit::Percent(words)) => (at + words, format!("{figure}%")),
        Some(Unit::Currency(symbol)) => (at + 1, format!("{symbol}{figure}")),
        None => (at, figure),
    }
}

/// What a number is of, said after it.
enum Unit {
    /// Percent, in how many words ("per cent" is two).
    Percent(usize),
    /// Money, by its sign.
    Currency(&'static str),
}

/// The unit `word` (and the word after it) says, if any.
fn unit(word: &str, following: Option<&str>) -> Option<Unit> {
    match word {
        "percent" | "प्रतिशत" | "परसेंट" | "पर्सेंट" | "pratishat" => {
            Some(Unit::Percent(1))
        }
        "per" if following == Some("cent") => Some(Unit::Percent(2)),
        "rupees" | "rupee" | "rs" | "रुपये" | "रुपए" | "रुपया" | "rupaye" => {
            Some(Unit::Currency("₹"))
        }
        "dollars" | "dollar" | "डॉलर" => Some(Unit::Currency("$")),
        _ => None,
    }
}

/// `read` as typed: "50 lakh" when one large scale ends it, else the whole value grouped,
/// the Indian way when lakh or crore was said; a year or price said side by side, ungrouped.
fn plain(read: &Reading, tokens: &[Token], end: usize) -> String {
    if read.side_by_side {
        return read.value.to_string();
    }
    let indian = read
        .scale
        .is_some_and(|scale| scale == 100_000 || scale == 10_000_000);
    match read.scale {
        Some(scale) if read.ends_with_scale && read.scales == 1 && scale >= 100_000 => {
            format!(
                "{} {}",
                grouped(read.value / scale, indian),
                tokens[end - 1].core
            )
        }
        _ => grouped(read.value, indian),
    }
}

/// `value` with its thousands marked: 2,50,000 the Indian way, else 25,000; under 10,000 as
/// it is, so a year stays 2027.
fn grouped(value: u64, indian: bool) -> String {
    let digits = value.to_string();
    if value < 10_000 {
        return digits;
    }
    let (head, tail) = digits.split_at(digits.len() - 3);
    let step = if indian { 2 } else { 3 };
    let mut out = String::new();
    for (i, c) in head.chars().enumerate() {
        if i > 0 && (head.len() - i).is_multiple_of(step) {
            out.push(',');
        }
        out.push(c);
    }
    format!("{out},{tail}")
}

/// Words said after a time of day.
const TIME_MARKS: &[&str] = &[
    "am",
    "pm",
    "a.m",
    "p.m",
    "o'clock",
    "o\u{2019}clock",
    "baje",
    "बजे",
];

/// `words` as a time of day before "pm" or "o'clock": "five" as 5, "five thirty" as 5:30.
fn time(words: &[Word]) -> Option<String> {
    let (hour, end, _) = group(words, 0)?;
    if !(1..=12).contains(&hour) {
        return None;
    }
    if end == words.len() {
        return Some(hour.to_string());
    }
    let (minutes, end, _) = group(words, end)?;
    ((10..60).contains(&minutes) && end == words.len()).then(|| format!("{hour}:{minutes:02}"))
}

/// Whether the words at `at..end` are part of a name: a capital past the start of a sentence,
/// as in "Co Forty Two".
fn named(tokens: &[Token], at: usize, end: usize) -> bool {
    let sentence_starts = at == 0 || tokens[at - 1].trail.ends_with(['.', '!', '?', '।']);
    (at..end).any(|j| {
        let capital = tokens[j]
            .core
            .chars()
            .next()
            .is_some_and(char::is_uppercase);
        capital && !(j == at && sentence_starts)
    })
}

/// "quarter one" as Q1, and a year said right after it as '27: "quarter one, twenty seven" as
/// "Q1 '27".
fn quarter(tokens: &[Token], at: usize) -> Option<(usize, String)> {
    if fold(tokens[at].core) != "quarter" || at + 1 >= tokens.len() || parted(tokens, at + 1) {
        return None;
    }
    let n = match words_of(tokens[at + 1].core).as_deref() {
        Some([Word::Small(n)]) if (1..=4).contains(n) => *n,
        _ => return None,
    };
    let mut written = format!("Q{n}");
    let mut end = at + 2;
    // A year right after the quarter, with or without a comma between them.
    let joined = |k: usize| {
        k < tokens.len()
            && matches!(tokens[k - 1].trail.trim(), "" | ",")
            && tokens[k].lead.is_empty()
    };
    let year = joined(end)
        .then(|| run(tokens, end))
        .flatten()
        .filter(|year| year.decimals.is_empty())
        .and_then(|year| {
            let read = reading(&year.words)?;
            ((10..100).contains(&read.value) && !read.scaled).then_some((year.end, read.value))
        });
    if let Some((after, year)) = year {
        written = format!("{written} '{year}");
        end = after;
    } else if joined(end)
        && tokens[end - 1].trail.is_empty()
        && words_of(tokens[end].core).is_some()
    {
        // "quarter one hundred" is no quarter: the number runs on.
        return None;
    }
    Some((end, written))
}

const HUNDRED: &[&str] = &["hundred", "सौ", "sau", "हंड्रेड"];

const SCALES: &[(u64, &[&str])] = &[
    (
        1_000,
        &["thousand", "हजार", "hazaar", "hazar", "थाउजेंड", "थाउजंड"],
    ),
    (100_000, &["lakh", "lakhs", "lac", "लाख"]),
    (1_000_000, &["million", "मिलियन"]),
    (10_000_000, &["crore", "crores", "करोड"]),
    (1_000_000_000, &["billion", "बिलियन"]),
];

/// Nought to nineteen.
const ENGLISH: &[&str] = &[
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];

/// Twenty to ninety.
const ENGLISH_TENS: &[&str] = &[
    "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];

/// English twenty to ninety as the speech recognizer writes them in Devanagari.
const TENS_SPOKEN: &[&str] = &[
    "ट्वेंटी",
    "थर्टी",
    "फोर्टी",
    "फिफ्टी",
    "सिक्सटी",
    "सेवेंटी",
    "एटी",
    "नाइंटी",
];

/// Hindi nought to ninety-nine in Devanagari, folded (no nukta, anusvara for chandrabindu).
const HINDI: &[&str] = &[
    "शून्य",
    "एक",
    "दो",
    "तीन",
    "चार",
    "पांच",
    "छह",
    "सात",
    "आठ",
    "नौ",
    "दस",
    "ग्यारह",
    "बारह",
    "तेरह",
    "चौदह",
    "पंद्रह",
    "सोलह",
    "सत्रह",
    "अठारह",
    "उन्नीस",
    "बीस",
    "इक्कीस",
    "बाईस",
    "तेईस",
    "चौबीस",
    "पच्चीस",
    "छब्बीस",
    "सत्ताईस",
    "अट्ठाईस",
    "उनतीस",
    "तीस",
    "इकतीस",
    "बत्तीस",
    "तैंतीस",
    "चौंतीस",
    "पैंतीस",
    "छत्तीस",
    "सैंतीस",
    "अडतीस",
    "उनतालीस",
    "चालीस",
    "इकतालीस",
    "बयालीस",
    "तैंतालीस",
    "चवालीस",
    "पैंतालीस",
    "छियालीस",
    "सैंतालीस",
    "अडतालीस",
    "उनचास",
    "पचास",
    "इक्यावन",
    "बावन",
    "तिरपन",
    "चौवन",
    "पचपन",
    "छप्पन",
    "सत्तावन",
    "अट्ठावन",
    "उनसठ",
    "साठ",
    "इकसठ",
    "बासठ",
    "तिरसठ",
    "चौंसठ",
    "पैंसठ",
    "छियासठ",
    "सडसठ",
    "अडसठ",
    "उनहत्तर",
    "सत्तर",
    "इकहत्तर",
    "बहत्तर",
    "तिहत्तर",
    "चौहत्तर",
    "पचहत्तर",
    "छिहत्तर",
    "सतहत्तर",
    "अठहत्तर",
    "उन्यासी",
    "अस्सी",
    "इक्यासी",
    "बयासी",
    "तिरासी",
    "चौरासी",
    "पचासी",
    "छियासी",
    "सत्तासी",
    "अट्ठासी",
    "नवासी",
    "नब्बे",
    "इक्यानवे",
    "बानवे",
    "तिरानवे",
    "चौरानवे",
    "पचानवे",
    "छियानवे",
    "सत्तानवे",
    "अट्ठानवे",
    "निन्यानवे",
];

/// Other spellings of nought to ninety-nine: Hindi in Roman letters, Devanagari variants, and
/// English said in Devanagari. A spelling that is also a common word is not here: "do", "teen",
/// "char", "das", "bees", "tees"; टू (to), फॉर (for), एट (at).
const SPOKEN: &[(usize, &[&str])] = &[
    (0, &["जीरो"]),
    (1, &["ek", "वन"]),
    (3, &["थ्री"]),
    (4, &["chaar", "फोर"]),
    (5, &["paanch", "panch", "फाइव"]),
    (6, &["chhe", "chhah", "छः", "छे", "छै", "सिक्स"]),
    (7, &["saat", "सेवन"]),
    (8, &["aath", "ऐट"]),
    (9, &["nau", "नाइन"]),
    (10, &["टेन"]),
    (11, &["gyarah", "इलेवन"]),
    (12, &["barah", "baarah", "ट्वेल्व"]),
    (15, &["pandrah", "pandra", "पंद्रा"]),
    (25, &["pachchis", "pachis", "pachees", "पचीस"]),
    (40, &["chalis", "chaalis"]),
    (50, &["pachas", "pachaas"]),
    (70, &["sattar"]),
    (80, &["assi"]),
    (90, &["nabbe"]),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hindi_numbers_are_in_order() {
        assert_eq!(HINDI.len(), 100);
        assert_eq!(HINDI[25], "पच्चीस");
        assert_eq!(HINDI[99], "निन्यानवे");
    }

    /// Made-up lines, broken off as the speech recognizer breaks a call's.
    #[test]
    fn a_call_s_numbers_are_written_as_figures() {
        for (said, typed) in [
            (
                "from the garden. Forty percent of seeds",
                "from the garden. 40% of seeds",
            ),
            (
                "Almost thirty two percent libraries has",
                "Almost 32% libraries has",
            ),
            (
                "trains every twelve, fifteen, thirty, forty five minutes, right?",
                "trains every 12, 15, 30, 45 minutes, right?",
            ),
            (
                "Sunday we'll paint hundred percent of the",
                "Sunday we'll paint 100% of the",
            ),
            (
                "want to add thirty, forty, fifty percent water",
                "want to add 30, 40, 50% water",
            ),
            ("20, 30, 40 percent", "20, 30, 40%"),
            (
                "new kitchen by quarter three, thirty one.",
                "new kitchen by Q3 '31.",
            ),
            (
                "The city's plan for twenty thirty",
                "The city's plan for 2030",
            ),
            // Left as said: a name, small numbers alone, and runs that are no one number.
            ("music from Studio Forty Two", "music from Studio Forty Two"),
            ("is planted in two rows. The", "is planted in two rows. The"),
            ("Let's walk six to eight", "Let's walk six to eight"),
            (
                "rain in June. Four five weeks, where",
                "rain in June. Four five weeks, where",
            ),
        ] {
            assert_eq!(written(said), typed, "{said}");
        }
    }

    #[test]
    fn amounts_years_and_times_are_written_as_typed() {
        for (said, typed) in [
            ("it costs eight ninety three", "it costs 893"),
            ("two lakh fifty thousand", "2,50,000"),
            ("about fifty lakh", "about 50 lakh"),
            ("five lakh rupees each", "₹5 lakh each"),
            ("two point five crore", "2.5 crore"),
            ("call at five thirty pm", "call at 5:30 pm"),
            ("twelve o'clock", "12 o'clock"),
            ("twenty five thousand users", "25,000 users"),
            ("two thousand twenty seven", "2027"),
            ("one hundred and twenty", "120"),
            ("a hundred people", "100 people"),
            ("twenty-five", "25"),
            ("five per cent", "5%"),
            ("ten dollars", "$10"),
            ("पच्चीस हज़ार", "25,000"),
            ("रफ्ली छः सौ", "रफ्ली 600"),
            ("दस इन टू थर्टी फाइव हंड्रेड", "10 इन टू 3500"),
            ("दो लाख रुपये", "₹2 लाख"),
            // Left as said.
            ("the one who knows", "the one who knows"),
            ("thirty forty", "thirty forty"),
            ("thousand rupees", "thousand rupees"),
            ("मुझे दो", "मुझे दो"),
            ("quarter of the time", "quarter of the time"),
        ] {
            assert_eq!(written(said), typed, "{said}");
        }
    }

    #[test]
    fn spacing_and_punctuation_are_kept() {
        assert_eq!(written("  (twenty five),  next "), "  (25),  next ");
        assert_eq!(written(""), "");
    }

    #[test]
    fn values_are_read_from_figures_and_every_stretch_of_words() {
        let values = |text: &str| {
            let mut v: Vec<u64> = values(text).into_iter().map(|h| h / 100).collect();
            v.sort_unstable();
            v
        };
        assert!(values("twenty five hundred").contains(&2_500));
        assert!(values("two lakh fifty thousand").contains(&250_000));
        assert!(values("पांच करोड़").contains(&50_000_000));
        assert!(values("ढाई सौ, ₹1,250.50 और 3").contains(&1_250));
        assert!(values("pachchis hazaar").contains(&25_000));
        assert!(values("one hundred and twenty").contains(&120));
        assert!(values("by quarter three, thirty one").contains(&2_031));
        let six_four_hundred = values("six four hundred");
        assert!(six_four_hundred.contains(&400) && six_four_hundred.contains(&6));
        assert!(!six_four_hundred.contains(&640));
        // A long run of words reads without overflowing.
        assert!(!values(&"hundred ".repeat(12)).is_empty());
        assert!(!values(&"crore ".repeat(12)).is_empty());
    }

    #[test]
    fn figures_are_read_and_names_are_not() {
        assert_eq!(
            figures("A01 and Tools1 at 2 PM, 2 crore"),
            vec![200, 200, 2_000_000_000]
        );
        assert_eq!(figures("1.5 hours, 3."), vec![150, 300]);
        assert_eq!(figures("Speaker 2: Call at 12:30"), Vec::<u64>::new());
        assert_eq!(figures("Q1 '27"), vec![2_700, 202_700]);
        assert_eq!(
            figures("99999999999999999 crore"),
            vec![9_999_999_999_999_999_900, u64::MAX]
        );
        assert_eq!(figure("184467440737095516.99"), None);
        assert_eq!(figure("१.५"), Some(150));
    }
}
