//! Plans a finished transcript's delivery: where it goes, when the overlay closes, and whether
//! Return is pressed after.

use super::delivery_target::{Change, OfferReason, SecureInputState};
use crate::unicode_text::trim_whitespaces_and_newlines;

/// Where the text goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Paste at the cursor.
    Cursor,
    /// Nowhere to paste, or not where the words were meant for: offer them, saying why.
    Offer(OfferReason),
}

/// When the overlay closes after delivery.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OverlayDismissal {
    Immediate,
    /// Hold the cleanup-failure indicator this many seconds first.
    AfterCleanupOutcome(f64),
}

/// How a finished transcript is delivered.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub overlay: OverlayDismissal,
    /// `None` when the transcript is empty.
    pub target: Option<Target>,
    /// Press Return after the paste, for a spoken "press enter".
    pub press_enter: bool,
}

/// Seconds the overlay keeps showing a cleanup failure before it closes.
pub const CLEANUP_OUTCOME_HOLD: f64 = 2.5;

/// What the paste carries: the text, with a space after sentence-ending punctuation.
pub fn text_to_write(transcript: &str) -> String {
    if transcript.ends_with(['.', '!', '?']) {
        format!("{transcript} ")
    } else {
        transcript.to_owned()
    }
}

/// What a delivery plan is made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryInputs<'a> {
    pub final_transcript: &'a str,
    pub has_editable_target: bool,
    /// How the field moved between key up and now.
    pub target_change: Option<Change>,
    /// The app in front now, for the reason shown.
    pub front_app_name: Option<&'a str>,
    pub press_enter_requested: bool,
    pub hold_for_cleanup_outcome: bool,
    pub secure_input: SecureInputState,
}

/// The delivery plan: nothing for an empty transcript, kept on the clipboard under secure input
/// or a changed target, else pasted at the cursor.
pub fn plan(facts: &DeliveryInputs<'_>) -> Plan {
    // An empty transcript still honours a spoken "press enter", but only into a text
    // field, the one the dictation began in: never under secure input or after the target changed.
    if trim_whitespaces_and_newlines(facts.final_transcript).is_empty() {
        return Plan {
            overlay: OverlayDismissal::Immediate,
            target: None,
            press_enter: facts.press_enter_requested
                && facts.has_editable_target
                && facts.target_change.is_none()
                && facts.secure_input.offer_reason().is_none(),
        };
    }
    if let Some(reason) = facts.secure_input.offer_reason() {
        return Plan {
            overlay: OverlayDismissal::Immediate,
            target: Some(Target::Offer(reason)),
            press_enter: false,
        };
    }
    let overlay = if facts.hold_for_cleanup_outcome {
        OverlayDismissal::AfterCleanupOutcome(CLEANUP_OUTCOME_HOLD)
    } else {
        OverlayDismissal::Immediate
    };
    if let Some(change) = facts.target_change {
        return Plan {
            overlay,
            target: Some(Target::Offer(OfferReason::TargetChanged {
                change,
                app_name: facts.front_app_name.map(str::to_owned),
            })),
            press_enter: false,
        };
    }
    Plan {
        overlay,
        target: Some(if facts.has_editable_target {
            Target::Cursor
        } else {
            Target::Offer(OfferReason::NoTarget)
        }),
        press_enter: facts.press_enter_requested,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(transcript: &str) -> DeliveryInputs<'_> {
        DeliveryInputs {
            final_transcript: transcript,
            has_editable_target: true,
            target_change: None,
            front_app_name: None,
            press_enter_requested: false,
            hold_for_cleanup_outcome: false,
            secure_input: SecureInputState::Off,
        }
    }

    #[test]
    fn a_silent_press_enter_never_goes_to_another_field() {
        let moved = plan(&DeliveryInputs {
            press_enter_requested: true,
            target_change: Some(Change::AppChanged),
            ..facts("  ")
        });
        assert_eq!((moved.target, moved.press_enter), (None, false));
    }

    /// Return on a file or a button would rename the one or press the other.
    #[test]
    fn a_silent_press_enter_needs_a_text_field() {
        let silent = |has_editable_target| {
            plan(&DeliveryInputs {
                press_enter_requested: true,
                has_editable_target,
                ..facts("")
            })
            .press_enter
        };
        assert!(silent(true));
        assert!(!silent(false));
    }

    #[test]
    fn plans_each_case() {
        for text in ["", "   ", "\n\t "] {
            let p = plan(&facts(text));
            assert_eq!(
                (p.target, p.overlay, p.press_enter),
                (None, OverlayDismissal::Immediate, false)
            );
        }
        let silent_enter = plan(&DeliveryInputs {
            press_enter_requested: true,
            ..facts("  ")
        });
        assert_eq!(
            (silent_enter.target, silent_enter.press_enter),
            (None, true)
        );
        assert_eq!(plan(&facts("hello")).target, Some(Target::Cursor));
        assert!(!matches!(
            plan(&facts("hello")).target,
            Some(Target::Offer(_))
        ));
        let nowhere = plan(&DeliveryInputs {
            has_editable_target: false,
            press_enter_requested: true,
            ..facts("hello")
        });
        assert_eq!(nowhere.target, Some(Target::Offer(OfferReason::NoTarget)));
        assert!(nowhere.press_enter);
        let switched = plan(&DeliveryInputs {
            target_change: Some(Change::AppChanged),
            front_app_name: Some("Safari"),
            press_enter_requested: true,
            hold_for_cleanup_outcome: true,
            ..facts("hello")
        });
        assert_eq!(
            switched.target,
            Some(Target::Offer(OfferReason::TargetChanged {
                change: Change::AppChanged,
                app_name: Some("Safari".into())
            }))
        );
        assert!(!switched.press_enter);
        assert_eq!(
            switched.overlay,
            OverlayDismissal::AfterCleanupOutcome(CLEANUP_OUTCOME_HOLD)
        );
        let secure = plan(&DeliveryInputs {
            press_enter_requested: true,
            secure_input: SecureInputState::Held {
                holder: Some("Terminal".into()),
                holder_is_target: Some(false),
            },
            ..facts("hello")
        });
        assert!(matches!(secure.target, Some(Target::Offer(_))));
        assert!(!secure.press_enter);
        assert_eq!(secure.overlay, OverlayDismissal::Immediate);
    }

    #[test]
    fn a_space_follows_a_sentence_end() {
        assert_eq!(text_to_write("Done."), "Done. ");
        assert_eq!(text_to_write("Really?"), "Really? ");
        assert_eq!(text_to_write("hello"), "hello");
        assert_eq!(text_to_write("hello "), "hello ");
    }
}
