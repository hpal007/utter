//! Rewrites a meeting's Devanagari turns in Roman letters with the summary model: an English
//! word as the English word, a Hindi one as Hinglish is typed. A rewrite is kept only when it
//! sounds like what was heard, which catches a translation, Devanagari left in, and a Roman word
//! lost or changed; one Hindi word changed in a long turn can still pass.

use super::summary::MeetingPrompt;
use crate::dictionary::word_correction::levenshtein;
use crate::history::spelling_fold;
use crate::models::token_estimate::is_devanagari;
use crate::style::prompts::meeting;

/// The most characters of turns one request carries, well inside the helper's context.
pub const REQUEST_CHARACTERS: usize = 1_200;

/// The most a rewrite's consonants may differ from what was heard, as a share of the longer:
/// those of "because" and "बिकॉज़" agree, those of a dropped or swapped word do not.
const MAX_SOUND_CHANGE: f64 = 0.3;

/// Whether `text` has a letter in Devanagari, and so is rewritten.
pub fn has_devanagari(text: &str) -> bool {
    text.chars().any(is_devanagari)
}

/// The turns to rewrite, by index into `texts`, in requests of at most
/// [`REQUEST_CHARACTERS`]; a longer turn goes alone.
pub fn requests(texts: &[&str]) -> Vec<Vec<usize>> {
    let mut requests: Vec<Vec<usize>> = Vec::new();
    let mut size = 0;
    for (at, text) in texts.iter().enumerate().filter(|(_, t)| has_devanagari(t)) {
        let length = text.chars().count();
        match requests.last_mut() {
            Some(request) if size + length <= REQUEST_CHARACTERS => request.push(at),
            _ => {
                requests.push(vec![at]);
                size = 0;
            }
        }
        size += length;
    }
    requests
}

/// The request for `lines`, numbered from 1.
pub fn prompt(lines: &[&str]) -> MeetingPrompt {
    let user = lines
        .iter()
        .enumerate()
        .map(|(n, line)| format!("{}: {}", n + 1, line.trim()))
        .collect::<Vec<_>>()
        .join("\n");
    let characters = user.chars().count();
    MeetingPrompt {
        system: meeting::ROMAN.to_owned(),
        user,
        // A Roman letter for each Devanagari one, about four letters a token, with room to spare.
        response_tokens: u32::try_from(characters / 2 + 64).unwrap_or(u32::MAX),
    }
}

/// Each of `count` lines in `reply`, by its number; a line the reply left out is `None`.
pub fn lines(reply: &str, count: usize) -> Vec<Option<String>> {
    let mut lines = vec![None; count];
    for line in reply.lines() {
        let Some((number, text)) = line.split_once(':') else {
            continue;
        };
        let Ok(number) = number.trim().trim_matches('*').parse::<usize>() else {
            continue;
        };
        if let Some(slot) = number.checked_sub(1).and_then(|at| lines.get_mut(at))
            && slot.is_none()
        {
            *slot = Some(text.trim().to_owned());
        }
    }
    lines
}

/// What `heard` becomes: `rewrite` when it is in Roman letters, keeps every word `heard` had in
/// them, in order, and sounds like `heard`; else `heard`.
pub fn settle(heard: String, rewrite: Option<String>) -> String {
    match rewrite {
        Some(rewrite) if is_faithful(&heard, &rewrite) => rewrite,
        _ => heard,
    }
}

fn is_faithful(heard: &str, rewrite: &str) -> bool {
    !rewrite.is_empty()
        && !has_devanagari(rewrite)
        && keeps_roman_words(heard, rewrite)
        && sound_change(heard, rewrite) <= MAX_SOUND_CHANGE
}

/// Whether every word of `heard` in Roman letters is in `rewrite`, in order, case and the
/// punctuation around it aside.
fn keeps_roman_words(heard: &str, rewrite: &str) -> bool {
    let mut written = rewrite.split_whitespace().map(plain);
    heard
        .split_whitespace()
        .filter(|w| !has_devanagari(w))
        .map(plain)
        .filter(|w| !w.is_empty())
        .all(|word| written.any(|w| w == word))
}

fn plain(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}

/// How far apart the consonants of `heard` and `rewrite` are, as a share of the longer.
fn sound_change(heard: &str, rewrite: &str) -> f64 {
    let (a, b) = (consonants(heard), consonants(rewrite));
    let longer = a.len().max(b.len());
    if longer == 0 {
        return 0.0;
    }
    levenshtein(&a, &b) as f64 / longer as f64
}

/// The consonants of `text` as `spelling_fold::phonetic` keys them, each word's leading vowel
/// dropped too: a vowel is where Devanagari and English spellings part most.
fn consonants(text: &str) -> Vec<char> {
    spelling_fold::phonetic(text)
        .chars()
        .filter(|c| c.is_alphanumeric() && !"aeiouy".contains(*c))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made-up turns, and rewrites as a summary model gives them.
    #[test]
    fn a_rewrite_that_sounds_like_the_turn_is_kept() {
        for (heard, rewrite) in [
            (
                "उसको बस किताब रखने की एक जगह है, बट वाई द डोर क्लोज़ इज वाट आई कैन नॉट सी",
                "usko bas kitaab rakhne ki ek jagah hai, but why the door close is what I can not see",
            ),
            (
                "Look, I am keeping it in another box, but उसमें आज भी एक पुराना टिकट है",
                "Look, I am keeping it in another box, but usme aaj bhi ek purana ticket hai",
            ),
            (
                "कल मेरा दोस्त भी नाचेगा। हू इज़ ब्रिंगिंग द लेमन केक",
                "Kal mera dost bhi naachega. Who is bringing the lemon cake",
            ),
            ("ठीक है, ओके", "Theek hai, okay"),
        ] {
            assert_eq!(
                settle(heard.into(), Some(rewrite.into())),
                rewrite,
                "{heard}"
            );
        }
    }

    #[test]
    fn a_rewrite_that_drops_or_changes_words_keeps_the_turn() {
        for (heard, rewrite) in [
            // Translated, not written in Roman letters.
            ("तो मैंने दोनों गमले रखे थे", "So I had kept both pots"),
            // A word in Roman letters lost.
            (
                "So द स मुझे लाल कुर्सी मिल गया, वो ऐसे",
                "the sa mujhe laal kursi mil gaya, woh aise",
            ),
            // Still in Devanagari.
            ("हाँ कर लो", "हाँ kar lo"),
        ] {
            assert_eq!(settle(heard.into(), Some(rewrite.into())), heard, "{heard}");
        }
        assert_eq!(settle("मतलब".into(), None), "मतलब");
        assert_eq!(settle("मतलब".into(), Some(String::new())), "मतलब");
    }

    #[test]
    fn turns_with_devanagari_go_in_requests_of_bounded_size() {
        let long = "क".repeat(REQUEST_CHARACTERS);
        let texts = ["हाँ", "Okay", "ठीक है", long.as_str(), "मतलब"];
        assert_eq!(requests(&texts), vec![vec![0, 2], vec![3], vec![4]]);
        assert!(requests(&["Okay", "Fine"]).is_empty());
    }

    #[test]
    fn the_reply_is_read_line_by_line_by_number() {
        let reply = "1: haan\n**2**: theek hai\nnoise\n4: beyond\n2: again";
        assert_eq!(
            lines(reply, 3),
            vec![Some("haan".into()), Some("theek hai".into()), None]
        );
        let prompt = prompt(&["हाँ", " ठीक है "]);
        assert_eq!(prompt.user, "1: हाँ\n2: ठीक है");
        assert_eq!(prompt.system, meeting::ROMAN);
    }
}
