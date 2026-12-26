//! Named counts kept across launches: what the app saw, for the Debug page.

use std::collections::BTreeMap;

/// Every count, by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    pub by_key: BTreeMap<String, i64>,
}

impl Counts {
    /// Adds `amount` to `key`'s count.
    pub fn record(&mut self, key: &str, amount: i64) {
        *self.by_key.entry(key.to_owned()).or_default() += amount;
    }

    /// `key`'s count; 0 when it was never recorded.
    pub fn get(&self, key: &str) -> i64 {
        self.by_key.get(key).copied().unwrap_or(0)
    }

    /// Nothing recorded.
    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }

    /// Every key with its count, largest first, ties by name.
    pub fn sorted(&self) -> Vec<(&str, i64)> {
        let mut list: Vec<(&str, i64)> =
            self.by_key.iter().map(|(k, &v)| (k.as_str(), v)).collect();
        list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_key_counts_zero() {
        let mut counts = Counts::default();
        counts.record("outcome.landed", 4);
        counts.record("target.appChanged", 1);
        assert_eq!(counts.get("outcome.landed"), 4);
        assert_eq!(counts.get("missing"), 0);
        assert!(!counts.is_empty());
    }
}
