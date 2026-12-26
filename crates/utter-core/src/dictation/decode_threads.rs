//! How many CPU threads the speech model uses for a dictation. The last read after key up waits
//! on them, so more is faster until the work spills onto efficiency cores.

/// The fewest threads used.
pub const FEWEST: u32 = 2;
/// The most threads used: past four the read gets no faster.
pub const MOST: u32 = 4;

/// Threads for a machine with `performance_cores` (`None` when the OS does not say) and
/// `logical` processors: every performance core but one, left for the rest of Utter, else half
/// the processors, clamped to [`FEWEST`]..=[`MOST`].
pub fn for_machine(performance_cores: Option<usize>, logical: usize) -> u32 {
    let wanted = match performance_cores {
        Some(cores) => cores.saturating_sub(1),
        None => logical / 2,
    };
    u32::try_from(wanted).unwrap_or(MOST).clamp(FEWEST, MOST)
}

#[cfg(test)]
mod tests {
    use super::for_machine;

    #[test]
    fn every_performance_core_but_one_and_four_at_most() {
        // M3 Pro, M1 to M3, M3 Max, a two-core computer.
        assert_eq!(for_machine(Some(5), 11), 4);
        assert_eq!(for_machine(Some(4), 8), 3);
        assert_eq!(for_machine(Some(12), 16), 4);
        assert_eq!(for_machine(Some(2), 2), 2);
        assert_eq!(for_machine(Some(0), 1), 2);
    }

    #[test]
    fn without_performance_cores_half_the_processors() {
        assert_eq!(for_machine(None, 8), 4);
        assert_eq!(for_machine(None, 6), 3);
        assert_eq!(for_machine(None, 1), 2);
        assert_eq!(for_machine(None, 64), 4);
    }
}
