//! When a dictation's audio is read while it is still spoken, for a model that reads a whole
//! recording at once, and how those reads join. Each read goes back over the end of the one before
//! it, and the two join in the middle of the words they agree on: read from a cut instead, the model
//! heard other words near it.

use super::clean_ahead::plain;
use super::void_dictation::DEAD_MICROPHONE_RMS;
use crate::unicode_text::canonically_equal;

/// Samples a second of the audio counted here.
const RATE: usize = 16_000;
/// A chunk quieter than this share of the loudest one so far has no speech in it.
const QUIET_SHARE: f32 = 0.12;
/// This much quiet is a pause, after which what was said so far is read.
const PAUSE: usize = RATE * 3 / 10;
/// Once the key is let go, this much is enough: nothing more is expected.
const RELEASED_PAUSE: usize = RATE / 10;
/// The least new audio worth a read while the key is held.
const LEAST: usize = RATE * 3;
/// How far a read goes back before the end of the one before it, at least, so a dictation shorter than
/// this is always read from its start and never joined.
const OVERLAP: usize = RATE * 16;
/// More than this left unread is read however quiet it is: it may be a voice that trailed off.
const SPARE: usize = RATE / 2;
/// The words two reads must agree on in a row to be joined.
const AGREED: usize = 4;
/// How many of the newest words a join is looked for in: more than [`OVERLAP`] and a pause hold.
const SEARCHED: usize = 120;
/// How many words two reads may share beyond half as many again as their audio suggests: people do
/// not speak at one speed.
const SLACK: usize = 6;

/// A stretch of the audio to read, in samples from its start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub from: usize,
    pub to: usize,
}

/// Decides what to read as the audio comes in.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    /// Samples heard.
    heard: usize,
    /// The loudest chunk's RMS.
    peak: f32,
    /// Where the last chunk with speech ended.
    spoken_to: usize,
    /// The middle of each pause, where a read may begin.
    pauses: Vec<usize>,
    /// The pause being heard is already in `pauses`.
    in_pause: bool,
    /// Where the last read asked for ends.
    read_to: usize,
    released: bool,
}

impl Plan {
    /// Takes in a chunk of `samples` at RMS `level`; the stretch to read now, if one is due.
    pub fn hear(&mut self, samples: usize, level: f32) -> Option<Span> {
        self.heard += samples;
        self.peak = self.peak.max(level);
        if level >= (self.peak * QUIET_SHARE).max(DEAD_MICROPHONE_RMS * 2.0) {
            self.spoken_to = self.heard;
            self.in_pause = false;
        }
        self.due()
    }

    /// The key was let go; the stretch to read now, if speech had already ended.
    pub fn release(&mut self) -> Option<Span> {
        self.released = true;
        self.due()
    }

    /// The audio is over: what is still to read, `None` when that is a moment of quiet.
    pub fn finish(&mut self) -> Option<Span> {
        (self.read_to == 0 || self.words_may_be_left()).then(|| self.read(self.heard))
    }

    fn words_may_be_left(&self) -> bool {
        self.spoken_to > self.read_to || self.heard - self.read_to > SPARE
    }

    fn due(&mut self) -> Option<Span> {
        let quiet = self.heard - self.spoken_to;
        if self.released {
            return (quiet >= RELEASED_PAUSE && self.words_may_be_left())
                .then(|| self.read(self.heard));
        }
        if self.spoken_to <= self.read_to || quiet < PAUSE || self.in_pause {
            return None;
        }
        self.in_pause = true;
        let middle = self.spoken_to + quiet / 2;
        let read = (middle - self.read_to >= LEAST).then(|| self.read(middle));
        self.pauses.push(middle);
        read
    }

    /// A read up to `to`, from the last pause at least [`OVERLAP`] before the last read's end.
    fn read(&mut self, to: usize) -> Span {
        let latest = self.read_to.saturating_sub(OVERLAP);
        let from = self.pauses.iter().rev().find(|&&at| at <= latest);
        self.read_to = to;
        Span {
            from: from.copied().unwrap_or(0),
            to,
        }
    }
}

/// `before` and then `after`, a read that went back over its end: joined in the middle of the
/// longest run of words both hold, compared without case or punctuation. `None` when they agree on
/// fewer than [`AGREED`] in a row there. `shared` is the part of `after`'s audio, 0 to 1, that
/// `before` had read too: a run that would make the two share far more or fewer words than that is a
/// phrase said twice, and joining there would lose what was said between.
pub fn join(before: &str, after: &str, shared: f64) -> Option<String> {
    let before: Vec<&str> = before.split_whitespace().collect();
    let after: Vec<&str> = after.split_whitespace().collect();
    let skipped = before.len().saturating_sub(SEARCHED);
    let old: Vec<String> = before[skipped..].iter().map(|w| plain(w)).collect();
    let new: Vec<String> = after.iter().map(|w| plain(w)).collect();
    let expected = (new.len() as f64 * shared.clamp(0.0, 1.0)).round() as usize;
    let slack = expected / 2 + SLACK;
    // The length of the run ending at each word of `new`, for the word of `old` before this one.
    let mut runs = vec![0; new.len() + 1];
    let (mut longest, mut old_end, mut new_end) = (0, 0, 0);
    for (i, word) in old.iter().enumerate() {
        let mut next = vec![0; new.len() + 1];
        for (j, other) in new.iter().enumerate() {
            if canonically_equal(word, other) {
                next[j + 1] = runs[j] + 1;
                let both_hold = (old.len() - (i + 1)) + (j + 1);
                if next[j + 1] > longest && both_hold.abs_diff(expected) <= slack {
                    (longest, old_end, new_end) = (next[j + 1], i + 1, j + 1);
                }
            }
        }
        runs = next;
    }
    if longest < AGREED {
        return None;
    }
    let back = longest - longest / 2;
    let kept = &before[..skipped + old_end - back];
    Some([kept, &after[new_end - back..]].concat().join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHUNK: usize = 320;

    /// Feeds `seconds` at `level`; the reads asked for.
    fn feed(plan: &mut Plan, seconds: f64, level: f32) -> Vec<Span> {
        let chunks = (seconds * RATE as f64) as usize / CHUNK;
        (0..chunks)
            .filter_map(|_| plan.hear(CHUNK, level))
            .collect()
    }

    #[test]
    fn a_pause_reads_what_was_said_once() {
        let mut plan = Plan::default();
        assert!(feed(&mut plan, 5.0, 0.2).is_empty());
        let reads = feed(&mut plan, 2.0, 0.001);
        assert_eq!(reads.len(), 1);
        assert_eq!(reads[0].from, 0);
        // The middle of the pause as it was heard.
        assert!((5 * RATE..5 * RATE + PAUSE).contains(&reads[0].to));
    }

    #[test]
    fn a_pause_soon_after_a_read_is_not_read() {
        let mut plan = Plan::default();
        feed(&mut plan, 5.0, 0.2);
        assert_eq!(feed(&mut plan, 0.5, 0.001).len(), 1);
        feed(&mut plan, 1.0, 0.2);
        assert!(feed(&mut plan, 0.5, 0.001).is_empty());
    }

    #[test]
    fn a_later_read_goes_back_to_a_pause_well_before_the_last_one() {
        let mut plan = Plan::default();
        let mut reads = Vec::new();
        for _ in 0..8 {
            feed(&mut plan, 5.0, 0.2);
            reads.extend(feed(&mut plan, 0.5, 0.001));
        }
        assert_eq!(reads.len(), 8);
        assert_eq!(reads[1].from, 0);
        let (before, last) = (reads[6], reads[7]);
        assert!(last.from > 0);
        assert!(before.to - last.from >= OVERLAP);
    }

    #[test]
    fn nothing_is_left_to_read_when_speech_ended_before_the_last_read() {
        let mut plan = Plan::default();
        feed(&mut plan, 2.0, 0.2);
        assert!(feed(&mut plan, 0.2, 0.001).is_empty());
        let read = plan.release().expect("speech had ended");
        assert_eq!(read.to, (2.2 * RATE as f64) as usize);
        assert!(feed(&mut plan, 0.12, 0.001).is_empty());
        assert_eq!(plan.finish(), None);
    }

    #[test]
    fn speech_after_the_release_is_read() {
        let mut plan = Plan::default();
        feed(&mut plan, 2.0, 0.2);
        assert_eq!(plan.release(), None, "still talking");
        assert_eq!(feed(&mut plan, 0.1, 0.2), []);
        assert_eq!(feed(&mut plan, 0.12, 0.001).len(), 1);
        feed(&mut plan, 0.1, 0.2);
        let last = plan.finish().expect("more was said");
        assert_eq!((last.from, last.to), (0, plan.heard));
    }

    #[test]
    fn a_voice_that_trails_off_is_still_read() {
        let mut plan = Plan::default();
        feed(&mut plan, 5.0, 0.3);
        assert_eq!(feed(&mut plan, 2.0, 0.02).len(), 1);
        let read = plan.release().expect("two quiet seconds are left");
        assert_eq!(read.to, 7 * RATE);
        assert_eq!(plan.finish(), None);
    }

    #[test]
    fn silence_alone_is_still_read_once() {
        let mut plan = Plan::default();
        feed(&mut plan, 1.0, 0.0);
        assert!(plan.finish().is_some());
        assert_eq!(plan.finish(), None);
    }

    #[test]
    fn reads_join_in_the_middle_of_the_words_they_agree_on() {
        // The first read's end, cut short, gives way to the second; the second's start to the first.
        assert_eq!(
            join(
                "We should check the logs, before we ship the knew.",
                "chuck the logs before we ship the new build today.",
                0.8
            )
            .as_deref(),
            Some("We should check the logs, before we ship the new build today.")
        );
    }

    #[test]
    fn reads_that_do_not_agree_are_not_joined() {
        assert_eq!(
            join("one two three four", "one two three five six", 0.6),
            None
        );
        assert_eq!(join("", "one two three four", 0.5), None);
    }

    /// The overlap was misread, and a phrase from long before it is said again after it.
    #[test]
    fn a_phrase_said_twice_is_no_place_to_join() {
        let filler =
            |from: usize, to: usize| -> String { (from..to).map(|n| format!("w{n} ")).collect() };
        let phrase = "send me the updated report by friday";
        let before = format!("{phrase} {}", filler(0, 60));
        let misheard: String = (40..60).map(|n| format!("x{n} ")).collect();
        let after = format!("{misheard} {} {phrase}", filler(60, 70));
        assert_eq!(join(&before, &after, 20.0 / 37.0), None);
        // Read the same both times, the overlap is found and every word kept.
        let after = format!("{} {} {phrase}", filler(40, 60), filler(60, 70));
        assert_eq!(
            join(&before, &after, 20.0 / 37.0),
            Some(format!("{phrase} {}{phrase}", filler(0, 70)))
        );
    }
}
