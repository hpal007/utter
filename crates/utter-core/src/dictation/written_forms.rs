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
    best engineer manager intern lead role available";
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

/// "five lakh rupees" as ₹5,00,000, "two point five crore" as 2,50,00,000, "twelve hundred
/// rupees" as ₹1,200: a spoken number that names lakh or crore, or is followed by rupees.
fn amount(tokens: &[Token], at: usize) -> Option<(usize, String)> {
    // In hundredths, so "two point five" stays whole when a scale multiplies it.
    let (mut total, mut group): (u128, u128) = (0, 0);
    let mut indian = false;
    let mut last: Option<&str> = None;
    let mut i = at;
    while i < tokens.len() {
        let token = &tokens[i];
        if i > at && (!tokens[i - 1].trail.is_empty() || !token.lead.is_empty()) {
            break;
        }
        let word = token.lower();
        let next_is_scale = tokens
            .get(i + 1)
            .and_then(|t| number_word(&t.lower()))
            .is_some_and(|s| matches!(s, NumberWord::Hundred | NumberWord::Scale(_)));
        if i == at && word == "a" && next_is_scale && token.trail.is_empty() {
            group = 100;
            last = Some("unit");
            i += 1;
            continue;
        }
        let digits = token.word.chars().all(|c| c.is_ascii_digit() || c == '.');
        if let Some(figure) = token
            .word
            .parse::<f64>()
            .ok()
            // A figure too long to be an amount would overflow the hundredths below.
            .filter(|figure| digits && last.is_none() && *figure < 1e15)
        {
            group = (figure * 100.0).round() as u128;
            last = Some("unit");
            i += 1;
            continue;
        }
        if word == "point" && matches!(last, Some("unit" | "tens")) {
            let (mut hundredths, mut places) = (0u128, 0);
            let mut j = i + 1;
            while j < tokens.len() && places < 2 {
                match number_word(&tokens[j].lower()) {
                    Some(NumberWord::Unit(d)) if d < 10 && tokens[j - 1].trail.is_empty() => {
                        hundredths = hundredths * 10 + u128::from(d);
                        places += 1;
                        j += 1;
                    }
                    _ => break,
                }
            }
            if places == 0 {
                break;
            }
            group += if places == 1 {
                hundredths * 10
            } else {
                hundredths
            };
            last = Some("point");
            i = j;
            continue;
        }
        match (number_word(&word), last) {
            (Some(NumberWord::Unit(n)), None | Some("tens" | "hundred" | "scale")) => {
                if last == Some("tens") && n >= 10 {
                    break;
                }
                group += u128::from(n) * 100;
                last = Some("unit");
            }
            (Some(NumberWord::Tens(n)), None | Some("hundred" | "scale")) => {
                group += u128::from(n) * 100;
                last = Some("tens");
            }
            (Some(NumberWord::Hundred), Some("unit" | "tens")) => {
                group *= 100;
                last = Some("hundred");
            }
            (Some(NumberWord::Scale(scale)), Some("unit" | "tens" | "hundred" | "point")) => {
                total += group * u128::from(scale);
                group = 0;
                indian |= scale >= 100_000;
                last = Some("scale");
            }
            _ => break,
        }
        i += 1;
    }
    last?;
    let value = total + group;
    let rupees = tokens.get(i).is_some_and(|t| {
        tokens[i - 1].trail.is_empty() && matches!(t.lower().as_str(), "rupees" | "rupee")
    });
    if !(indian || rupees) {
        return None;
    }
    let figure = indian_grouping(value);
    if rupees {
        Some((i + 1, format!("₹{figure}")))
    } else {
        Some((i, figure))
    }
}

/// `hundredths` as a figure grouped the Indian way: 2,50,00,000, 1,200.50.
fn indian_grouping(hundredths: u128) -> String {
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
        ] {
            assert_eq!(written(said), typed, "{said}");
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
