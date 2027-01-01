//! Removes far-side words that leaked through echo cancelling into your side's transcript: a run
//! of your words that repeats theirs as they say it, while your microphone is far quieter than
//! they are.

use unicode_normalization::UnicodeNormalization;

use super::slicing::{SAMPLE_RATE, Sample};
use super::transcript::TranscribedTurn;
use crate::dictionary::word_correction::levenshtein;

/// Matched words a run needs before it is taken out.
pub const MIN_RUN: usize = 3;
/// How far after the far side's words yours may start and still be their echo, in seconds.
pub const MAX_ECHO_DELAY: f64 = 1.5;
/// How far before theirs yours may start, allowing for error in estimating a word's time.
const MAX_ECHO_LEAD: f64 = 0.25;
/// Your microphone at least this loud against the far side, in dB, is you speaking.
pub const YOU_SPEAKING_DB: f64 = -12.0;
/// How far back the far side's level is taken, to cover echo cancelling's delay, in seconds.
const DELAY_REACH: f64 = 0.3;

/// Your side's turns with the echo taken out, and how many words were taken.
#[derive(Debug, Clone, PartialEq)]
pub struct WithoutEcho {
    pub you: Vec<TranscribedTurn>,
    pub dropped: usize,
}

/// A word as written, its matching form and its estimated span in the meeting.
#[derive(Debug, Clone)]
struct Word<'a> {
    written: &'a str,
    key: Vec<char>,
    start: f64,
    end: f64,
}

/// `you` without the runs of at least [`MIN_RUN`] words that repeat `them`'s words starting at
/// most [`MAX_ECHO_DELAY`] after theirs and before they finish them; with the two halves' samples (16 kHz, 16-bit,
/// mic then far side), a run where your microphone is within [`YOU_SPEAKING_DB`] of the far side is
/// kept as you speaking. A turn left with no words is dropped.
pub fn without_echo(
    you: &[TranscribedTurn],
    them: &[TranscribedTurn],
    halves: Option<(&[i16], &[i16])>,
) -> WithoutEcho {
    let far: Vec<Word> = them.iter().flat_map(words).collect();
    let mut by_time: Vec<usize> = (0..far.len()).collect();
    by_time.sort_by(|&a, &b| far[a].start.total_cmp(&far[b].start));
    let mut dropped = 0;
    let mut kept = Vec::with_capacity(you.len());
    for turn in you {
        let mine = words(turn);
        let mut removed = vec![false; mine.len()];
        let mut i = 0;
        while i < mine.len() {
            match echo_run(&mine, i, &far, &by_time, halves) {
                Some(last) => {
                    for (k, word) in mine.iter().enumerate().take(last + 1).skip(i) {
                        removed[k] = true;
                        dropped += usize::from(!word.key.is_empty());
                    }
                    i = last + 1;
                }
                None => i += 1,
            }
        }
        if !removed.contains(&true) {
            kept.push(turn.clone());
            continue;
        }
        let left: Vec<&Word> = mine
            .iter()
            .zip(&removed)
            .filter(|(_, g)| !**g)
            .map(|(w, _)| w)
            .collect();
        if left.iter().all(|w| w.key.is_empty()) {
            continue;
        }
        kept.push(TranscribedTurn {
            start: if removed[0] {
                left[0].start
            } else {
                turn.start
            },
            end: if removed[removed.len() - 1] {
                left[left.len() - 1].end
            } else {
                turn.end
            },
            text: left.iter().map(|w| w.written).collect::<Vec<_>>().join(" "),
            ..turn.clone()
        });
    }
    WithoutEcho { you: kept, dropped }
}

/// The last of your words in an echo run starting at `mine[i]`, if one does.
fn echo_run(
    mine: &[Word],
    i: usize,
    far: &[Word],
    by_time: &[usize],
    halves: Option<(&[i16], &[i16])>,
) -> Option<usize> {
    let first = &mine[i];
    if first.key.is_empty() {
        return None;
    }
    let from = by_time.partition_point(|&j| far[j].start < first.start - MAX_ECHO_DELAY);
    let mut best: Option<(usize, usize, usize, usize)> = None;
    for &j in by_time[from..]
        .iter()
        .take_while(|&&j| far[j].start <= first.start + MAX_ECHO_LEAD)
    {
        if !alike(&first.key, &far[j].key) {
            continue;
        }
        let (matched, last_mine, last_far) = aligned(mine, i, far, j);
        if best.is_none_or(|(m, ..)| matched > m) {
            best = Some((matched, last_mine, j, last_far));
        }
    }
    let (matched, last_mine, j, last_far) = best?;
    let offset = first.start - far[j].start;
    let echo = matched >= MIN_RUN
        && (-MAX_ECHO_LEAD..=MAX_ECHO_DELAY).contains(&offset)
        && first.start < far[last_far].end
        && halves.is_none_or(|(mic, them)| {
            mic_over_far_db(mic, them, first.start, mine[last_mine].end) < YOU_SPEAKING_DB
        });
    echo.then_some(last_mine)
}

/// How many words match from `mine[i]` and `far[j]` on, one word skipped on either side where the
/// recogniser heard one more or one fewer, and the last of each matched.
fn aligned(mine: &[Word], i: usize, far: &[Word], j: usize) -> (usize, usize, usize) {
    let (mut a, mut b) = (i, j);
    let (mut matched, mut last) = (0, (i, j));
    loop {
        // Words with no letters (a dash, a full stop alone) are stepped over.
        while a < mine.len() && mine[a].key.is_empty() {
            a += 1;
        }
        while b < far.len() && far[b].key.is_empty() {
            b += 1;
        }
        if a >= mine.len() || b >= far.len() {
            break;
        }
        let next = if alike(&mine[a].key, &far[b].key) {
            Some((a, b))
        } else {
            [(a + 1, b), (a, b + 1)].into_iter().find(|&(x, y)| {
                matched > 0 && x < mine.len() && y < far.len() && alike(&mine[x].key, &far[y].key)
            })
        };
        let Some((x, y)) = next else { break };
        matched += 1;
        last = (x, y);
        (a, b) = (x + 1, y + 1);
    }
    (matched, last.0, last.1)
}

/// Two matching forms the same word: equal, or for words of four letters or more, a letter in
/// four different.
fn alike(a: &[char], b: &[char]) -> bool {
    if a == b {
        return true;
    }
    let shorter = a.len().min(b.len());
    shorter >= 4 && levenshtein(a, b) <= shorter / 4
}

/// A turn's words, each given a share of its span by its length.
fn words(turn: &TranscribedTurn) -> Vec<Word<'_>> {
    let written: Vec<&str> = turn.text.split_whitespace().collect();
    let keys: Vec<Vec<char>> = written.iter().map(|w| key(w)).collect();
    let weight = |k: &Vec<char>| k.len().max(1) as f64;
    let total: f64 = keys.iter().map(weight).sum::<f64>().max(1.0);
    let span = turn.end - turn.start;
    let mut at = 0.0;
    written
        .into_iter()
        .zip(keys)
        .map(|(written, key)| {
            let start = turn.start + span * at / total;
            at += weight(&key);
            Word {
                written,
                key,
                start,
                end: turn.start + span * at / total,
            }
        })
        .collect()
}

/// A word's matching form: lower case, NFC, letters, digits and Devanagari's signs only, the
/// nukta dropped and candrabindu written as anusvara, as recognisers write either.
fn key(word: &str) -> Vec<char> {
    word.nfc()
        .flat_map(char::to_lowercase)
        .filter_map(|c| match c {
            '\u{093C}' | '\u{0964}' | '\u{0965}' | '\u{0970}' => None,
            '\u{0901}' => Some('\u{0902}'),
            '\u{0900}'..='\u{097F}' => Some(c),
            c if c.is_alphanumeric() => Some(c),
            _ => None,
        })
        .collect()
}

/// Your microphone's level over `start..end` against the far side's over the same span reaching
/// [`DELAY_REACH`] earlier, in dB.
pub fn mic_over_far_db(mic: &[i16], far: &[i16], start: f64, end: f64) -> f64 {
    level_db(mic, start, end) - level_db(far, start - DELAY_REACH, end)
}

/// The mean power of `samples` over `start..end` seconds, in dB; silence is -120.
fn level_db(samples: &[i16], start: f64, end: f64) -> f64 {
    let at = |t: f64| ((t.max(0.0) * SAMPLE_RATE) as usize).min(samples.len());
    let from = at(start);
    let part = &samples[from..at(end).max(from)];
    if part.is_empty() {
        return -120.0;
    }
    let power = part
        .iter()
        .map(|s| f64::from(s.value()).powi(2))
        .sum::<f64>()
        / part.len() as f64;
    10.0 * (power + 1e-12).log10()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::transcript::{THEM_ID, TurnTrack, YOU_ID};

    fn you(start: f64, end: f64, text: &str) -> TranscribedTurn {
        TranscribedTurn {
            speaker_id: YOU_ID.into(),
            start,
            end,
            text: text.into(),
            track: TurnTrack::You,
        }
    }

    fn them(start: f64, end: f64, text: &str) -> TranscribedTurn {
        TranscribedTurn {
            speaker_id: THEM_ID.into(),
            start,
            end,
            text: text.into(),
            track: TurnTrack::Them,
        }
    }

    fn texts(result: &WithoutEcho) -> Vec<&str> {
        result.you.iter().map(|t| t.text.as_str()).collect()
    }

    #[test]
    fn a_leaked_sentence_is_taken_out_whole() {
        let result = without_echo(
            &[you(
                12.3,
                15.4,
                "so the picnic is planned for Friday evening",
            )],
            &[them(
                12.0,
                15.0,
                "So the picnic is planned for Friday evening.",
            )],
            None,
        );
        assert!(result.you.is_empty(), "{result:?}");
        assert_eq!(result.dropped, 8);
    }

    #[test]
    fn your_own_words_around_a_leak_stay() {
        // AEC3 let "we can push it to Monday" through while you said "okay" either side.
        let result = without_echo(
            &[you(30.0, 35.0, "Okay. we can push it to Monday okay fine")],
            &[them(30.6, 33.2, "We can push it to Monday.")],
            None,
        );
        assert_eq!(texts(&result), ["Okay. okay fine"], "{result:?}");
        assert_eq!(result.dropped, 6);
    }

    #[test]
    fn a_hinglish_leak_is_found_in_devanagari_with_another_spelling() {
        // A nukta on one side only, and a word ("ये") the leak's reading lost.
        let result = without_echo(
            &[you(40.2, 43.8, "हाँ मैं बोल रहा था कि ज़रूरी है डेडलाइन फ्राइडे")],
            &[them(40.0, 43.5, "मैं बोल रहा था कि जरूरी है ये डेडलाइन फ्राइडे।")],
            None,
        );
        assert_eq!(texts(&result), ["हाँ"], "{result:?}");
        assert_eq!(result.dropped, 9);
    }

    #[test]
    fn a_hinglish_leak_in_roman_letters_is_found_too() {
        let result = without_echo(
            &[you(5.1, 8.0, "haan toh kal ka meeting cancel ho gaya hai")],
            &[them(5.0, 7.6, "Toh kal ka meeting cancel ho gaya hai.")],
            None,
        );
        assert_eq!(texts(&result), ["haan"], "{result:?}");
    }

    #[test]
    fn short_replies_stay() {
        let result = without_echo(
            &[
                you(10.2, 10.6, "Yes."),
                you(14.1, 14.6, "Okay."),
                you(18.0, 18.6, "हाँ हाँ"),
            ],
            &[
                them(9.0, 10.5, "Yes, can you hear me?"),
                them(13.0, 15.0, "Okay, let me share my screen."),
                them(17.5, 19.0, "हाँ हाँ, ठीक है"),
            ],
            None,
        );
        assert_eq!(texts(&result), ["Yes.", "Okay.", "हाँ हाँ"]);
        assert_eq!(result.dropped, 0);
    }

    #[test]
    fn a_number_you_repeat_back_after_them_stays() {
        // You read the code back 1.3 s after they began it, but once they finished it: echo
        // overlaps the words it repeats, so yours starting after theirs end are you.
        let result = without_echo(
            &[you(12.7, 14.6, "four five seven two nine, got it")],
            &[
                them(10.0, 11.3, "The OTP is"),
                them(11.4, 12.5, "four five seven two nine."),
            ],
            None,
        );
        assert_eq!(texts(&result), ["four five seven two nine, got it"]);
        assert_eq!(result.dropped, 0);
    }

    #[test]
    fn words_you_said_before_them_stay() {
        // The far side repeated you, so yours come first and are not echo.
        let result = without_echo(
            &[you(
                691.9,
                697.7,
                "क्योंकि उनके पौधे होंगे वो ऑलरेडी बड़े बड़े अलग गमले में लगे होंगे",
            )],
            &[them(
                697.1,
                713.1,
                "हाँ, अलग गमले में लगे, इधर उधर देखो, अगर पौधे ही नहीं है",
            )],
            None,
        );
        assert_eq!(result.dropped, 0, "{result:?}");
    }

    #[test]
    fn far_words_too_long_before_are_not_echo() {
        let result = without_echo(
            &[you(20.0, 22.0, "the budget is approved")],
            &[them(16.0, 18.0, "The budget is approved.")],
            None,
        );
        assert_eq!(result.dropped, 0);
    }

    #[test]
    fn a_loud_microphone_is_you_speaking_with_them() {
        // Both read the same line together: the text matches, but your microphone is loud.
        let mic = vec![6_554i16; 16_000 * 20];
        let far = vec![8_192i16; 16_000 * 20];
        let turns_you = [you(10.2, 12.2, "we the people of India")];
        let turns_them = [them(10.0, 12.0, "We the people of India")];
        let loud = without_echo(&turns_you, &turns_them, Some((&mic, &far)));
        assert_eq!(loud.dropped, 0);
        let leak = vec![328i16; 16_000 * 20];
        let quiet = without_echo(&turns_you, &turns_them, Some((&leak, &far)));
        assert_eq!(quiet.dropped, 5);
    }

    #[test]
    fn the_level_compares_the_mic_with_the_far_side_just_before() {
        let mic = vec![3_276i16; 16_000];
        let far = vec![32_760i16; 16_000];
        assert!((mic_over_far_db(&mic, &far, 0.5, 0.8) + 20.0).abs() < 1e-6);
        assert_eq!(level_db(&mic, 2.0, 3.0), -120.0);
        // An end before the start is an empty span, not a panic.
        assert_eq!(level_db(&mic, 0.8, 0.5), -120.0);
    }

    #[test]
    fn matching_forms_ignore_case_marks_and_spelling() {
        assert_eq!(key("Friday,"), key("friday"));
        assert_eq!(key("ज़रूरी"), key("जरूरी"));
        assert_eq!(key("हाँ।"), key("हां"));
        assert!(alike(&key("deployment"), &key("deploymant")));
        assert!(!alike(&key("is"), &key("it")));
    }
}
