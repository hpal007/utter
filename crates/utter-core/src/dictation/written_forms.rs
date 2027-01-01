//! Spoken forms written as they are typed, before cleanup: an email address ("priya at example
//! dot com"), a file or web name ("setup dot md", "example dot com"), a path ("docs slash setup
//! dot md") and an amount in lakh, crore or rupees ("five lakh rupees" as ₹5,00,000). Each rule
//! fires only on a strong pattern, so "dot" and "at" in prose are left as said.

use super::added_content::FUNCTION_WORDS;

/// Endings of a web name said alone ("example dot com"). "in" ends one only after "co" or in an
/// email address: "a red dot in the corner" is prose.
const WEB_ENDINGS: &[&str] = &["com", "org", "net", "io", "ai", "dev", "app"];
/// Endings of a web name in an email address, beyond [`WEB_ENDINGS`].
const EMAIL_ENDINGS: &[&str] = &["in", "co", "us", "uk", "edu", "gov"];
/// Extensions of a file name ("setup dot md").
const FILE_ENDINGS: &[&str] = &[
    "md", "txt", "rs", "py", "js", "ts", "tsx", "jsx", "json", "toml", "yaml", "yml", "sh",
    "swift", "html", "css", "go", "java", "kt", "sql", "csv", "pdf", "png", "jpg", "log", "lock",
    "env", "gguf", "onnx", "sqlite", "zip", "docx", "xlsx", "pptx",
];
/// Words said before "at" in prose that are not the name of a mailbox: "I work at example dot
/// com" is a place of work.
const NOT_A_MAILBOX: &str = "look looking looked work works working worked meet meeting met \
    arrive arrived stay staying live lives living lived start starts started end ends laugh \
    laughed smile stare point pointing sit sitting stand standing stop stopped reach career job \
    jobs office home team today tonight tomorrow morning evening night noon time good bad great \
    best engineer manager intern lead role available register registered check visit see read buy \
    shop find found sign log listed sold details";
/// Words a written path or name may not start with.
const PROSE: &str = "dot slash";

/// `transcript` with each spoken form the rules know written as it is typed; everything else as
/// it was, spacing and punctuation kept.
pub fn written(transcript: &str) -> String {
    let tokens = tokens(transcript);
    let mut out = String::with_capacity(transcript.len());
    let mut at = 0;
    while at < tokens.len() {
        let found = email(&tokens, at)
            .or_else(|| path(&tokens, at))
            .or_else(|| amount(&tokens, at));
        match found {
            Some((end, text)) => {
                out.push_str(tokens[at].lead);
                out.push_str(&text);
                out.push_str(tokens[end - 1].trail);
                out.push_str(tokens[end - 1].space);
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

/// A word as said, its punctuation apart: `lead` before it, `trail` after it, then the space.
#[derive(Debug)]
struct Token<'a> {
    whole: &'a str,
    lead: &'a str,
    word: &'a str,
    trail: &'a str,
    space: &'a str,
}

impl Token<'_> {
    /// The word in ASCII lowercase.
    fn lower(&self) -> String {
        self.word.to_ascii_lowercase()
    }

    /// A word of ASCII letters and digits that may be part of a written name.
    fn is_name(&self) -> bool {
        !self.word.is_empty()
            && self
                .word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    }

    /// Whether `word` is this word, any case, with no punctuation around it.
    fn is(&self, word: &str) -> bool {
        self.lead.is_empty() && self.trail.is_empty() && self.word.eq_ignore_ascii_case(word)
    }
}

/// `text` split at whitespace into tokens; leading space is kept on an empty first token.
fn tokens(text: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut rest = text;
    let start = rest.len() - rest.trim_start().len();
    if start > 0 {
        tokens.push(Token {
            whole: "",
            lead: "",
            word: "",
            trail: "",
            space: &rest[..start],
        });
        rest = &rest[start..];
    }
    while !rest.is_empty() {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let whole = &rest[..end];
        let after = &rest[end..];
        let space_end = after.len() - after.trim_start().len();
        let word_start = whole
            .find(|c: char| c.is_alphanumeric())
            .unwrap_or(whole.len());
        let word_end = whole
            .rfind(|c: char| c.is_alphanumeric())
            .map_or(word_start, |i| {
                i + whole[i..].chars().next().map_or(1, char::len_utf8)
            });
        tokens.push(Token {
            whole,
            lead: &whole[..word_start],
            word: &whole[word_start..word_end.max(word_start)],
            trail: &whole[word_end.max(word_start)..],
            space: &after[..space_end],
        });
        rest = &after[space_end..];
    }
    tokens
}

/// Whether a lowercase word is a small grammar word or one a written name may not start with.
fn is_function_word(word: &str) -> bool {
    FUNCTION_WORDS.split_whitespace().any(|w| w == word)
        || PROSE.split_whitespace().any(|w| w == word)
}

/// Words joined by "dot" from `at`: the parts, and where they end. Every word but the last has
/// no punctuation after it; the first may have none before it but its own.
fn dotted(tokens: &[Token], at: usize) -> (Vec<String>, usize) {
    let mut parts = Vec::new();
    let mut i = at;
    while i < tokens.len() && tokens[i].is_name() && (i == at || tokens[i].lead.is_empty()) {
        parts.push(tokens[i].word.to_owned());
        let joined = i + 2 < tokens.len()
            && tokens[i].trail.is_empty()
            && tokens[i + 1].is("dot")
            && tokens[i + 2].is_name()
            && tokens[i + 2].lead.is_empty();
        if !joined {
            return (parts, i + 1);
        }
        i += 2;
    }
    (parts, i)
}

/// A web name ending in one of `endings` from `at`: "example dot com", "example dot co dot in".
fn web_name(tokens: &[Token], at: usize, endings: &[&str]) -> Option<(usize, String)> {
    let (parts, end) = dotted(tokens, at);
    let first = parts.first()?.to_ascii_lowercase();
    let last = parts.last()?.to_ascii_lowercase();
    let co_in =
        last == "in" && parts.len() >= 3 && parts[parts.len() - 2].eq_ignore_ascii_case("co");
    let ends = endings.contains(&last.as_str()) || co_in;
    (parts.len() >= 2 && ends && !is_function_word(&first)).then(|| (end, parts.join(".")))
}

/// "priya at example dot com", "john dot smith at mail dot co dot in": an email address.
fn email(tokens: &[Token], at: usize) -> Option<(usize, String)> {
    let (local, after) = dotted(tokens, at);
    let first = local.first()?.to_ascii_lowercase();
    let last = local.last()?.to_ascii_lowercase();
    if is_function_word(&first)
        || is_function_word(&last)
        || NOT_A_MAILBOX.split_whitespace().any(|w| w == last)
        || !tokens.get(after)?.is("at")
        || !tokens[after - 1].trail.is_empty()
    {
        return None;
    }
    let endings: Vec<&str> = WEB_ENDINGS.iter().chain(EMAIL_ENDINGS).copied().collect();
    let (end, domain) = web_name(tokens, after + 1, &endings)?;
    Some((
        end,
        format!("{}@{}", local.join("."), domain).to_ascii_lowercase(),
    ))
}

/// A file name, "setup dot md", or a web name, "example dot com", and paths of them joined by
/// "slash": "docs slash setup dot md". A path of plain words needs two slashes ("src slash app
/// slash main"); one slash between words ("engineer slash data engineer") is prose.
fn path(tokens: &[Token], at: usize) -> Option<(usize, String)> {
    let mut parts = Vec::new();
    let mut i = at;
    let mut named = false;
    loop {
        let segment = file_or_web(tokens, i).or_else(|| {
            let token = tokens.get(i)?;
            (token.is_name()
                && !is_function_word(&token.lower())
                && (i == at || token.lead.is_empty()))
            .then(|| (i + 1, token.word.to_owned()))
        })?;
        named |= segment.1.contains('.');
        parts.push(segment.1);
        i = segment.0;
        let slash = i + 1 < tokens.len() && tokens[i - 1].trail.is_empty() && tokens[i].is("slash");
        if !slash {
            break;
        }
        i += 1;
    }
    if parts.len() == 1 && named {
        return Some((i, parts.remove(0)));
    }
    let slashes = parts.len().saturating_sub(1);
    // The last part is the file named; a one-slash path of plain words is prose.
    (slashes >= 2 || (slashes == 1 && parts.last().is_some_and(|p| p.contains('.'))))
        .then(|| (i, parts.join("/")))
}

/// A file name ("setup dot md") or a web name ("example dot com") from `at`.
fn file_or_web(tokens: &[Token], at: usize) -> Option<(usize, String)> {
    let (parts, end) = dotted(tokens, at);
    let last = parts.last()?.to_ascii_lowercase();
    if parts.len() >= 2
        && FILE_ENDINGS.contains(&last.as_str())
        && !is_function_word(&parts[0].to_ascii_lowercase())
    {
        return Some((end, parts.join(".")));
    }
    web_name(tokens, at, WEB_ENDINGS)
}

/// What a number word adds: a digit or a teen, a tens, or a scale.
enum NumberWord {
    Unit(u64),
    Tens(u64),
    Hundred,
    Scale(u64),
}

/// What `word` adds as a number word, or `None` when it is not one.
fn number_word(word: &str) -> Option<NumberWord> {
    const UNITS: [&str; 20] = [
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
    const TENS: [&str; 8] = [
        "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    if let Some(n) = UNITS.iter().position(|u| *u == word) {
        return Some(NumberWord::Unit(n as u64));
    }
    if let Some(n) = TENS.iter().position(|t| *t == word) {
        return Some(NumberWord::Tens(20 + 10 * n as u64));
    }
    match word {
        "hundred" => Some(NumberWord::Hundred),
        "thousand" => Some(NumberWord::Scale(1_000)),
        "lakh" | "lakhs" => Some(NumberWord::Scale(100_000)),
        "crore" | "crores" => Some(NumberWord::Scale(10_000_000)),
        _ => None,
    }
}

/// The digits kept after the point, enough for a crore to come out to the rupee, and one in them.
const PLACES: usize = 7;
const ONE: u128 = 10_000_000;

/// "1.255" counted in [`ONE`]s; `None` for a word that is not a plain figure, or is too long to be
/// an amount.
fn figure(word: &str) -> Option<u128> {
    let (whole, part) = word.split_once('.').unwrap_or((word, ""));
    let digits = |text: &str| text.chars().all(|c| c.is_ascii_digit());
    if whole.is_empty() || whole.len() > 15 || part.len() > PLACES {
        return None;
    }
    if !digits(whole) || !digits(part) {
        return None;
    }
    let part: u128 = format!("{part:0<PLACES$}").parse().ok()?;
    Some(whole.parse::<u128>().ok()? * ONE + part)
}

/// Whether the word is a number in words or digits.
fn is_number(token: &Token) -> bool {
    number_word(&token.lower()).is_some()
        || (token.word.starts_with(|c: char| c.is_ascii_digit())
            && token
                .word
                .chars()
                .all(|c| c.is_ascii_digit() || ".,".contains(c)))
}

fn is_lakh_or_crore(token: &Token) -> bool {
    matches!(number_word(&token.lower()), Some(NumberWord::Scale(scale)) if scale >= 100_000)
}

/// Where the number words in a row from `at` end, "point" between two of them one too.
fn number_run(tokens: &[Token], at: usize) -> usize {
    let joined =
        |i: usize| i < tokens.len() && tokens[i - 1].trail.is_empty() && tokens[i].lead.is_empty();
    let mut end = at + 1;
    while joined(end) {
        if is_number(&tokens[end]) {
            end += 1;
        } else if tokens[end].lower() == "point" && joined(end + 1) && is_number(&tokens[end + 1]) {
            end += 2;
        } else {
            break;
        }
    }
    end
}

/// A run of number words read as one number, in [`ONE`]s.
struct Spoken {
    /// Up to the last scale said.
    scaled: u128,
    /// After it, and where that starts.
    rest: u128,
    rest_from: usize,
    rest_has_hundred: bool,
}

/// The number words in `at..end` as one number; `None` when they do not make one: two numbers in
/// a row ("two three lakh"), or a scale not smaller than the one before it ("five thousand ten
/// thousand", "one lakh crore").
fn spoken(tokens: &[Token], at: usize, end: usize) -> Option<Spoken> {
    #[derive(Clone, Copy, PartialEq)]
    enum Last {
        Nothing,
        Unit,
        Tens,
        Figure,
        Decimals,
        Hundred,
    }
    let (mut scaled, mut group) = (0u128, 0u128);
    let mut smallest = u128::MAX;
    let (mut last, mut has_hundred, mut rest_from) = (Last::Nothing, false, at);
    let mut i = at;
    while i < end {
        let word = tokens[i].lower();
        if i == at && word == "a" {
            group = ONE;
            last = Last::Unit;
        } else if word == "point" && matches!(last, Last::Unit | Last::Tens) {
            let mut place = ONE;
            while let Some(NumberWord::Unit(digit)) = tokens
                .get(i + 1)
                .filter(|_| i + 1 < end)
                .and_then(|t| number_word(&t.lower()))
                && digit < 10
            {
                place /= 10;
                if place == 0 {
                    return None;
                }
                group += u128::from(digit) * place;
                i += 1;
            }
            if place == ONE {
                return None;
            }
            last = Last::Decimals;
        } else if let Some(number) = number_word(&word) {
            match (number, last) {
                (NumberWord::Unit(n), Last::Nothing | Last::Hundred) => {
                    group += u128::from(n) * ONE;
                    last = Last::Unit;
                }
                (NumberWord::Unit(n @ 1..=9), Last::Tens) => {
                    group += u128::from(n) * ONE;
                    last = Last::Unit;
                }
                (NumberWord::Tens(n), Last::Nothing | Last::Hundred) => {
                    group += u128::from(n) * ONE;
                    last = Last::Tens;
                }
                (NumberWord::Hundred, Last::Unit | Last::Tens | Last::Figure) if !has_hundred => {
                    group *= 100;
                    has_hundred = true;
                    last = Last::Hundred;
                }
                (NumberWord::Scale(scale), _) if last != Last::Nothing => {
                    let value = group * u128::from(scale);
                    if value >= smallest {
                        return None;
                    }
                    scaled += value;
                    smallest = u128::from(scale) * ONE;
                    (group, last, has_hundred, rest_from) = (0, Last::Nothing, false, i + 1);
                }
                _ => return None,
            }
        } else {
            group = figure(tokens[i].word).filter(|_| last == Last::Nothing)?;
            last = Last::Figure;
        }
        i += 1;
    }
    (group < smallest).then_some(Spoken {
        scaled,
        rest: group,
        rest_from,
        rest_has_hundred: has_hundred,
    })
}

/// Whether the number at `at` ends a range whose start has no lakh or crore of its own: "two to
/// three lakh" says two lakh, which only the words as said show.
fn ends_a_range(tokens: &[Token], at: usize) -> bool {
    let Some(start) = at.checked_sub(2) else {
        return false;
    };
    let joiner = &tokens[at - 1];
    if !["to", "or", "and"].iter().any(|word| joiner.is(word))
        || !tokens[start].trail.is_empty()
        || !is_number(&tokens[start])
    {
        return false;
    }
    !tokens[..=start]
        .iter()
        .rev()
        .take_while(|token| is_number(token) || token.lower() == "point")
        .any(is_lakh_or_crore)
}

/// "five lakh rupees" as ₹5,00,000, "two point five crore" as 2,50,00,000, "twelve hundred
/// rupees" as ₹1,200: a spoken number that names lakh or crore, or is followed by rupees. Number
/// words that could be read two ways are all left as said, never half written.
fn amount(tokens: &[Token], at: usize) -> Option<(usize, String)> {
    let first = &tokens[at];
    let next = tokens
        .get(at + 1)
        .filter(|next| first.trail.is_empty() && next.lead.is_empty());
    let next = next.and_then(|next| number_word(&next.lower()));
    let a =
        first.lower() == "a" && matches!(next, Some(NumberWord::Hundred | NumberWord::Scale(_)));
    if !a && !is_number(first) {
        return None;
    }
    let in_digits = first.word.starts_with(|c: char| c.is_ascii_digit());
    if in_digits && matches!(next, Some(NumberWord::Unit(_) | NumberWord::Tens(_))) {
        // "in 2026 five lakh": a number of its own before the amount.
        return None;
    }
    let end = number_run(tokens, at);
    let rupees = tokens.get(end).is_some_and(|t| {
        tokens[end - 1].trail.is_empty()
            && t.lead.is_empty()
            && matches!(t.lower().as_str(), "rupees" | "rupee")
    });
    if !rupees && !tokens[at..end].iter().any(is_lakh_or_crore) {
        return None;
    }
    let as_said = || {
        let (last, before) = tokens[at..end].split_last()?;
        let mut text: String = before.iter().flat_map(|t| [t.word, t.space]).collect();
        text.push_str(last.word);
        Some((end, text))
    };
    let part_of_one = a && at > 0 && ["half", "quarter"].iter().any(|w| tokens[at - 1].is(w));
    if part_of_one || (in_digits && first.lead == ".") || ends_a_range(tokens, at) {
        return as_said();
    }
    let Some(number) = spoken(tokens, at, end) else {
        return as_said();
    };
    if rupees {
        let figure = indian_grouping(number.scaled + number.rest);
        let symbol = if first.lead.ends_with('₹') {
            ""
        } else {
            "₹"
        };
        return Some((end + 1, format!("{symbol}{figure}")));
    }
    let rest = end - number.rest_from;
    if rest == 0 || number.rest_has_hundred {
        return Some((end, indian_grouping(number.scaled + number.rest)));
    }
    if rest == 1 && number.rest < 20 * ONE {
        // "five lakh two weeks ago": the last number counts something else.
        return Some((number.rest_from, indian_grouping(number.scaled)));
    }
    as_said()
}

/// `value`, in [`ONE`]s, as a figure grouped the Indian way: 2,50,00,000, 1,200.50.
fn indian_grouping(value: u128) -> String {
    let hundredths = (value + ONE / 200) / (ONE / 100);
    let whole = (hundredths / 100).to_string();
    let mut grouped = String::new();
    let digits: Vec<char> = whole.chars().collect();
    let head = digits.len().saturating_sub(3);
    for (i, c) in digits[..head].iter().enumerate() {
        if i > 0 && (head - i).is_multiple_of(2) {
            grouped.push(',');
        }
        grouped.push(*c);
    }
    if head > 0 {
        grouped.push(',');
    }
    grouped.extend(&digits[head..]);
    match hundredths % 100 {
        0 => grouped,
        part if part.is_multiple_of(10) => format!("{grouped}.{}", part / 10),
        part => format!("{grouped}.{part:02}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::{added_content, kept_content};
    use crate::style::cleanup_check;

    #[test]
    fn email_addresses_are_written() {
        for (said, typed) in [
            (
                "the email is helpers at example dot com",
                "the email is helpers@example.com",
            ),
            (
                "write to Priya at Telaara dot in please",
                "write to priya@telaara.in please",
            ),
            (
                "john dot smith at mail dot co dot in.",
                "john.smith@mail.co.in.",
            ),
            ("ops at utter dot ai, thanks", "ops@utter.ai, thanks"),
            ("Mail hr at acme dot org", "Mail hr@acme.org"),
            ("ping dev at tools dot io", "ping dev@tools.io"),
        ] {
            assert_eq!(written(said), typed);
        }
    }

    #[test]
    fn files_web_names_and_paths_are_written() {
        for (said, typed) in [
            (
                "The setup notes are in docs slash setup dot md, read it",
                "The setup notes are in docs/setup.md, read it",
            ),
            ("open readme dot md", "open readme.md"),
            ("edit settings dot toml now", "edit settings.toml now"),
            ("see src slash app slash main", "see src/app/main"),
            ("visit example dot com today", "visit example.com today"),
            ("go to Telaara dot co dot in", "go to Telaara.co.in"),
            // A place of work, not a mailbox: the web name is written, "at" kept.
            ("I work at example dot com", "I work at example.com"),
            (
                "my career at google dot com started early",
                "my career at google.com started early",
            ),
            ("register at example dot com", "register at example.com"),
            (
                "more details at example dot com",
                "more details at example.com",
            ),
        ] {
            assert_eq!(written(said), typed);
        }
    }

    #[test]
    fn amounts_are_written_in_indian_grouping() {
        for (said, typed) in [
            ("it costs five lakh rupees", "it costs ₹5,00,000"),
            (
                "a budget of two point five crore",
                "a budget of 2,50,00,000",
            ),
            ("twelve hundred rupees a year", "₹1,200 a year"),
            ("one hundred forty rupees.", "₹140."),
            ("a lakh rupees", "₹1,00,000"),
            ("five lakh fifty thousand rupees", "₹5,50,000"),
            ("twenty five rupees", "₹25"),
            ("three crore people", "3,00,00,000 people"),
            ("1.5 lakh rupees", "₹1,50,000"),
            ("one point two five crore rupees", "₹1,25,00,000"),
            (
                "one lakh twenty three thousand four hundred fifty six rupees",
                "₹1,23,456",
            ),
            ("1.255 crore rupees", "₹1,25,50,000"),
            ("one point two five five crore", "1,25,50,000"),
            ("1.234 lakh", "1,23,400"),
            ("1 lakh 50 thousand rupees", "₹1,50,000"),
            ("₹5 lakh rupees", "₹5,00,000"),
            ("₹5 lakh", "₹5,00,000"),
            ("two lakh to three lakh rupees", "2,00,000 to ₹3,00,000"),
            ("in 2026 five lakh rupees", "in 2026 ₹5,00,000"),
            ("up to five lakh rupees", "up to ₹5,00,000"),
        ] {
            assert_eq!(written(said), typed, "{said}");
        }
    }

    /// A number that counts something else is no part of the amount before it.
    #[test]
    fn an_amount_ends_before_the_next_number() {
        for (said, typed) in [
            (
                "we paid five lakh two weeks ago",
                "we paid 5,00,000 two weeks ago",
            ),
            (
                "they raised three crore one year ago",
                "they raised 3,00,00,000 one year ago",
            ),
            ("5 lakh 2 weeks ago", "5,00,000 2 weeks ago"),
        ] {
            assert_eq!(written(said), typed, "{said}");
        }
    }

    /// Two amounts in a row, a range, and words that make no one number stay whole as said.
    #[test]
    fn amounts_that_read_two_ways_are_left_as_said() {
        for said in [
            "five thousand ten thousand rupees",
            "one lakh two lakh rupees",
            "two hundred three hundred rupees",
            "two to three lakh rupees",
            "five to ten crore",
            "between two and three lakh",
            "2 to 3 lakh rupees",
            "twenty to thirty rupees",
            "two three lakh rupees",
            "twenty five thirty rupees",
            "one lakh crore rupees",
            "one lakh twenty thousand fifty six",
            "two point twenty five crore",
            "half a crore rupees",
            "one hundred and forty rupees",
            "few lakh fifty thousand rupees",
            ".5 lakh",
        ] {
            assert_eq!(written(said), said);
        }
    }

    /// Prose with "at", "dot", "slash", numbers and rupees, stays as said.
    #[test]
    fn prose_is_left_as_said() {
        for said in [
            "A small blue dot in the is not round",
            "Can you draw a dot drawing use and find where my pencil is",
            "these dot patterns that we have sewn on",
            "Fold it dot finished",
            "I want to dot paint my other wall",
            "invited to this club as a piano player slash drum player",
            "look at the dot com bubble",
            "we met at noon and looked at the data",
            "meet me at the office at five",
            "the dot is at the end of the line",
            "we need to slash costs this year",
            "one of the rupees was fake",
            "rupees are the currency",
            "one point is that we were late",
            "five people came at six",
            "a thousand reasons",
            "twenty five percent of a hundred",
            "Dot com era",
            "the polka dot dress at home",
            "at at dot dot com",
            "",
            "   ",
        ] {
            assert_eq!(written(said), said);
        }
    }

    #[test]
    fn devanagari_passes_unchanged() {
        for said in [
            "कल की मीटिंग कैंसिल कर दो",
            "टेन डॉट ट्वेंटी डॉट ज़ीरो डॉट टू",
            "पांच लाख रुपये चाहिए",
        ] {
            assert_eq!(written(said), said);
        }
        assert_eq!(written("मुझे five lakh rupees चाहिए"), "मुझे ₹5,00,000 चाहिए");
    }

    #[test]
    fn spacing_is_kept() {
        assert_eq!(
            written("  mail ops at utter dot ai.  Then stop "),
            "  mail ops@utter.ai.  Then stop "
        );
    }

    /// The checks a cleanup reply must pass hold against the words as rewritten.
    #[test]
    fn cleanup_checks_hold_on_written_forms() {
        let heard = "so um the setup notes are in docs slash setup dot md and the email is \
            helpers at example dot com and the budget is five lakh rupees for the vendor this \
            quarter please";
        let rewritten = written(heard);
        let cleaned = "The setup notes are in docs/setup.md, and the email is \
            helpers@example.com. The budget is ₹5,00,000 for the vendor this quarter, please.";
        assert!(!kept_content::dropped_content(&rewritten, cleaned));
        assert!(!added_content::added_content(&rewritten, cleaned, &[]));
        assert_eq!(cleanup_check::rejection(cleaned, &rewritten), None);
        assert_eq!(cleanup_check::cloud_rejection(cleaned, &rewritten), None);
    }
}
