//! Which boost words go to the transcriber, and in what order, when there are more than the
//! budget holds.

use super::{DictionaryEntry, Kind, Source};

/// Boost words sent as transcription bias per dictation.
pub const MAX_TERMS: usize = 40;
/// Seconds within which a used entry ranks ahead of one that was not: 14 days.
pub const RECENT_WINDOW: i64 = 14 * 24 * 60 * 60;

/// Where an entry came from, in the order the budget keeps them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    /// Added by hand.
    Manual,
    /// Learned from an observed correction.
    Correction,
    /// Learned from a name seen on screen that was then dictated.
    Context,
}

impl Origin {
    /// The name fixtures use for it.
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::Manual => "manual",
            Origin::Correction => "correction",
            Origin::Context => "context",
        }
    }
}

/// Where `entry` came from: a learned entry with heard forms came from a correction.
pub fn origin(entry: &DictionaryEntry) -> Origin {
    match entry.source {
        Source::Manual => Origin::Manual,
        Source::Learned if entry.heard_forms.is_empty() => Origin::Context,
        Source::Learned => Origin::Correction,
    }
}

/// Whether `entry` was used within [`RECENT_WINDOW`] of `now` (Unix seconds).
pub fn is_recent(entry: &DictionaryEntry, now: i64) -> bool {
    entry
        .last_used
        .is_some_and(|last_used| now - last_used < RECENT_WINDOW)
}

/// The boost entries with a word, ranked: origin, then used within the window before not, then
/// most recently used, then by normalized word so the order is stable.
pub fn ranked(entries: &[DictionaryEntry], now: i64) -> Vec<&DictionaryEntry> {
    let mut boosts: Vec<(&DictionaryEntry, Origin, bool, String)> = entries
        .iter()
        .filter(|e| e.kind == Kind::Boost && !e.word.is_empty())
        .map(|e| (e, origin(e), is_recent(e, now), e.normalized_word()))
        .collect();
    boosts.sort_by(|a, b| {
        a.1.cmp(&b.1)
            .then_with(|| b.2.cmp(&a.2))
            // Later first; `None` sorts below any time.
            .then_with(|| b.0.last_used.cmp(&a.0.last_used))
            .then_with(|| a.3.cmp(&b.3))
    });
    boosts.into_iter().map(|(e, ..)| e).collect()
}

/// The words that fit `limit`, in rank order.
pub fn pack(entries: &[DictionaryEntry], now: i64, limit: usize) -> Vec<String> {
    ranked(entries, now)
        .into_iter()
        .take(limit)
        .map(|e| e.word.clone())
        .collect()
}
