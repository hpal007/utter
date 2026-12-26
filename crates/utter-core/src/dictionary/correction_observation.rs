//! Why each watch for a correction ended, counted per reason and per app, and which apps are no
//! longer worth watching.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How a watch ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EndReason {
    /// A correction was seen and counted. The only successful outcome.
    Learned,
    /// The app shows no editable text to read again. Terminals, mostly.
    TargetExposesNoText,
    /// A password field. Never read, never watched.
    SecureField,
    /// The person moved to another app or field before the window elapsed.
    MovedAway,
    /// A newer dictation took over.
    SupersededByDictation,
    /// The window elapsed with the text present and unedited.
    NoCorrectionInWindow,
    /// Reading the text around the cursor is switched off.
    Disabled,
    /// The words were sent as they stood: a Return and then an empty field, or Utter's own
    /// Return.
    Sent,
    /// The field emptied after the dictation was seen, with no Return: a button sent it, or it
    /// was cleared.
    FieldEmptied,
}

impl EndReason {
    /// The name stored in `correction-observations.json`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Learned => "learned",
            Self::TargetExposesNoText => "targetExposesNoText",
            Self::SecureField => "secureField",
            Self::MovedAway => "movedAway",
            Self::SupersededByDictation => "supersededByDictation",
            Self::NoCorrectionInWindow => "noCorrectionInWindow",
            Self::Disabled => "disabled",
            Self::Sent => "sent",
            Self::FieldEmptied => "fieldEmptied",
        }
    }

    /// The reason a stored name stands for.
    pub fn from_name(name: &str) -> Option<Self> {
        [
            Self::Learned,
            Self::TargetExposesNoText,
            Self::SecureField,
            Self::MovedAway,
            Self::SupersededByDictation,
            Self::NoCorrectionInWindow,
            Self::Disabled,
            Self::Sent,
            Self::FieldEmptied,
        ]
        .into_iter()
        .find(|reason| reason.as_str() == name)
    }
}

/// Fewest watches in an app before it may be given up on.
pub const MINIMUM_OBSERVATIONS_BEFORE_GIVE_UP: i64 = 5;
/// The share of an app's watches that found nothing to read at which it is given up on.
pub const NO_TEXT_RATE_TO_GIVE_UP: f64 = 0.8;

/// Counts per reason, and per reason per app.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tally {
    pub by_reason: BTreeMap<String, i64>,
    pub by_app_and_reason: BTreeMap<String, BTreeMap<String, i64>>,
}

impl Tally {
    /// Counts one watch that ended for `reason`, also under `app` when it is known.
    pub fn record(&mut self, reason: EndReason, app: Option<&str>) {
        *self
            .by_reason
            .entry(reason.as_str().to_owned())
            .or_default() += 1;
        if let Some(app) = app.filter(|a| !a.is_empty()) {
            *self
                .by_app_and_reason
                .entry(app.to_owned())
                .or_default()
                .entry(reason.as_str().to_owned())
                .or_default() += 1;
        }
    }

    /// The share of watches in `app` that found nothing to read; `None` for an app never watched.
    pub fn no_text_rate(&self, app: &str) -> Option<f64> {
        let counts = self.by_app_and_reason.get(app)?;
        let total: i64 = counts.values().sum();
        if total <= 0 {
            return None;
        }
        let none = counts
            .get(EndReason::TargetExposesNoText.as_str())
            .copied()
            .unwrap_or(0);
        Some(none as f64 / total as f64)
    }

    /// False once this app has enough watches and too many found nothing to read.
    pub fn is_worth_watching(&self, app: Option<&str>) -> bool {
        let Some(app) = app else {
            return true;
        };
        let Some(counts) = self.by_app_and_reason.get(app) else {
            return true;
        };
        if counts.values().sum::<i64>() < MINIMUM_OBSERVATIONS_BEFORE_GIVE_UP {
            return true;
        }
        self.no_text_rate(app).unwrap_or(0.0) < NO_TEXT_RATE_TO_GIVE_UP
    }
}
