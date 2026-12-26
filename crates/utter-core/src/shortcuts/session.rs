//! The OS-independent shortcut session: what a shortcut event does to the recording, plus the
//! double tap, the start delay and the recording limit. Times are seconds on one caller-chosen
//! clock.

use super::matcher::ShortcutEvent;

/// How a recording was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Recording while the key is held.
    Hold,
    /// Recording until the shortcut is pressed again, or Escape.
    Toggle,
}

/// What [`SessionController::handle`] decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Start(Mode),
    Stop,
    SwitchedToToggle,
}

/// A key pressed this soon after a hold on a bare modifier began makes it a system chord
/// (Fn+E, ⌘Tab): the fresh take is discarded.
pub const CHORD_WINDOW: f64 = 0.3;

/// Whether a key at `key_pressed_at` makes the hold that began at `hold_started_at` a chord.
pub fn is_system_chord(hold_started_at: f64, key_pressed_at: f64) -> bool {
    key_pressed_at - hold_started_at <= CHORD_WINDOW
}

/// Which mode is recording, whether a toggle's next press stops it, and whether a double tap
/// locked a hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionController {
    pub active_mode: Option<Mode>,
    /// The toggle shortcut has been released once, so its next press stops the recording.
    pub toggle_stop_armed: bool,
    /// Latched by a double tap of the hold shortcut; one more hold tap stops.
    pub hold_locked: bool,
}

impl SessionController {
    /// What `event` does; nothing starts while `is_transcribing`.
    pub fn handle(&mut self, event: &ShortcutEvent, is_transcribing: bool) -> Option<Action> {
        use ShortcutEvent::*;
        if matches!(event, KeyPressedDuringHold(_)) {
            return None;
        }
        let Some(mode) = self.active_mode else {
            if is_transcribing {
                return None;
            }
            return match event {
                ToggleActivated => {
                    self.active_mode = Some(Mode::Toggle);
                    self.toggle_stop_armed = false;
                    Some(Action::Start(Mode::Toggle))
                }
                HoldActivated => {
                    self.active_mode = Some(Mode::Hold);
                    self.toggle_stop_armed = false;
                    Some(Action::Start(Mode::Hold))
                }
                _ => None,
            };
        };
        match (mode, event) {
            (Mode::Hold, ToggleActivated) => {
                self.active_mode = Some(Mode::Toggle);
                self.toggle_stop_armed = false;
                Some(Action::SwitchedToToggle)
            }
            (Mode::Hold, HoldDeactivated) => {
                self.reset();
                Some(Action::Stop)
            }
            (Mode::Toggle, ToggleDeactivated) => {
                self.toggle_stop_armed = true;
                None
            }
            (Mode::Toggle, ToggleActivated) if self.toggle_stop_armed => {
                self.reset();
                Some(Action::Stop)
            }
            (Mode::Toggle, HoldActivated) if self.hold_locked => {
                self.reset();
                Some(Action::Stop)
            }
            _ => None,
        }
    }

    /// A double tap of the hold shortcut: recording goes on hands-free until one more tap.
    pub fn lock_from_hold(&mut self) {
        self.active_mode = Some(Mode::Toggle);
        self.toggle_stop_armed = false;
        self.hold_locked = true;
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Detects a double tap: two presses within `window` seconds lock the recording.
#[derive(Debug, Clone, PartialEq)]
pub struct DoubleTapDetector {
    pub window: f64,
    last_press: Option<f64>,
}

/// Whether a press was a single tap or the second of a double tap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tap {
    Single,
    Lock,
}

impl Default for DoubleTapDetector {
    fn default() -> Self {
        Self {
            window: 0.4,
            last_press: None,
        }
    }
}

impl DoubleTapDetector {
    /// Records a press at `press_at` and says whether it completes a double tap.
    pub fn register(&mut self, press_at: f64) -> Tap {
        if let Some(last) = self.last_press
            && press_at - last <= self.window
        {
            self.last_press = None;
            return Tap::Lock;
        }
        self.last_press = Some(press_at);
        Tap::Single
    }

    /// Forgets the last press, so the next one cannot complete a double tap.
    pub fn reset(&mut self) {
        self.last_press = None;
    }
}

/// A start held back for the start delay, so a release or a switch to toggle can change it
/// first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DelayedStart {
    waiting: Option<(Mode, f64)>,
}

impl DelayedStart {
    /// Returns `mode` at once when `delay` is zero, else waits `delay` seconds; replaces any
    /// start already waiting.
    pub fn schedule(&mut self, mode: Mode, delay: f64, now: f64) -> Option<Mode> {
        self.cancel();
        if delay <= 0.0 {
            return Some(mode);
        }
        self.waiting = Some((mode, now + delay));
        None
    }

    /// The mode the waiting start will use; `None` when nothing waits.
    pub fn mode(&self) -> Option<Mode> {
        self.waiting.map(|(mode, _)| mode)
    }

    /// When the waiting start is due.
    pub fn due_at(&self) -> Option<f64> {
        self.waiting.map(|(_, at)| at)
    }

    /// Takes the waiting mode once it is due.
    pub fn take_due(&mut self, now: f64) -> Option<Mode> {
        let (mode, at) = self.waiting?;
        if now < at {
            return None;
        }
        self.waiting = None;
        Some(mode)
    }

    /// Turns a waiting start into a toggle start.
    pub fn switch_to_toggle(&mut self) {
        if let Some((mode, _)) = self.waiting.as_mut() {
            *mode = Mode::Toggle;
        }
    }

    /// Drops the waiting start.
    pub fn cancel(&mut self) {
        self.waiting = None;
    }
}

/// The start delay's range and step, in milliseconds: 0 to 0.5 s by 0.025 s.
pub const START_DELAY_MAX_MS: u32 = 500;
pub const START_DELAY_STEP_MS: u32 = 25;

/// `ms` clamped to the range and rounded to the nearest step.
pub fn clamp_start_delay(ms: u32) -> u32 {
    let clamped = ms.min(START_DELAY_MAX_MS);
    (clamped + START_DELAY_STEP_MS / 2) / START_DELAY_STEP_MS * START_DELAY_STEP_MS
}

/// The recording limits offered, in minutes, and the default.
pub const RECORDING_LIMIT_CHOICES: [u32; 4] = [1, 2, 5, 10];
pub const RECORDING_LIMIT_DEFAULT: u32 = 5;

/// A stored limit, or the default when it is not one of the choices.
pub fn recording_limit_minutes(stored: u32) -> u32 {
    if RECORDING_LIMIT_CHOICES.contains(&stored) {
        stored
    } else {
        RECORDING_LIMIT_DEFAULT
    }
}

/// The seconds left (rounded up, never below zero) once 30 or fewer remain, for the overlay's
/// countdown; `None` before then.
pub fn remaining_seconds(limit_seconds: f64, elapsed: f64) -> Option<u32> {
    let remaining = (limit_seconds - elapsed).ceil();
    (remaining <= 30.0).then(|| remaining.max(0.0) as u32)
}

/// The countdown as the overlay shows it, e.g. "0:27".
pub fn countdown_text(seconds: u32) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    type Event = ShortcutEvent;

    #[test]
    fn hold_lifecycle() {
        let mut c = SessionController::default();
        assert_eq!(c.handle(&Event::HoldActivated, true), None);
        assert_eq!(
            c.handle(&Event::HoldActivated, false),
            Some(Action::Start(Mode::Hold))
        );
        assert_eq!(c.handle(&Event::HoldDeactivated, false), Some(Action::Stop));
        assert_eq!(c.active_mode, None);
    }

    #[test]
    fn toggle_lifecycle() {
        let mut c = SessionController::default();
        assert_eq!(
            c.handle(&Event::ToggleActivated, false),
            Some(Action::Start(Mode::Toggle))
        );
        assert_eq!(c.handle(&Event::ToggleActivated, false), None);
        assert_eq!(c.handle(&Event::ToggleDeactivated, false), None);
        assert!(c.toggle_stop_armed);
        assert_eq!(c.handle(&Event::ToggleActivated, false), Some(Action::Stop));
        assert_eq!(c.active_mode, None);
    }

    #[test]
    fn hold_to_toggle() {
        let mut c = SessionController::default();
        assert_eq!(
            c.handle(&Event::HoldActivated, false),
            Some(Action::Start(Mode::Hold))
        );
        assert_eq!(
            c.handle(&Event::ToggleActivated, false),
            Some(Action::SwitchedToToggle)
        );
        assert_eq!(c.handle(&Event::HoldDeactivated, false), None);
        assert_eq!(c.active_mode, Some(Mode::Toggle));
        c.reset();
        assert_eq!(c.active_mode, None);
        assert!(!c.toggle_stop_armed);
    }

    #[test]
    fn hold_lock() {
        let mut c = SessionController::default();
        c.lock_from_hold();
        assert_eq!(c.active_mode, Some(Mode::Toggle));
        assert!(c.hold_locked);
        assert_eq!(c.handle(&Event::HoldDeactivated, false), None);
        assert_eq!(c.handle(&Event::HoldActivated, false), Some(Action::Stop));
        assert_eq!(c.active_mode, None);
        assert!(!c.hold_locked);
    }

    #[test]
    fn keys_under_a_hold_leave_the_session_alone() {
        let mut c = SessionController::default();
        assert_eq!(
            c.handle(&Event::HoldActivated, false),
            Some(Action::Start(Mode::Hold))
        );
        assert_eq!(c.handle(&Event::KeyPressedDuringHold(14), false), None);
        assert_eq!(c.active_mode, Some(Mode::Hold));
    }

    #[test]
    fn chord_window() {
        assert_eq!(CHORD_WINDOW, 0.3);
        assert!(is_system_chord(10.0, 10.2));
        assert!(is_system_chord(10.0, 10.29));
        assert!(!is_system_chord(10.0, 10.35));
    }

    #[test]
    fn double_tap() {
        let mut d = DoubleTapDetector::default();
        assert_eq!(d.register(1.0), Tap::Single);
        assert_eq!(d.register(1.3), Tap::Lock);
        assert_eq!(d.register(1.5), Tap::Single);
        assert_eq!(d.register(2.0), Tap::Single);
        d.reset();
        assert_eq!(d.register(2.1), Tap::Single);
    }

    #[test]
    fn delayed_start() {
        let mut start = DelayedStart::default();
        assert_eq!(start.schedule(Mode::Hold, 0.0, 5.0), Some(Mode::Hold));
        assert_eq!(start.mode(), None);
        assert_eq!(start.schedule(Mode::Hold, 60.0, 5.0), None);
        assert_eq!(start.mode(), Some(Mode::Hold));
        start.switch_to_toggle();
        assert_eq!(start.mode(), Some(Mode::Toggle));
        assert_eq!(start.take_due(64.9), None);
        assert_eq!(start.take_due(65.0), Some(Mode::Toggle));
        assert_eq!(start.mode(), None);
        start.schedule(Mode::Hold, 1.0, 0.0);
        start.cancel();
        assert_eq!(start.mode(), None);
        start.switch_to_toggle();
        assert_eq!(start.mode(), None);
    }

    #[test]
    fn limits_and_countdown() {
        assert_eq!(recording_limit_minutes(0), 5);
        assert_eq!(recording_limit_minutes(10), 10);
        assert_eq!(recording_limit_minutes(3), 5);
        assert_eq!(remaining_seconds(300.0, 200.0), None);
        assert_eq!(remaining_seconds(300.0, 269.5), None);
        assert_eq!(remaining_seconds(300.0, 270.0), Some(30));
        assert_eq!(remaining_seconds(300.0, 272.4), Some(28));
        assert_eq!(remaining_seconds(300.0, 301.0), Some(0));
        assert_eq!(countdown_text(27), "0:27");
        assert_eq!(countdown_text(60), "1:00");
        assert_eq!(clamp_start_delay(0), 0);
        assert_eq!(clamp_start_delay(130), 125);
        assert_eq!(clamp_start_delay(900), 500);
    }
}
