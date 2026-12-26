//! New words seen once in a correction made in the field, waiting for a second dictation to
//! show the same fix. A word the speech model mishears comes back misheard the same way, while a
//! word swapped for another is seldom swapped the same way twice, so only the first is learned.

use super::entry::DictionaryEntry;
use crate::unicode_text::canonically_equal;
use serde::{Deserialize, Serialize};

/// How long a first sighting waits for its second: 30 days, in seconds.
pub const KEEP_FOR: i64 = 30 * 24 * 60 * 60;
/// Most first sightings kept; the oldest goes first.
pub const MAX_SIGHTINGS: usize = 200;

/// One correction seen once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sighting {
    /// What the person wrote, normalized as the dictionary normalizes it.
    pub phrase: String,
    /// What the speech model wrote there, normalized the same way.
    pub heard: String,
    /// The History row of the dictation it was seen in.
    pub dictation: String,
    /// Unix seconds.
    pub seen_at: i64,
}

/// Every correction seen once and still waiting.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingCorrections {
    pub sightings: Vec<Sighting>,
}

impl PendingCorrections {
    /// Whether `heard` corrected to `phrase` was seen before, in another dictation than
    /// `dictation`; the waiting sighting is then used up. The first time, it is kept to wait.
    pub fn seen_again(&mut self, phrase: &str, heard: &str, dictation: &str, now: i64) -> bool {
        self.sightings.retain(|s| now - s.seen_at < KEEP_FOR);
        let phrase = DictionaryEntry::normalize(phrase);
        let heard = DictionaryEntry::normalize(heard);
        if phrase.is_empty() || heard.is_empty() {
            return false;
        }
        let earlier = self.sightings.iter().position(|s| {
            canonically_equal(&s.phrase, &phrase) && canonically_equal(&s.heard, &heard)
        });
        match earlier {
            // The same dictation read twice is one sighting.
            Some(at) if self.sightings[at].dictation == dictation => false,
            Some(at) => {
                self.sightings.remove(at);
                true
            }
            None => {
                self.sightings.push(Sighting {
                    phrase,
                    heard,
                    dictation: dictation.to_owned(),
                    seen_at: now,
                });
                if self.sightings.len() > MAX_SIGHTINGS {
                    self.sightings.remove(0);
                }
                false
            }
        }
    }

    /// Drops the sightings of `phrase`, deleted or added by hand.
    pub fn drop_phrase(&mut self, phrase: &str) {
        let phrase = DictionaryEntry::normalize(phrase);
        self.sightings
            .retain(|s| !canonically_equal(&s.phrase, &phrase));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 24 * 60 * 60;

    #[test]
    fn a_fix_is_learned_the_second_time_it_is_seen_in_another_dictation() {
        let mut pending = PendingCorrections::default();
        assert!(!pending.seen_again("Rust", "Rush", "a", 0));
        assert!(
            !pending.seen_again("Rust", "Rush", "a", 10),
            "the same dictation again"
        );
        assert!(pending.seen_again("rust", "rush", "b", DAY));
        assert!(pending.sightings.is_empty(), "used up");
    }

    #[test]
    fn a_word_changed_once_is_never_learned() {
        let mut pending = PendingCorrections::default();
        assert!(!pending.seen_again("Thursday", "Tuesday", "a", 0));
        assert!(!pending.seen_again("Riya", "Priya", "b", DAY));
        assert!(
            !pending.seen_again("Thursday", "Monday", "c", 2 * DAY),
            "another heard word is another fix"
        );
        assert_eq!(pending.sightings.len(), 3);
    }

    #[test]
    fn a_sighting_waits_thirty_days_and_the_list_keeps_the_newest() {
        let mut pending = PendingCorrections::default();
        assert!(!pending.seen_again("Rust", "Rush", "a", 0));
        assert!(!pending.seen_again("Rust", "Rush", "b", KEEP_FOR));
        let mut full = PendingCorrections::default();
        for n in 0..=MAX_SIGHTINGS {
            full.seen_again(&format!("Word{n}"), "heard", &n.to_string(), 0);
        }
        assert_eq!(full.sightings.len(), MAX_SIGHTINGS);
        assert_eq!(full.sightings[0].phrase, "word1");
    }

    #[test]
    fn a_word_deleted_by_hand_stops_waiting() {
        let mut pending = PendingCorrections::default();
        pending.seen_again("Rust", "Rush", "a", 0);
        pending.drop_phrase("RUST");
        assert!(!pending.seen_again("Rust", "Rush", "b", DAY));
    }
}
