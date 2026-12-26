//! Whether cleanup kept a dictation's content: a reply that drops most of the words (a long
//! dictation cut to its first paragraph) is refused, so the words go as heard.

use std::collections::HashMap;

/// Dictations of fewer words are not judged: cleanup may rightly shorten a short one (fillers,
/// "scratch that").
pub const FROM_WORDS: usize = 15;
/// The share of the dictation's words, counted with repeats, that cleanup must keep.
pub const KEPT_SHARE: f64 = 0.5;
/// The share of its longer words, of four letters or more, that cleanup must keep: fillers and
/// small words come and go, the content words stay.
pub const KEPT_CONTENT_SHARE: f64 = 0.6;
/// The fewest letters a content word has.
const CONTENT_LETTERS: usize = 4;
/// The words a spoken number is made of, which cleanup writes in digits and symbols: "twenty
/// twenty six" as 2026, "zero point five" as 0.5, "twenty first" as 21st, "twenty percent" as 20%.
const NUMBER_WORDS: &str = "zero one two three four five six seven eight nine ten eleven twelve \
    thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty thirty forty fifty sixty \
    seventy eighty ninety hundred thousand million billion lakh lakhs crore crores first second \
    third fourth fifth sixth seventh eighth ninth tenth eleventh twelfth thirteenth fourteenth \
    fifteenth sixteenth seventeenth eighteenth nineteenth twentieth thirtieth fortieth fiftieth \
    sixtieth seventieth eightieth ninetieth hundredth thousandth point percent dollar dollars \
    rupee rupees";

/// Whether `cleaned` dropped too much of `transcript`: a dictation of at least [`FROM_WORDS`]
/// words of which fewer than [`KEPT_SHARE`] of the words, or fewer than [`KEPT_CONTENT_SHARE`]
/// of the longer ones, are still there, in any case and order. Only words in Latin letters
/// count, and no numbers: cleanup may write Hindi heard in Devanagari in Roman letters
/// (`hindi_script`), and a number in other digits and symbols than were heard.
pub fn dropped_content(transcript: &str, cleaned: &str) -> bool {
    kept(transcript, cleaned).is_some_and(|kept| {
        kept.share < KEPT_SHARE || (kept.content > 0 && kept.content_share < KEPT_CONTENT_SHARE)
    })
}

/// How much of a dictation a reply kept, as [`dropped_content`] measures it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Kept {
    /// The words counted: in Latin letters, and not numbers.
    pub spoken: usize,
    /// The share of them still in the reply.
    pub share: f64,
    /// How many of them are content words, of [`CONTENT_LETTERS`] letters or more.
    pub content: usize,
    /// The share of those still in the reply.
    pub content_share: f64,
}

/// What `cleaned` kept of `transcript`; `None` below [`FROM_WORDS`] words, where it is not
/// judged.
pub fn kept(transcript: &str, cleaned: &str) -> Option<Kept> {
    let spoken: Vec<String> = words(transcript)
        .into_iter()
        .filter(|w| w.chars().all(|c| c.is_ascii_digit() || is_latin(c)) && !is_number(w))
        .collect();
    if spoken.len() < FROM_WORDS {
        return None;
    }
    let written = words(cleaned);
    let mut left = counts(&written);
    let mut kept = 0;
    let (mut content, mut content_kept) = (0, 0);
    for word in &spoken {
        let found = left
            .get_mut(word.as_str())
            .filter(|n| **n > 0)
            .map(|n| *n -= 1);
        let is_content = word.chars().count() >= CONTENT_LETTERS;
        kept += usize::from(found.is_some());
        content += usize::from(is_content);
        content_kept += usize::from(is_content && found.is_some());
    }
    let share = |part: usize, whole: usize| part as f64 / whole.max(1) as f64;
    Some(Kept {
        spoken: spoken.len(),
        share: share(kept, spoken.len()),
        content,
        content_share: share(content_kept, content),
    })
}

/// The words of `text`, lowercase: runs of letters and digits, with inner apostrophes.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '\u{2019}')
        .map(|w| w.trim_matches(|c| c == '\'' || c == '\u{2019}'))
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// A letter of the Latin script: Basic Latin to Latin Extended-B.
fn is_latin(c: char) -> bool {
    (c.is_alphabetic() && c <= '\u{24F}') || c == '\'' || c == '\u{2019}'
}

/// A number: digits alone, or one of [`NUMBER_WORDS`].
pub(crate) fn is_number(word: &str) -> bool {
    word.chars().all(|c| c.is_ascii_digit()) || NUMBER_WORDS.split_whitespace().any(|n| n == word)
}

/// How many times each word occurs.
fn counts(words: &[String]) -> HashMap<&str, usize> {
    let mut counts = HashMap::new();
    for word in words {
        *counts.entry(word.as_str()).or_default() += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: &str = "so um the first thing is that we need to move the launch to next week \
        because the vendor is late and then the second thing is that the budget review moved to \
        thursday afternoon so please update the calendar and tell the design team";

    #[test]
    fn a_tidied_dictation_keeps_its_content() {
        let cleaned = "The first thing is that we need to move the launch to next week because \
            the vendor is late. The second thing is that the budget review moved to Thursday \
            afternoon, so please update the calendar and tell the design team.";
        assert!(!dropped_content(LONG, cleaned));
    }

    #[test]
    fn a_reply_that_keeps_only_the_start_is_refused() {
        let cleaned = "The first thing is that we need to move the launch to next week.";
        assert!(dropped_content(LONG, cleaned));
    }

    #[test]
    fn a_reply_with_other_words_is_refused() {
        let cleaned = "Here is a summary: launch delayed, budget review rescheduled.";
        assert!(dropped_content(LONG, cleaned));
    }

    /// Devanagari written in Roman letters by cleanup changes every word; it is not judged.
    #[test]
    fn words_in_another_script_are_not_judged() {
        let heard = "मैं कल सुबह दस बजे ऑफिस पहुंचूंगा और फिर हम बजट पर बात करेंगे ठीक है ना";
        let cleaned = "Main kal subah das baje office pahunchunga aur phir hum budget par baat \
            karenge, theek hai na.";
        assert!(!dropped_content(heard, cleaned));
    }

    /// Spoken numbers that cleanup wrote in digits still count as kept.
    #[test]
    fn spoken_numbers_written_in_digits_are_not_dropped() {
        for (heard, cleaned) in [
            (
                "She will using same zero point five litre one cup for tomatoes and for B zero \
                 three planting",
                "She will be using the same 0.5 litre 1 cup for the tomatoes and for B03 planting.",
            ),
            (
                "The list that was written that is copied on from library, actual library \
                 and the newest books as of twenty third March twenty twenty eight correct",
                "The list that was written, copied on the actual library and the newest books \
                 as of the 23rd of March 2028, is correct.",
            ),
        ] {
            assert!(!dropped_content(heard, cleaned), "{cleaned}");
        }
    }

    #[test]
    fn a_dictation_full_of_numbers_cut_short_is_refused() {
        let heard = "the budget for march is twenty five thousand rupees and for april it is \
            thirty thousand rupees then the vendor wants a twenty percent advance by the \
            fifteenth so please send the invoice to accounts today and copy the design team";
        let tidied = "The budget for March is ₹25,000 and for April it is ₹30,000. Then the \
            vendor wants a 20% advance by the 15th, so please send the invoice to accounts today \
            and copy the design team.";
        assert!(!dropped_content(heard, tidied));
        assert!(dropped_content(heard, "The budget for March is ₹25,000."));
    }

    #[test]
    fn a_short_dictation_is_not_judged() {
        assert!(!dropped_content(
            "let's meet tuesday no wait scratch that wednesday",
            "Let's meet Wednesday."
        ));
    }
}
