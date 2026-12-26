//! How long History keeps dictations, which dictations are not stored at all, and which
//! recordings no row names.

use crate::unicode_text;
use std::collections::HashSet;

/// How long History keeps a dictation and its recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Retention {
    SevenDays,
    #[default]
    ThirtyDays,
    NinetyDays,
    Forever,
}

/// Milliseconds in a day.
const DAY_MS: i64 = 86_400_000;

impl Retention {
    /// Every choice, shortest first.
    pub const ALL: [Self; 4] = [
        Self::SevenDays,
        Self::ThirtyDays,
        Self::NinetyDays,
        Self::Forever,
    ];

    /// The label shown for this choice.
    pub fn title(self) -> &'static str {
        match self {
            Self::SevenDays => "7 days",
            Self::ThirtyDays => "30 days",
            Self::NinetyDays => "90 days",
            Self::Forever => "Forever",
        }
    }

    fn days(self) -> Option<i64> {
        match self {
            Self::SevenDays => Some(7),
            Self::ThirtyDays => Some(30),
            Self::NinetyDays => Some(90),
            Self::Forever => None,
        }
    }

    /// Dictations recorded before this (Unix milliseconds) are deleted; `None` keeps everything.
    /// A day is 24 hours.
    pub fn cutoff_ms(self, now_ms: i64) -> Option<i64> {
        self.days().map(|days| now_ms - days * DAY_MS)
    }
}

/// A dictation where nothing was heard, which is not stored; a failed one with empty text is kept.
pub fn is_discardable(raw_text: &str, cleaned_text: &str, failed: bool) -> bool {
    !failed
        && unicode_text::trim_whitespaces_and_newlines(raw_text).is_empty()
        && unicode_text::trim_whitespaces_and_newlines(cleaned_text).is_empty()
}

/// Milliseconds a recording with no row is given before it counts as abandoned.
pub const ORPHAN_GRACE_MS: i64 = 3_600_000;

/// The recordings to delete: named by no row and older than the grace. `referenced` must come
/// from a store that loaded, since an empty one names nothing.
pub fn abandoned<'a>(
    on_disk: &'a [(String, i64)],
    referenced: &HashSet<&str>,
    now_ms: i64,
) -> Vec<&'a str> {
    on_disk
        .iter()
        .filter(|(name, modified_ms)| {
            !referenced.contains(name.as_str()) && now_ms - modified_ms > ORPHAN_GRACE_MS
        })
        .map(|(name, _)| name.as_str())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_788_000_000_000;

    #[test]
    fn cutoff_per_choice() {
        assert_eq!(Retention::default(), Retention::ThirtyDays);
        assert_eq!(Retention::SevenDays.cutoff_ms(NOW), Some(NOW - 7 * DAY_MS));
        assert_eq!(
            Retention::NinetyDays.cutoff_ms(NOW),
            Some(NOW - 90 * DAY_MS)
        );
        assert_eq!(Retention::Forever.cutoff_ms(NOW), None);
        let titles: Vec<_> = Retention::ALL.iter().map(|r| r.title()).collect();
        assert_eq!(titles, ["7 days", "30 days", "90 days", "Forever"]);
    }

    #[test]
    fn an_empty_dictation_is_discardable() {
        assert!(is_discardable("", "", false));
        assert!(is_discardable("  \n\t ", " ", false));
        assert!(!is_discardable("", "", true));
        assert!(!is_discardable("hello", "", false));
        assert!(!is_discardable("", "Hello.", false));
    }

    #[test]
    fn only_an_unnamed_recording_past_the_grace_is_swept() {
        let old = NOW - ORPHAN_GRACE_MS - 1;
        let fresh = NOW - 60_000;
        let disk = vec![
            ("kept.wav".to_owned(), old),
            ("orphan.wav".to_owned(), old),
            ("pending.wav".to_owned(), fresh),
        ];
        let named: HashSet<&str> = ["kept.wav"].into();
        assert_eq!(abandoned(&disk, &named, NOW), ["orphan.wav"]);
        assert!(abandoned(&disk[2..], &HashSet::new(), NOW).is_empty());
        let boundary = vec![("a.wav".to_owned(), NOW - ORPHAN_GRACE_MS)];
        assert!(abandoned(&boundary, &HashSet::new(), NOW).is_empty());
    }
}
