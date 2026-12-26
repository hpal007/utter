//! Whether cleanup added content that was never said: a reply with a clause, a name or a fact of
//! the model's own is refused, so the words go as heard.

use super::kept_content;
use crate::dictionary::word_correction::levenshtein;
use crate::style::cleanup_check;
use std::collections::HashSet;

/// Most added content words a reply may have: one is a misheard word put right ("Lam ILC" as
/// "llama"), two is a name or a clause of the model's own.
pub const ADDED_WORDS_ALLOWED: usize = 1;
/// The fewest letters two words share at the start to count as forms of one word ("organise",
/// "organization").
const SHARED_START: usize = 5;
/// The fewest letters of a written word found inside a heard one ("setup" in "setupmd").
const INSIDE_LETTERS: usize = 3;
/// The fewest letters of a written word that may be a misheard word spelled right ("clitch" as
/// "glitch").
const SPELLING_LETTERS: usize = 4;
/// One letter in this many may differ between a misheard word and its right spelling.
const SPELLING_SHARE: usize = 3;

/// Small words cleanup adds and drops as grammar asks: articles, pronouns, auxiliaries,
/// prepositions and conjunctions.
pub(crate) const FUNCTION_WORDS: &str = "a an the this that these those there here it its it's i me my mine \
    we us our ours you your yours he him his she her hers they them their theirs one ones \
    am is are was were be been being have has had having do does did doing done will would shall \
    should can could may might must ought to of in on at by for with from into onto about as \
    than then so but and or nor if because while when where what which who whom whose why how \
    not no yes also too very just only even still yet all any some each every both either \
    neither such own same other another more most less least much many few up down out off over \
    under again once let let's get got going gonna wanna like well now okay ok oh um uh hmm";

/// The content words of `cleaned` that `transcript` never had, in order: words that are not
/// small grammar words, figures for numbers that were spoken, forms of a heard word, words
/// inside a heard one, or `vocabulary` (Words), compared without case or punctuation.
pub fn added_words(transcript: &str, cleaned: &str, vocabulary: &[String]) -> Vec<String> {
    let heard: Vec<String> = words(transcript).iter().map(|w| figure(w)).collect();
    let heard_set: HashSet<&str> = heard.iter().map(String::as_str).collect();
    let joined: HashSet<String> = heard.windows(2).map(|w| w.concat()).collect();
    // Numbers spoken in another script ("वन नाइंटी टू") are not in the list of number words.
    let numbers_heard = heard
        .iter()
        .any(|w| is_numeric(w) || kept_content::is_number(w) || !w.is_ascii());
    let known: HashSet<String> = vocabulary.iter().flat_map(|term| words(term)).collect();
    let function: HashSet<&str> = FUNCTION_WORDS.split_whitespace().collect();
    words(cleaned)
        .into_iter()
        .map(|w| figure(&w))
        .filter(|w| {
            let stem = w.split(['\'', '\u{2019}']).next().unwrap_or(w);
            !(function.contains(w.as_str())
                || function.contains(stem)
                || w.ends_with("n't")
                || heard_set.contains(w.as_str())
                || heard_set.contains(stem)
                || joined.contains(w.as_str())
                || known.contains(w.as_str())
                || (numbers_heard && (is_numeric(w) || kept_content::is_number(w)))
                || heard.iter().chain(&joined).any(|h| same_word(w, h)))
        })
        .collect()
}

/// How a percentage is said, in lower case: a model that writes "%" where none of these was heard
/// has made up the unit ("two point four lakh" as "2.4%").
const PERCENT_SAID: &[&str] = &["%", "percent", "per cent", "परसेंट", "प्रतिशत", "pratishat"];

/// Whether `cleaned` added more than [`ADDED_WORDS_ALLOWED`] content words to `transcript`, or a
/// "%" that was never said. A word heard in Devanagari may come back in Roman letters, or as the
/// English word it was ("आई वांट" as "I want"), which no comparison of letters finds; so each one
/// heard allows one word more. The model still cannot add more than it was given to rewrite.
pub fn added_content(transcript: &str, cleaned: &str, vocabulary: &[String]) -> bool {
    added_words(transcript, cleaned, vocabulary).len()
        > ADDED_WORDS_ALLOWED + devanagari_words(transcript)
        || added_percent(transcript, cleaned)
}

/// How many words of `transcript` are written in Devanagari.
fn devanagari_words(transcript: &str) -> usize {
    transcript
        .split_whitespace()
        .filter(|word| word.chars().any(|c| ('\u{0900}'..='\u{097F}').contains(&c)))
        .count()
}

/// Whether `cleaned` has a "%" though `transcript` never said a percentage.
fn added_percent(transcript: &str, cleaned: &str) -> bool {
    let heard = transcript.to_lowercase();
    cleaned.contains('%') && !PERCENT_SAID.iter().any(|said| heard.contains(said))
}

/// Two forms or spellings of one word: one inside the other, the same start of
/// [`SHARED_START`] letters, or a few letters apart.
fn same_word(written: &str, heard: &str) -> bool {
    let shared = written
        .chars()
        .zip(heard.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let letters = written.chars().count();
    shared >= SHARED_START
        || (letters >= INSIDE_LETTERS && heard.contains(written))
        || (heard.chars().count() >= SHARED_START && written.contains(heard))
        || (letters >= SPELLING_LETTERS
            && distance(written, heard) <= letters.max(heard.chars().count()) / SPELLING_SHARE)
}

/// The fewest letters added, removed or changed to turn `a` into `b`.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    levenshtein(&a, &b)
}

/// A number word as the figure cleanup writes for it ("seven" as "7"); any other word as it is.
fn figure(word: &str) -> String {
    cleanup_check::NUMBER_WORDS
        .iter()
        .find(|(spoken, _)| *spoken == word)
        .map_or_else(|| word.to_owned(), |(_, figure)| (*figure).to_owned())
}

/// A word with a digit in it: a figure, "21st", "7pm", "2x".
fn is_numeric(word: &str) -> bool {
    word.chars().any(|c| c.is_ascii_digit())
}

/// The words of `text`, lowercase: runs of letters and digits, with inner apostrophes.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '\u{2019}')
        .map(|w| w.trim_matches(|c| c == '\'' || c == '\u{2019}'))
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tidied_dictation_adds_nothing() {
        let heard = "so um she will using same zero point five litre for the tomatoes on twenty \
            third march twenty twenty eight";
        let cleaned = "She will be using the same 0.5 litre for the tomatoes on 23rd March 2028.";
        assert_eq!(added_words(heard, cleaned, &[]), Vec::<String>::new());
    }

    #[test]
    fn forms_and_joins_of_heard_words_are_not_added() {
        let heard = "lets plan the pick up and ask the organisation goes";
        let cleaned = "Let's plan the pickup and ask how the organization went.";
        assert_eq!(added_words(heard, cleaned, &[]), vec!["went"]);
    }

    #[test]
    fn words_entries_are_not_added() {
        let heard = "ask cloud about the rush code";
        let vocabulary = vec!["Claude".to_owned(), "Rust".to_owned()];
        assert!(added_words(heard, "Ask Claude about the Rust code.", &vocabulary).is_empty());
    }

    #[test]
    fn a_clause_of_the_models_own_is_added() {
        let heard = "send the invoice to accounts today";
        let cleaned = "Send the invoice to accounts today, and remind finance to approve the \
            vendor payment before Friday.";
        assert!(added_content(heard, cleaned, &[]));
        assert!(!added_content(
            heard,
            "Send the invoice to accounts today.",
            &[]
        ));
    }

    /// One word changed is a fix, not content added.
    #[test]
    fn one_word_is_allowed() {
        let heard = "paint the gate similar to what old orchard had and count what all pots are \
            still empty";
        let cleaned = "Paint the gate similar to what old kennel had, and count what pots are \
            still empty.";
        assert_eq!(added_words(heard, cleaned, &[]), vec!["kennel"]);
        assert!(!added_content(heard, cleaned, &[]));
    }

    /// Names never said, put in place of ones that were.
    #[test]
    fn names_of_the_models_own_are_added() {
        let heard = "the recipe which is written by Hermese himself and I also own Lamma book";
        let cleaned = "The recipe which is written by Helmsley himself, and I also own the \
            Llama book.";
        assert!(added_content(heard, cleaned, &[]));
        let heard = "the bench three from Hiremi's garden but the wooden bench that we saw for \
            using Elephant Three two point four metre plank";
        let cleaned = "The bench three from Haifmi's garden, but the wooden bench that we saw \
            for using EleutherAI 2.4 metre plank.";
        assert!(added_content(heard, cleaned, &[]));
    }

    #[test]
    fn misheard_words_put_right_are_not_added() {
        let heard = "there was a small clitch so go on watering the walk tree";
        let cleaned = "There was a small glitch, so go on watering the worktree.";
        assert!(added_words(heard, cleaned, &[]).is_empty());
    }

    #[test]
    fn numbers_spoken_in_hindi_may_be_figures() {
        let heard = "टेन डॉट ट्वेंटी डॉट ज़ीरो डॉट टू";
        assert!(!added_content(heard, "10.20.0.2", &[]));
    }

    #[test]
    fn a_percent_never_said_is_added() {
        let heard = "if the jug holds less than three point four then we keep adding zero";
        assert!(added_content(
            heard,
            "If the jug holds less than 3.4%, then we keep adding 0.",
            &[]
        ));
        assert!(!added_content(
            "it will be filled to thirty percent",
            "It will be filled to 30%.",
            &[]
        ));
        assert!(!added_content(
            "rated as twelve point five per cent",
            "Rated as 12.5%.",
            &[]
        ));
    }

    /// English heard in Devanagari and written back in English is the dictation, not added.
    #[test]
    fn english_heard_in_devanagari_may_come_back_in_english() {
        let heard = "आई नीड यू टू पेंट देम बेस्ड ऑन हाउ ब्राइट दे आर";
        let cleaned = "I need you to paint them based on how bright they are.";
        assert!(!added_content(heard, cleaned, &[]));
    }

    /// A reply longer than what was heard in Devanagari still counts as added.
    #[test]
    fn more_than_was_heard_in_devanagari_is_added() {
        let heard = "रैंक देम send the invoice today";
        let cleaned = "Rank them. Send the invoice today, and remind finance to approve the \
            vendor payment before Friday.";
        assert!(added_content(heard, cleaned, &[]));
    }

    #[test]
    fn devanagari_heard_and_written_alike_adds_nothing() {
        let heard = "कल की मीटिंग कैंसिल कर दो";
        assert!(!added_content(heard, "कल की मीटिंग कैंसिल कर दो।", &[]));
    }
}
