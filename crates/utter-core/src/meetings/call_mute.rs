//! Whether you are muted in the call app, read from the label on its mute control, and tracked
//! through the call so your side is silenced while muted.

/// Your microphone in the call's app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallMic {
    Muted,
    Open,
}

/// Controls whose words say the microphone is muted: pressing them unmutes it.
const SAYS_MUTED: [&str; 9] = [
    "unmute",
    "unmute mic",
    "unmute microphone",
    "unmute audio",
    "unmute my audio",
    "unmute myself",
    "turn on microphone",
    "turn on mic",
    "turn on your microphone",
];

/// Controls whose words say the microphone is on: pressing them mutes it.
const SAYS_OPEN: [&str; 9] = [
    "mute",
    "mute mic",
    "mute microphone",
    "mute audio",
    "mute my audio",
    "mute myself",
    "turn off microphone",
    "turn off mic",
    "turn off your microphone",
];

/// Labels that state whether mute is on rather than name what pressing does: WhatsApp's mute
/// button reads "Mute on" while you are muted.
const MUTE_STATES: [(&str, CallMic); 2] =
    [("mute on", CallMic::Muted), ("mute off", CallMic::Open)];

/// Switches named for the microphone itself: on means it is on.
const MIC_SWITCHES: [&str; 2] = ["mic", "microphone"];

/// A control's label normalized for matching: lower-cased, without bracketed shortcuts, trailing
/// punctuation or invisible direction marks. "Mute mic (⌘+Shift+M)" becomes "mute mic".
pub fn words(label: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    for c in label.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2069}'
            | '\u{feff}' => {}
            _ if depth == 0 => out.extend(c.to_lowercase()),
            _ => {}
        }
    }
    out.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(['.', ':', ','])
        .to_owned()
}

/// What a control labelled `label` says about your microphone; `on` is its state when it is a
/// switch. `None` for any other control, including one that mutes someone else.
pub fn from_control(label: &str, on: Option<bool>) -> Option<CallMic> {
    let words = words(label);
    let words = words.as_str();
    if let Some(&(_, mic)) = MUTE_STATES.iter().find(|(state, _)| *state == words) {
        return Some(mic);
    }
    if MIC_SWITCHES.contains(&words) {
        return on.map(|on| if on { CallMic::Open } else { CallMic::Muted });
    }
    if SAYS_OPEN.contains(&words) {
        // A "Mute" switch that is on is muted.
        return Some(match on {
            Some(true) => CallMic::Muted,
            _ => CallMic::Open,
        });
    }
    SAYS_MUTED.contains(&words).then_some(CallMic::Muted)
}

/// The reading all the call's controls agree on; `None` when there is none or they disagree.
pub fn agreed(readings: impl IntoIterator<Item = CallMic>) -> Option<CallMic> {
    let mut found = None;
    for reading in readings {
        match found {
            None => found = Some(reading),
            Some(earlier) if earlier != reading => return None,
            Some(_) => {}
        }
    }
    found
}

/// The controls to follow among those found, each with whether it is a menu item. A menu item
/// may keep the same words whether or not you are muted (WhatsApp's "Mute" and "Mute microphone"
/// do), so when the call's window has its own mute control, its menu items are left out.
pub fn preferred<T>(found: Vec<(T, CallMic, bool)>) -> Vec<(T, CallMic)> {
    let window = found.iter().any(|(_, _, menu)| !menu);
    found
        .into_iter()
        .filter(|(_, _, menu)| !(window && *menu))
        .map(|(control, mic, _)| (control, mic))
        .collect()
}

/// Seconds the mute control may go unread before its last reading stops counting.
pub const UNREAD_GIVE_UP: f64 = 3.0;
/// Seconds with no mute control read before the meeting warns.
pub const UNREAD_WARN: f64 = 5.0;

/// A change to the hold for a muted microphone: from or until a host time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MuteChange {
    Muted { from: f64 },
    Unmuted { at: f64 },
}

/// Tracks your microphone in the call app across readings. Each reading spans from when it was
/// asked for to when it came back, and the muted stretch is as wide as the readings allow: from
/// the start of the last reading that found it open (or from when the control went unread) to
/// the end of the first reading that finds it open again.
#[derive(Debug, Clone, PartialEq)]
pub struct MuteFollow {
    muted: bool,
    last_open: Option<f64>,
    /// When the control went unread, or following began with none read yet.
    unread_since: Option<f64>,
}

impl MuteFollow {
    /// Starts tracking at `since`, with nothing read yet.
    pub fn new(since: f64) -> Self {
        Self {
            muted: false,
            last_open: None,
            unread_since: Some(since),
        }
    }

    /// Takes a reading asked for at `asked` that came back at `answered`; returns the change to
    /// the muted stretch, if any.
    pub fn observe(
        &mut self,
        reading: Option<CallMic>,
        asked: f64,
        answered: f64,
    ) -> Option<MuteChange> {
        match reading {
            Some(CallMic::Muted) => {
                let since = self.last_open.or(self.unread_since).unwrap_or(asked);
                self.unread_since = None;
                if self.muted {
                    return None;
                }
                self.muted = true;
                Some(MuteChange::Muted {
                    from: since.min(asked),
                })
            }
            Some(CallMic::Open) => {
                self.unread_since = None;
                self.last_open = Some(asked);
                if !self.muted {
                    return None;
                }
                self.muted = false;
                Some(MuteChange::Unmuted { at: answered })
            }
            None => {
                let since = *self.unread_since.get_or_insert(asked);
                self.last_open = None;
                if self.muted && answered - since >= UNREAD_GIVE_UP {
                    self.muted = false;
                    return Some(MuteChange::Unmuted { at: answered });
                }
                None
            }
        }
    }

    /// Whether the mute control has gone unread long enough at `now` to warn that it cannot be
    /// followed.
    pub fn unreadable(&self, now: f64) -> bool {
        self.unread_since
            .is_some_and(|since| now - since >= UNREAD_WARN)
    }

    pub fn muted(&self) -> bool {
        self.muted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_call_apps_own_words_are_read() {
        let cases = [
            ("Mute mic (⌘+Shift+M)", None, Some(CallMic::Open)),
            ("Unmute mic (⌘+Shift+M)", None, Some(CallMic::Muted)),
            ("Turn off microphone (⌘ + d)", None, Some(CallMic::Open)),
            ("Turn on microphone (⌘ + d)", None, Some(CallMic::Muted)),
            ("Mute audio", None, Some(CallMic::Open)),
            ("Unmute Audio", None, Some(CallMic::Muted)),
            ("Unmute.", None, Some(CallMic::Muted)),
            ("\u{200e}Mute Microphone", None, Some(CallMic::Open)),
            ("Mic", Some(true), Some(CallMic::Open)),
            ("Microphone", Some(false), Some(CallMic::Muted)),
            ("Mute", Some(true), Some(CallMic::Muted)),
            ("Mute", Some(false), Some(CallMic::Open)),
            // WhatsApp's mute button states its state.
            ("Mute on", None, Some(CallMic::Muted)),
            ("Mute off", None, Some(CallMic::Open)),
            ("Mute on", Some(true), Some(CallMic::Muted)),
            ("Mic", None, None),
            ("Mute all", None, None),
            ("Mute notifications", None, None),
            ("Ask to unmute", None, None),
            ("Mute Tarun", None, None),
            ("Camera", Some(true), None),
        ];
        for (label, on, expected) in cases {
            assert_eq!(from_control(label, on), expected, "{label} {on:?}");
        }
    }

    #[test]
    fn the_windows_control_is_followed_over_the_menus() {
        // WhatsApp muted: its menu still says "Mute", its button "Mute on".
        let found = vec![
            ("menu mute", CallMic::Open, true),
            ("menu mute microphone", CallMic::Open, true),
            ("button mute on", CallMic::Muted, false),
        ];
        assert_eq!(preferred(found), vec![("button mute on", CallMic::Muted)]);
        // With no control in the window, the menu items are followed.
        let found = vec![("menu unmute", CallMic::Muted, true)];
        assert_eq!(preferred(found), vec![("menu unmute", CallMic::Muted)]);
        assert_eq!(preferred::<&str>(Vec::new()), Vec::new());
    }

    #[test]
    fn controls_that_disagree_say_nothing() {
        assert_eq!(agreed([]), None);
        assert_eq!(agreed([CallMic::Open, CallMic::Open]), Some(CallMic::Open));
        assert_eq!(agreed([CallMic::Open, CallMic::Muted]), None);
    }

    #[test]
    fn the_hold_is_as_wide_as_the_readings_allow() {
        let mut follow = MuteFollow::new(0.0);
        assert_eq!(follow.observe(Some(CallMic::Open), 1.0, 1.1), None);
        assert_eq!(follow.observe(Some(CallMic::Open), 1.25, 1.3), None);
        // Muted somewhere after 1.25: held from there.
        assert_eq!(
            follow.observe(Some(CallMic::Muted), 1.5, 1.6),
            Some(MuteChange::Muted { from: 1.25 })
        );
        assert_eq!(follow.observe(Some(CallMic::Muted), 1.75, 1.8), None);
        // Unmuted somewhere before 2.1: held to there.
        assert_eq!(
            follow.observe(Some(CallMic::Open), 2.0, 2.1),
            Some(MuteChange::Unmuted { at: 2.1 })
        );
    }

    #[test]
    fn a_control_that_goes_unread_keeps_what_it_said_for_a_while() {
        let mut follow = MuteFollow::new(0.0);
        follow.observe(Some(CallMic::Muted), 0.0, 0.1);
        assert_eq!(follow.observe(None, 1.0, 1.1), None);
        assert!(follow.muted());
        assert_eq!(
            follow.observe(None, 4.0, 4.1),
            Some(MuteChange::Unmuted { at: 4.1 })
        );
        assert!(!follow.unreadable(5.9));
        assert!(follow.unreadable(6.0));
        // Read again, muted, it holds from when it went unread: nothing read on came between.
        assert_eq!(
            follow.observe(Some(CallMic::Muted), 7.0, 7.1),
            Some(MuteChange::Muted { from: 1.0 })
        );
        assert!(!follow.unreadable(8.0));
    }

    #[test]
    fn muted_at_the_first_reading_holds_from_the_start() {
        let mut follow = MuteFollow::new(10.0);
        assert_eq!(
            follow.observe(Some(CallMic::Muted), 11.5, 11.6),
            Some(MuteChange::Muted { from: 10.0 })
        );
    }

    #[test]
    fn a_call_with_no_mute_control_found_warns() {
        let follow = MuteFollow::new(10.0);
        assert!(!follow.unreadable(14.0));
        assert!(follow.unreadable(15.0));
    }
}
