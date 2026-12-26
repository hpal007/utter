//! What Utter reads about this computer: its performance cores, which size the dictation
//! threads.

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
use macos as os;

/// Not read elsewhere: Windows says which cores are efficient only per core
/// (`GetLogicalProcessorInformationEx`), so dictation takes half the processors.
#[cfg(not(target_os = "macos"))]
mod os {
    pub(super) fn performance_cores() -> Option<usize> {
        None
    }
}

/// The cores that run at full speed: the performance cores of a chip that also has efficiency
/// cores, else every physical core; `None` when the OS does not say.
pub fn performance_cores() -> Option<usize> {
    os::performance_cores().filter(|cores| *cores > 0)
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg(target_os = "macos")]
    fn a_mac_says_its_performance_cores() {
        let cores = super::performance_cores();
        let logical = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        assert!(
            cores.is_some_and(|c| c <= logical),
            "{cores:?} of {logical}"
        );
    }
}
