//! How much of a dictation the person changed afterwards, as token counts. The correction watch
//! aligns the delivered text with the field's later text and History stores the result.

/// Token counts from aligning what was delivered with what the field held later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EditVector {
    /// Delivered tokens left as they were.
    pub matched: i64,
    /// Delivered tokens replaced by other words.
    pub substituted: i64,
    /// Delivered tokens removed.
    pub deleted: i64,
    /// Tokens typed in that were not dictated.
    pub inserted: i64,
}

impl EditVector {
    /// Tokens that were delivered, whatever became of them.
    pub fn delivered_tokens(self) -> i64 {
        self.matched + self.substituted + self.deleted
    }

    /// Changed tokens per delivered token, 0 for an untouched dictation; above 1 when more was
    /// typed than dictated.
    pub fn edited_fraction(self) -> f64 {
        let delivered = self.delivered_tokens();
        if delivered == 0 {
            return 0.0;
        }
        (self.substituted + self.deleted + self.inserted) as f64 / delivered as f64
    }

    /// Whether the delivered text was left exactly as it was.
    pub fn is_untouched(self) -> bool {
        self.substituted == 0 && self.deleted == 0 && self.inserted == 0
    }

    /// The stored form: `m12 s2 d0 i1`.
    pub fn serialized(self) -> String {
        format!(
            "m{} s{} d{} i{}",
            self.matched, self.substituted, self.deleted, self.inserted
        )
    }

    /// The stored form read back; `None` unless all four counts are there and not negative.
    pub fn parse(serialized: &str) -> Option<Self> {
        let (mut m, mut s, mut d, mut i) = (None, None, None, None);
        for part in serialized.split(' ').filter(|p| !p.is_empty()) {
            let mut chars = part.chars();
            let label = chars.next()?;
            let value: i64 = chars.as_str().parse().ok().filter(|v| *v >= 0)?;
            match label {
                'm' => m = Some(value),
                's' => s = Some(value),
                'd' => d = Some(value),
                'i' => i = Some(value),
                _ => {}
            }
        }
        Some(Self {
            matched: m?,
            substituted: s?,
            deleted: d?,
            inserted: i?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Any count up to `i64::MAX` reads, and so do `+1` and `-0`.
    #[test]
    fn counts_read_as_any_non_negative_integer() {
        let vector = EditVector::parse("m5000000000 s+1 d-0 i0");
        assert_eq!(
            vector.map(|v| (v.matched, v.substituted, v.deleted)),
            Some((5_000_000_000, 1, 0))
        );
        assert_eq!(EditVector::parse("m1 s2 d-1 i0"), None);
        assert_eq!(EditVector::parse("m1 s2 d1 i0 x-3"), None);
    }
}
