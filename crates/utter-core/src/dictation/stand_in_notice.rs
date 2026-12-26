//! When to tell the person that the built-in microphone stood in for a chosen one that is not
//! connected: at the first such take, and again only after a take has opened the chosen one, or
//! another one is chosen.

/// What has been said about a chosen microphone being away.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StandInNotice {
    /// The chosen microphone it was said for, not opened by a take since.
    said_for: Option<String>,
}

impl StandInNotice {
    pub fn new() -> Self {
        Self::default()
    }

    /// A take opened the microphone the setting names: the next take without it says so again.
    pub fn opened(&mut self) {
        self.said_for = None;
    }

    /// Whether a take on the built-in microphone, for `chosen` not connected, says so now; true
    /// once, which counts as said.
    pub fn claim(&mut self, chosen: &str) -> bool {
        if self.said_for.as_deref() == Some(chosen) {
            return false;
        }
        self.said_for = Some(chosen.to_owned());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn said_once_until_the_chosen_microphone_is_back() {
        let mut notice = StandInNotice::new();
        // The AirPods are taken by an iPhone call: the first take says so, the next ones do not.
        assert!(notice.claim("coreaudio:airpods"));
        assert!(!notice.claim("coreaudio:airpods"));
        assert!(!notice.claim("coreaudio:airpods"));
        // A take opens them again, then they go again: said again.
        notice.opened();
        assert!(notice.claim("coreaudio:airpods"));
        // Another microphone chosen and away is said for it.
        assert!(notice.claim("coreaudio:usb"));
        assert!(!notice.claim("coreaudio:usb"));
    }
}
