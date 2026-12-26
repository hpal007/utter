//! The decision logic of the watch for a correction: after each read of the field the dictation
//! was pasted into, keep looking, learn, or stop and say why. Platform-independent.

use super::correction_learner::{Candidate, Extraction};
use super::correction_observation::EndReason;
use crate::history::edit_vector::EditVector;

/// What one read of the field found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldRead {
    /// The dictation was found; its candidates may be empty.
    Found(Extraction),
    /// The field holds text, but not the dictation.
    OtherText,
    /// The same field, with nothing readable in it.
    Empty,
    /// No editable element has focus in the app.
    NoTarget,
    /// Another app or another field is in front.
    MovedAway,
    /// The watch cannot go on: a password field, a newer dictation, reading turned off.
    Stop(EndReason),
}

/// What the watch has seen so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WatchState {
    /// The dictation was found in the field at least once.
    pub sighted: bool,
    /// Candidates seen in the last read, waiting for a second read to agree.
    pub pending: Option<Vec<Candidate>>,
    /// The last alignment that found the dictation; written to the row however the watch ends.
    pub last_vector: Option<EditVector>,
}

/// What made a correction seen once count as finished typing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settling {
    /// A second read two seconds later agreed.
    SecondRead,
    /// The words were sent: a Return, or the field emptied.
    Send,
}

impl Settling {
    /// The name written to the log.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SecondRead => "secondRead",
            Self::Send => "send",
        }
    }
}

/// What the watch does after a read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Still worth another read; the reason is what is recorded if the window elapses now.
    KeepWatching(EndReason),
    /// Learn these, and stop.
    Learn(Vec<Candidate>, Settling),
    /// Stop, for this reason.
    End(EndReason),
}

/// How many characters either side of the cursor to read while watching `delivered`: the
/// cursor's own bound widened by the dictation's length, so a long dictation is read whole and
/// its start is not counted as deleted.
pub fn read_bound(delivered: &str, bound: usize) -> usize {
    bound.saturating_add(delivered.chars().count())
}

/// The next state and action after `read`. `saw_return` is a plain Return pressed since the
/// previous read; Shift+Return is a newline and is never passed. A Return counts as a send only
/// once the next read shows the dictation gone.
pub fn step(state: &WatchState, read: FieldRead, saw_return: bool) -> (WatchState, Action) {
    let mut next = state.clone();
    match read {
        FieldRead::Stop(reason) => (next, Action::End(reason)),
        FieldRead::Found(extraction) => {
            next.sighted = true;
            next.last_vector = Some(extraction.vector);
            if extraction.candidates.is_empty() {
                next.pending = None;
                return (next, Action::KeepWatching(EndReason::NoCorrectionInWindow));
            }
            if state.pending.as_ref() == Some(&extraction.candidates) {
                next.pending = None;
                return (
                    next,
                    Action::Learn(extraction.candidates, Settling::SecondRead),
                );
            }
            next.pending = Some(extraction.candidates);
            (next, Action::KeepWatching(EndReason::NoCorrectionInWindow))
        }
        FieldRead::OtherText => {
            next.pending = None;
            // The dictation left the field after a Return: sent, and what was typed over it stands.
            if saw_return && state.sighted {
                return (next, sent(state));
            }
            (next, Action::KeepWatching(EndReason::NoCorrectionInWindow))
        }
        FieldRead::Empty | FieldRead::NoTarget => {
            next.pending = None;
            if saw_return {
                return (next, sent(state));
            }
            // Emptied by a send without a Return, or cleared: the words stood as they were.
            if state.sighted {
                return match &state.pending {
                    Some(pending) => (next, Action::Learn(pending.clone(), Settling::Send)),
                    None => (next, Action::End(EndReason::FieldEmptied)),
                };
            }
            (next, Action::KeepWatching(EndReason::TargetExposesNoText))
        }
        FieldRead::MovedAway => {
            next.pending = None;
            (next, Action::KeepWatching(EndReason::MovedAway))
        }
    }
}

/// A send finishes the typing: a correction seen once is learned, nothing seen is accepted.
fn sent(state: &WatchState) -> Action {
    match &state.pending {
        Some(pending) => Action::Learn(pending.clone(), Settling::Send),
        None => Action::End(EndReason::Sent),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The last alignment survives later reads that did not find the dictation.
    #[test]
    fn the_state_carries_the_last_alignment() {
        let vector = EditVector {
            matched: 4,
            substituted: 1,
            ..EditVector::default()
        };
        let found = FieldRead::Found(Extraction {
            vector,
            candidates: Vec::new(),
        });
        let (sighted, _) = step(&WatchState::default(), found, false);
        let (after, _) = step(&sighted, FieldRead::MovedAway, false);
        assert_eq!(after.last_vector, Some(vector));
        assert!(after.sighted);
    }

    /// A dictation longer than the bound is read whole; a short one adds its length to it.
    #[test]
    fn the_read_covers_the_whole_dictation() {
        let long = "word ".repeat(200);
        assert!(read_bound(&long, 400) >= long.chars().count() + 400);
        assert_eq!(read_bound("Why is it not working?", 400), 422);
        assert_eq!(read_bound("नमस्ते", 400), 406);
    }

    /// A dictation longer than a 400-character read has no deletions once read whole.
    #[test]
    fn a_long_dictation_read_whole_has_no_deletions() {
        let delivered = "alpha beta gamma delta epsilon zeta eta theta iota kappa ".repeat(10);
        let cut: String = delivered
            .chars()
            .skip(delivered.chars().count() - 400)
            .collect();
        let clipped = crate::dictionary::correction_learner::extract(&delivered, &cut);
        let whole = crate::dictionary::correction_learner::extract(&delivered, &delivered);
        assert!(clipped.is_none_or(|e| e.vector.deleted > 0));
        assert_eq!(whole.map(|e| e.vector.deleted), Some(0));
    }
}
