//! Utter's version as every part of it says it, worked out from git by `build.rs`.

/// `0.2.<commits in the build's history>`; the bundle's version too (`make app`).
pub const VERSION: &str = env!("UTTER_VERSION");

/// The commit it was built from, short.
pub const COMMIT: &str = env!("UTTER_COMMIT");

/// The version with its commit, as people read it: `0.2.722 (2627d19)`.
pub const LINE: &str = concat!(env!("UTTER_VERSION"), " (", env!("UTTER_COMMIT"), ")");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_names_the_version_and_its_commit() {
        assert!(VERSION.starts_with("0.2."));
        assert!(VERSION["0.2.".len()..].parse::<u32>().is_ok_and(|n| n > 0));
        assert_eq!(COMMIT.len(), 7);
        assert_eq!(LINE, format!("{VERSION} ({COMMIT})"));
    }
}
