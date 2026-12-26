//! How many times, and when last, each interrupting notice was shown, so a notice that keeps
//! firing becomes quieter.

use std::collections::BTreeMap;

/// Every notice that can interrupt; the names are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    NoTarget,
    CleanupOutcome,
    /// "Nothing heard" when nothing was said: a tap, or the key held in silence.
    NothingHeard,
}

impl Notice {
    /// The stored name.
    pub fn as_str(self) -> &'static str {
        match self {
            Notice::NoTarget => "noTarget",
            Notice::CleanupOutcome => "cleanupOutcome",
            Notice::NothingHeard => "nothingHeard",
        }
    }
}

/// One notice's showings: how many, and when last, in Unix seconds.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Record {
    pub times_shown: u32,
    pub last_shown: Option<f64>,
}

/// How well the person already knows a notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Familiarity {
    /// Never seen: say everything.
    First,
    /// Seen a few times: say it, shorter.
    Learning,
    /// Seen often enough to recognise at a glance.
    Familiar,
}

/// Every notice's record, by stored name.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ledger {
    pub records: BTreeMap<String, Record>,
}

impl Ledger {
    /// Seen this many times, a notice is familiar.
    pub const FAMILIAR_AFTER: u32 = 5;

    pub fn record(&self, notice: Notice) -> Record {
        self.records
            .get(notice.as_str())
            .copied()
            .unwrap_or_default()
    }

    pub fn record_shown(&mut self, notice: Notice, now: f64) {
        let mut entry = self.record(notice);
        entry.times_shown += 1;
        entry.last_shown = Some(now);
        self.records.insert(notice.as_str().to_owned(), entry);
    }

    pub fn familiarity(&self, notice: Notice) -> Familiarity {
        match self.record(notice).times_shown {
            0 => Familiarity::First,
            n if n < Self::FAMILIAR_AFTER => Familiarity::Learning,
            _ => Familiarity::Familiar,
        }
    }

    /// Whether `notice` may show at `now`: false inside its quiet period since it last showed.
    pub fn should_show(&self, notice: Notice, quiet_period: f64, now: f64) -> bool {
        if quiet_period <= 0.0 {
            return true;
        }
        match self.record(notice).last_shown {
            None => true,
            Some(last) => now - last >= quiet_period,
        }
    }

    /// The notice's familiarity if it may show, recording the showing; `None` if it may not.
    pub fn claim(&mut self, notice: Notice, quiet_period: f64, now: f64) -> Option<Familiarity> {
        if !self.should_show(notice, quiet_period, now) {
            return None;
        }
        let familiarity = self.familiarity(notice);
        self.record_shown(notice, now);
        Some(familiarity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: f64 = 1_788_000_000.0;

    #[test]
    fn a_record_keeps_count_and_time() {
        let mut ledger = Ledger::default();
        assert_eq!(ledger.record(Notice::NoTarget).times_shown, 0);
        assert_eq!(ledger.record(Notice::NoTarget).last_shown, None);
        ledger.record_shown(Notice::NoTarget, START);
        assert_eq!(ledger.record(Notice::NoTarget).times_shown, 1);
        assert_eq!(ledger.record(Notice::NoTarget).last_shown, Some(START));
    }

    #[test]
    fn familiarity_grows_with_sightings() {
        let mut ledger = Ledger::default();
        assert_eq!(ledger.familiarity(Notice::NoTarget), Familiarity::First);
        ledger.record_shown(Notice::NoTarget, START);
        assert_eq!(ledger.familiarity(Notice::NoTarget), Familiarity::Learning);
        for _ in 1..Ledger::FAMILIAR_AFTER {
            ledger.record_shown(Notice::NoTarget, START);
        }
        assert_eq!(ledger.familiarity(Notice::NoTarget), Familiarity::Familiar);
    }

    #[test]
    fn the_quiet_period_is_per_notice() {
        let mut ledger = Ledger::default();
        assert!(ledger.should_show(Notice::CleanupOutcome, 60.0, START));
        ledger.record_shown(Notice::CleanupOutcome, START);
        assert!(!ledger.should_show(Notice::CleanupOutcome, 60.0, START + 30.0));
        assert!(ledger.should_show(Notice::CleanupOutcome, 60.0, START + 60.0));
        assert!(ledger.should_show(Notice::CleanupOutcome, 0.0, START));
        assert!(ledger.should_show(Notice::NoTarget, 60.0, START + 1.0));
        assert_eq!(
            ledger.claim(Notice::CleanupOutcome, 60.0, START + 1.0),
            None
        );
        assert_eq!(
            ledger.claim(Notice::CleanupOutcome, 60.0, START + 61.0),
            Some(Familiarity::Learning)
        );
    }
}
