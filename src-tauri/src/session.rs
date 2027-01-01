//! Turns shortcut events into dictation actions: start, stop, discard, go hands-free. Wraps the
//! core session controller with the double tap, the system-chord check, the start delay and the
//! hold watchdog. It only decides; the dictation thread carries the actions out.

use std::time::{Duration, Instant};
use utter_core::shortcuts::matcher::ShortcutEvent;
use utter_core::shortcuts::session::{
    Action, DelayedStart, DoubleTapDetector, Mode, SessionController, Tap, is_system_chord,
};

/// The recording in progress, as the session sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveRecording {
    pub mode: Mode,
}

/// What the dictation thread should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DictationAction {
    /// Start recording; `locked` when a double tap keeps it going hands-free.
    Start { mode: Mode, locked: bool },
    /// Stop recording and deliver what was said.
    Stop,
    /// Throw the recording away: Escape on a toggle recording, or a system chord.
    Discard,
    /// Keep the running recording going hands-free.
    ToToggle { locked: bool },
    /// The hardware says the held modifier is up: end the hold as its release would have.
    Release(u16),
}

/// The hold watchdog: checks once a second that the held modifier is really down, so a lost
/// key-up event cannot leave a hold recording forever.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Watchdog {
    code: u16,
    next: Instant,
    misses: u32,
}

/// How often the watchdog checks, and how many checks in a row with the key up end the hold.
const WATCHDOG_EVERY: Duration = Duration::from_secs(1);
const WATCHDOG_MISSES: u32 = 2;

/// Shortcut state kept across key events.
#[derive(Debug)]
pub struct ShortcutSession {
    controller: SessionController,
    double_tap: DoubleTapDetector,
    delayed_start: DelayedStart,
    hold_started_at: Option<Instant>,
    watchdog: Option<Watchdog>,
    /// A start pressed while the last recording was still finishing; it runs once that is done.
    queued_start: Option<DictationAction>,
    /// When the toggle chord last went down. The matcher also reports a hold activation for
    /// that same key event, which must not count as a press of its own.
    toggle_pressed_at: Option<Instant>,
    /// When a hold released inside the double-tap window stops, unless a second tap locks it
    /// first. It keeps recording meanwhile, so a lock continues the same recording.
    held_take_stop_at: Option<Instant>,
    epoch: Instant,
}

/// What the session needs to know besides the event itself.
#[derive(Debug, Clone, Copy)]
pub struct SessionInputs {
    /// The recording running, if any.
    pub running: Option<ActiveRecording>,
    /// A stopped recording is still being finished.
    pub busy: bool,
    /// The hold binding's modifier key, when it is a bare modifier the watchdog can check.
    pub hold_modifier: Option<u16>,
    /// How long a press must last before recording starts.
    pub start_delay: Duration,
}

impl Default for ShortcutSession {
    fn default() -> Self {
        Self::new(Instant::now())
    }
}

impl ShortcutSession {
    /// A session whose internal seconds count from `epoch`.
    pub fn new(epoch: Instant) -> Self {
        Self {
            controller: SessionController::default(),
            double_tap: DoubleTapDetector::default(),
            delayed_start: DelayedStart::default(),
            hold_started_at: None,
            watchdog: None,
            queued_start: None,
            toggle_pressed_at: None,
            held_take_stop_at: None,
            epoch,
        }
    }

    /// `at` as seconds since the epoch, the clock the core session logic uses.
    fn seconds(&self, at: Instant) -> f64 {
        at.saturating_duration_since(self.epoch).as_secs_f64()
    }

    /// Whether Escape would cancel something now.
    pub fn escape_cancels(&self, running: Option<ActiveRecording>) -> bool {
        self.delayed_start.mode() == Some(Mode::Toggle)
            || running.is_some_and(|r| r.mode == Mode::Toggle)
    }

    /// When [`Self::tick`] next has something to do.
    pub fn next_deadline(&self) -> Option<Instant> {
        let due = self
            .delayed_start
            .due_at()
            .map(|at| self.epoch + Duration::from_secs_f64(at));
        [due, self.watchdog.map(|w| w.next), self.held_take_stop_at]
            .into_iter()
            .flatten()
            .min()
    }

    /// Runs what is due at `now`: a held take's stop, a delayed start, and the watchdog's check
    /// (`is_down` reads a key's hardware state; `None` when it cannot tell).
    pub fn tick(
        &mut self,
        now: Instant,
        is_down: impl Fn(u16) -> Option<bool>,
    ) -> Vec<DictationAction> {
        let mut steps = Vec::new();
        if self.held_take_stop_at.is_some_and(|at| now >= at) {
            self.held_take_stop_at = None;
            steps.push(DictationAction::Stop);
        }
        if let Some(mode) = self.delayed_start.take_due(self.seconds(now)) {
            steps.push(DictationAction::Start {
                mode,
                locked: self.controller.hold_locked,
            });
        }
        if let Some(watchdog) = self.watchdog.as_mut()
            && now >= watchdog.next
        {
            watchdog.next = now + WATCHDOG_EVERY;
            if is_down(watchdog.code) == Some(false) {
                watchdog.misses += 1;
                if watchdog.misses >= WATCHDOG_MISSES {
                    let code = watchdog.code;
                    self.watchdog = None;
                    tracing::info!("hold ended by the watchdog: the key has been up for 2 s");
                    steps.push(DictationAction::Release(code));
                }
            } else {
                watchdog.misses = 0;
            }
        }
        steps
    }

    /// The recording stopped, however it stopped: the next press starts afresh.
    pub fn stopped(&mut self) {
        self.controller.reset();
        self.cancel_delayed_start();
        self.watchdog = None;
        self.hold_started_at = None;
        self.held_take_stop_at = None;
    }

    /// Stops a held take now, ahead of an event that is not the second tap. Returns the actions
    /// so far and the inputs as they will be once the stop is carried out.
    fn release_held(&mut self, inputs: &SessionInputs) -> (Vec<DictationAction>, SessionInputs) {
        if self.held_take_stop_at.take().is_none() {
            return (Vec::new(), *inputs);
        }
        let after = SessionInputs {
            running: None,
            busy: true,
            ..*inputs
        };
        (vec![DictationAction::Stop], after)
    }

    /// Takes the start pressed while the last recording was finishing, now that it is done.
    pub fn take_queued(&mut self) -> Option<DictationAction> {
        self.queued_start.take()
    }

    /// Escape: discards a toggle recording or its delayed start.
    pub fn escape(&mut self, running: Option<ActiveRecording>) -> Vec<DictationAction> {
        if self.delayed_start.mode() == Some(Mode::Toggle) {
            self.cancel_delayed_start();
            self.controller.reset();
            return Vec::new();
        }
        if running.is_some_and(|r| r.mode == Mode::Toggle) {
            self.controller.reset();
            return vec![DictationAction::Discard];
        }
        Vec::new()
    }

    fn cancel_delayed_start(&mut self) {
        self.delayed_start.cancel();
    }

    /// The actions for `event`, which arrived `at`.
    pub fn event(
        &mut self,
        event: &ShortcutEvent,
        at: Instant,
        inputs: &SessionInputs,
    ) -> Vec<DictationAction> {
        use ShortcutEvent::*;
        let (mut steps, inputs) = if *event == HoldActivated {
            (Vec::new(), *inputs)
        } else {
            self.release_held(inputs)
        };
        steps.extend(self.decide(event, at, &inputs));
        steps
    }

    /// The actions for `event` once any held take has been stopped (unless this is the second
    /// tap).
    fn decide(
        &mut self,
        event: &ShortcutEvent,
        at: Instant,
        inputs: &SessionInputs,
    ) -> Vec<DictationAction> {
        use ShortcutEvent::*;
        let hold_began = self.hold_started_at;
        if *event == ToggleActivated {
            self.toggle_pressed_at = Some(at);
        }
        if *event == HoldActivated && self.toggle_pressed_at == Some(at) {
            return Vec::new();
        }
        match event {
            HoldActivated => {
                self.hold_started_at = Some(at);
                self.watchdog = inputs.hold_modifier.map(|code| Watchdog {
                    code,
                    next: at + WATCHDOG_EVERY,
                    misses: 0,
                });
            }
            HoldDeactivated | ToggleActivated | ToggleDeactivated => {
                self.hold_started_at = None;
                self.watchdog = None;
            }
            // The note pop-up's key goes to the pop-up, never to dictation.
            NoteActivated | NoteDeactivated => return Vec::new(),
            KeyPressedDuringHold(_) => {
                // On a locked recording, the press was for that key and not a tap to stop.
                self.controller.handle(event, false);
                // A key this soon after the hold began makes it a system chord (Fn+E, ⌘Tab): the
                // take is dropped, as the key has gone to the system.
                let Some(started) = self.hold_started_at else {
                    return Vec::new();
                };
                if !is_system_chord(self.seconds(started), self.seconds(at)) {
                    return Vec::new();
                }
                // A chord drops only a hold take (running, delayed or queued); a toggle recording
                // is left alone.
                let queued_hold = matches!(
                    self.queued_start,
                    Some(DictationAction::Start {
                        mode: Mode::Hold,
                        ..
                    })
                );
                let hold_take = self.delayed_start.mode() == Some(Mode::Hold)
                    || queued_hold
                    || inputs.running.is_some_and(|r| r.mode == Mode::Hold);
                if !hold_take {
                    return Vec::new();
                }
                self.hold_started_at = None;
                self.watchdog = None;
                // A chord's press is not half of a double tap.
                self.double_tap.reset();
                self.cancel_delayed_start();
                self.queued_start = None;
                self.controller.reset();
                return if inputs.running.is_some() {
                    vec![DictationAction::Discard]
                } else {
                    Vec::new()
                };
            }
        }
        if *event == HoldActivated {
            if self.double_tap.register(self.seconds(at)) == Tap::Lock {
                return self.lock(inputs);
            }
            let (mut steps, inputs) = self.release_held(inputs);
            steps.extend(self.after_tap(event, at, hold_began, &inputs));
            return steps;
        }
        let was_locked = self.controller.hold_locked;
        let steps = self.after_tap(event, at, hold_began, inputs);
        if was_locked && steps.contains(&DictationAction::Stop) {
            // The tap that stops a dictation is not half of a double tap, so tapping twice to
            // stop does not lock a new one.
            self.double_tap.reset();
        }
        steps
    }

    /// The actions for `event` once it is known not to be a locking second tap.
    fn after_tap(
        &mut self,
        event: &ShortcutEvent,
        at: Instant,
        hold_began: Option<Instant>,
        inputs: &SessionInputs,
    ) -> Vec<DictationAction> {
        let Some(action) = self.controller.handle(event, false) else {
            return Vec::new();
        };
        match action {
            Action::Start(mode) => self.start(mode, at, inputs),
            Action::Stop => {
                if self.queued_start.take().is_some() && inputs.running.is_none() {
                    tracing::info!("released before the queued start");
                    self.controller.reset();
                    return Vec::new();
                }
                if self.delayed_start.mode().is_some() {
                    self.cancel_delayed_start();
                    self.controller.reset();
                    return Vec::new();
                }
                let window = Duration::from_secs_f64(self.double_tap.window);
                let short_hold =
                    hold_began.filter(|began| at.saturating_duration_since(*began) < window);
                match (inputs.running, short_hold) {
                    (Some(ActiveRecording { mode: Mode::Hold }), Some(began)) => {
                        // It may be the first of a double tap: keep recording until the
                        // window closes.
                        self.held_take_stop_at = Some(began + window);
                        Vec::new()
                    }
                    (Some(_), _) => vec![DictationAction::Stop],
                    (None, _) => {
                        self.controller.reset();
                        Vec::new()
                    }
                }
            }
            Action::SwitchedToToggle => {
                self.watchdog = None;
                if inputs.running.is_some() {
                    vec![DictationAction::ToToggle { locked: false }]
                } else {
                    if let Some(DictationAction::Start { mode, .. }) = self.queued_start.as_mut() {
                        *mode = Mode::Toggle;
                    }
                    self.delayed_start.switch_to_toggle();
                    Vec::new()
                }
            }
        }
    }

    /// Starts recording after the start delay, at once without one, or queues the start while
    /// the last recording is still finishing.
    fn start(&mut self, mode: Mode, at: Instant, inputs: &SessionInputs) -> Vec<DictationAction> {
        if inputs.running.is_some() {
            return Vec::new();
        }
        if inputs.busy {
            tracing::info!("start queued behind the take in flight");
            self.queued_start = Some(DictationAction::Start {
                mode,
                locked: false,
            });
            return Vec::new();
        }
        let now = self.seconds(at);
        match self
            .delayed_start
            .schedule(mode, inputs.start_delay.as_secs_f64(), now)
        {
            Some(mode) => vec![DictationAction::Start {
                mode,
                locked: false,
            }],
            None => Vec::new(),
        }
    }

    /// The second tap of the hold shortcut within the double-tap window: recording goes on
    /// with the key up, ended by one more tap or Escape.
    fn lock(&mut self, inputs: &SessionInputs) -> Vec<DictationAction> {
        self.watchdog = None;
        // A held take is the first tap's: it continues, locked.
        self.held_take_stop_at = None;
        self.controller.lock_from_hold();
        if inputs.running.is_some() {
            return vec![DictationAction::ToToggle { locked: true }];
        }
        if self.delayed_start.mode().is_some() {
            self.delayed_start.switch_to_toggle();
            return Vec::new();
        }
        let start = DictationAction::Start {
            mode: Mode::Toggle,
            locked: true,
        };
        if inputs.busy {
            self.queued_start = Some(start);
            return Vec::new();
        }
        vec![start]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ShortcutEvent::*;

    const RIGHT_OPTION: u16 = 61;

    fn inputs(running: Option<ActiveRecording>) -> SessionInputs {
        SessionInputs {
            running,
            busy: false,
            hold_modifier: Some(RIGHT_OPTION),
            start_delay: Duration::ZERO,
        }
    }

    fn hold() -> Option<ActiveRecording> {
        Some(ActiveRecording { mode: Mode::Hold })
    }

    fn start(mode: Mode, locked: bool) -> DictationAction {
        DictationAction::Start { mode, locked }
    }

    /// A release that arrives while the microphone is still starting is handled once the start
    /// returns, and stops the recording that start made.
    #[test]
    fn a_release_queued_behind_a_slow_start_stops_the_recording() {
        let t = Instant::now();
        let mut s = ShortcutSession::new(t);
        assert_eq!(
            s.event(&HoldActivated, t, &inputs(None)),
            [start(Mode::Hold, false)]
        );
        // The start took a second; the release came 0.9 s in and is read now.
        let released = t + Duration::from_millis(900);
        assert_eq!(
            s.event(&HoldDeactivated, released, &inputs(hold())),
            [DictationAction::Stop]
        );
    }

    #[test]
    fn a_double_tap_locks_and_one_more_tap_stops() {
        let t = Instant::now();
        let mut s = ShortcutSession::new(t);
        s.event(&HoldActivated, t, &inputs(None));
        // The first tap's take keeps recording through the double-tap window...
        assert!(
            s.event(
                &HoldDeactivated,
                t + Duration::from_millis(120),
                &inputs(hold())
            )
            .is_empty()
        );
        assert_eq!(s.next_deadline(), Some(t + Duration::from_millis(400)));
        // ...and the second tap locks it, with no stop between.
        assert_eq!(
            s.event(
                &HoldActivated,
                t + Duration::from_millis(250),
                &inputs(hold())
            ),
            [DictationAction::ToToggle { locked: true }]
        );
        assert!(
            s.tick(t + Duration::from_secs(1), |_| Some(false))
                .is_empty()
        );
        let locked = Some(ActiveRecording { mode: Mode::Toggle });
        assert!(s.escape_cancels(locked));
        let later = t + Duration::from_secs(3);
        assert!(s.event(&HoldDeactivated, later, &inputs(locked)).is_empty());
        let tap = later + Duration::from_secs(1);
        assert!(s.event(&HoldActivated, tap, &inputs(locked)).is_empty());
        assert_eq!(
            s.event(
                &HoldDeactivated,
                tap + Duration::from_millis(80),
                &inputs(locked)
            ),
            [DictationAction::Stop]
        );
    }

    /// ⌥⎋ with the hold key's own Option throws a locked recording away: the press of Option is
    /// not the tap that stops and types it.
    #[test]
    fn the_hold_key_pressed_with_another_does_not_stop_a_locked_dictation() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let locked = Some(ActiveRecording { mode: Mode::Toggle });
        for key_after in [100, 900] {
            let mut s = ShortcutSession::new(t);
            s.event(&HoldActivated, t, &inputs(None));
            s.event(&HoldDeactivated, ms(100), &inputs(hold()));
            s.event(&HoldActivated, ms(250), &inputs(hold()));
            s.event(&HoldDeactivated, ms(350), &inputs(locked));
            for (event, at) in [
                (HoldActivated, 5000),
                (KeyPressedDuringHold(53), 5000 + key_after),
                (HoldDeactivated, 6000),
            ] {
                assert!(s.event(&event, ms(at), &inputs(locked)).is_empty());
            }
        }
    }

    /// Tapping twice to stop a locked dictation, as it was started, only stops it.
    #[test]
    fn a_double_tap_stops_a_locked_dictation_and_starts_no_other() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let locked = Some(ActiveRecording { mode: Mode::Toggle });
        let mut s = ShortcutSession::new(t);
        s.event(&HoldActivated, t, &inputs(None));
        s.event(&HoldDeactivated, ms(100), &inputs(hold()));
        s.event(&HoldActivated, ms(250), &inputs(hold()));
        s.event(&HoldDeactivated, ms(350), &inputs(locked));
        s.event(&HoldActivated, ms(5000), &inputs(locked));
        assert_eq!(
            s.event(&HoldDeactivated, ms(5100), &inputs(locked)),
            [DictationAction::Stop]
        );
        s.stopped();
        let busy = SessionInputs {
            busy: true,
            ..inputs(None)
        };
        assert!(s.event(&HoldActivated, ms(5250), &busy).is_empty());
        s.event(&HoldDeactivated, ms(5350), &busy);
        assert_eq!(s.take_queued(), None);
    }

    #[test]
    fn a_short_tap_alone_stops_when_the_double_tap_window_closes() {
        let t = Instant::now();
        let mut s = ShortcutSession::new(t);
        s.event(&HoldActivated, t, &inputs(None));
        let released = t + Duration::from_millis(100);
        assert!(
            s.event(&HoldDeactivated, released, &inputs(hold()))
                .is_empty()
        );
        assert!(
            s.tick(t + Duration::from_millis(300), |_| Some(false))
                .is_empty()
        );
        assert_eq!(
            s.tick(t + Duration::from_millis(400), |_| Some(false)),
            [DictationAction::Stop]
        );
        assert_eq!(s.next_deadline(), None);
    }

    #[test]
    fn a_key_soon_after_the_hold_is_a_chord_and_discards_the_take() {
        let t = Instant::now();
        let mut s = ShortcutSession::new(t);
        s.event(&HoldActivated, t, &inputs(None));
        assert_eq!(
            s.event(
                &KeyPressedDuringHold(14),
                t + Duration::from_millis(200),
                &inputs(hold())
            ),
            [DictationAction::Discard]
        );
        // Late keys are typing under the hold.
        let mut s = ShortcutSession::new(t);
        s.event(&HoldActivated, t, &inputs(None));
        assert!(
            s.event(
                &KeyPressedDuringHold(14),
                t + Duration::from_millis(500),
                &inputs(hold())
            )
            .is_empty()
        );
    }

    #[test]
    fn the_start_delay_waits_and_a_release_before_it_starts_nothing() {
        let t = Instant::now();
        let mut s = ShortcutSession::new(t);
        let delayed = SessionInputs {
            start_delay: Duration::from_millis(200),
            ..inputs(None)
        };
        assert!(s.event(&HoldActivated, t, &delayed).is_empty());
        assert!(s.next_deadline().is_some());
        assert!(s.event(&HoldDeactivated, t, &delayed).is_empty());
        assert!(
            s.tick(Instant::now() + Duration::from_secs(1), |_| Some(true))
                .is_empty()
        );
        // Held through the delay, it starts.
        let mut s = ShortcutSession::new(t);
        s.event(&ToggleActivated, t, &delayed);
        assert!(s.escape_cancels(None));
        let steps = s.tick(Instant::now() + Duration::from_secs(1), |_| Some(true));
        assert_eq!(steps, [start(Mode::Toggle, false)]);
    }

    #[test]
    fn the_watchdog_ends_a_hold_the_hardware_says_is_over() {
        let t = Instant::now();
        let mut s = ShortcutSession::new(t);
        s.event(&HoldActivated, t, &inputs(None));
        let up = |_: u16| Some(false);
        assert!(s.tick(t + Duration::from_millis(1000), up).is_empty());
        assert_eq!(
            s.tick(t + Duration::from_millis(2000), up),
            [DictationAction::Release(RIGHT_OPTION)]
        );
        assert_eq!(s.next_deadline(), None);
        // A key still down resets the count; a hardware that cannot tell never ends it.
        let mut s = ShortcutSession::new(t);
        s.event(&HoldActivated, t, &inputs(None));
        assert!(s.tick(t + Duration::from_millis(1000), up).is_empty());
        assert!(
            s.tick(t + Duration::from_millis(2000), |_| Some(true))
                .is_empty()
        );
        assert!(s.tick(t + Duration::from_millis(3000), up).is_empty());
        assert!(s.tick(t + Duration::from_millis(4000), |_| None).is_empty());
    }

    #[test]
    fn escape_discards_a_toggle_recording_only() {
        let mut s = ShortcutSession::default();
        let toggle = Some(ActiveRecording { mode: Mode::Toggle });
        assert_eq!(s.escape(toggle), [DictationAction::Discard]);
        assert!(s.escape(hold()).is_empty());
        assert!(!s.escape_cancels(hold()));
    }

    #[test]
    fn a_press_while_finishing_is_queued_and_its_release_drops_it() {
        let t = Instant::now();
        let busy = SessionInputs {
            busy: true,
            ..inputs(None)
        };
        let mut s = ShortcutSession::new(t);
        assert!(s.event(&HoldActivated, t, &busy).is_empty());
        assert_eq!(s.take_queued(), Some(start(Mode::Hold, false)));
        let mut s = ShortcutSession::new(t);
        s.event(&HoldActivated, t, &busy);
        assert!(s.event(&HoldDeactivated, t, &busy).is_empty());
        assert_eq!(s.take_queued(), None);
    }

    #[test]
    fn hold_then_toggle_goes_hands_free() {
        let t = Instant::now();
        let mut s = ShortcutSession::new(t);
        s.event(&HoldActivated, t, &inputs(None));
        assert_eq!(
            s.event(&ToggleActivated, t, &inputs(hold())),
            [DictationAction::ToToggle { locked: false }]
        );
        assert!(s.event(&HoldDeactivated, t, &inputs(hold())).is_empty());
    }

    /// The toggle chord's own hold activation (same key event) neither starts a recording nor
    /// counts toward a double tap.
    #[test]
    fn the_toggle_chords_hold_activation_is_ignored() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let busy = SessionInputs {
            busy: true,
            ..inputs(None)
        };
        let toggle = Some(ActiveRecording { mode: Mode::Toggle });
        // Starting a toggle: its hold activation is no press, so no double tap begins.
        let mut s = ShortcutSession::new(t);
        assert_eq!(
            s.event(&ToggleActivated, ms(0), &inputs(None)),
            [start(Mode::Toggle, false)]
        );
        assert!(s.event(&HoldActivated, ms(0), &inputs(None)).is_empty());
        s.event(&ToggleDeactivated, ms(100), &inputs(toggle));
        // Stopping it inside the double-tap window: nothing is queued, nothing locks.
        assert_eq!(
            s.event(&ToggleActivated, ms(250), &inputs(toggle)),
            [DictationAction::Stop]
        );
        s.stopped();
        assert!(s.event(&HoldActivated, ms(250), &busy).is_empty());
        assert_eq!(s.take_queued(), None);
        // A later press of the hold key alone is still a press.
        assert_eq!(
            s.event(&HoldActivated, ms(9000), &inputs(None)),
            [start(Mode::Hold, false)]
        );
    }

    /// A chord on a queued press drops the queued start, and a chord never discards a toggle
    /// recording.
    #[test]
    fn a_chord_guards_hold_takes_only_and_clears_the_queued_start() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let busy = SessionInputs {
            busy: true,
            ..inputs(None)
        };
        let mut s = ShortcutSession::new(t);
        s.event(&HoldActivated, t, &busy);
        assert!(
            s.event(&KeyPressedDuringHold(123), ms(100), &busy)
                .is_empty()
        );
        assert_eq!(s.take_queued(), None);
        let toggle = Some(ActiveRecording { mode: Mode::Toggle });
        let mut s = ShortcutSession::new(t);
        s.event(&HoldActivated, t, &inputs(toggle));
        assert!(
            s.event(&KeyPressedDuringHold(123), ms(100), &inputs(toggle))
                .is_empty()
        );
    }
}
