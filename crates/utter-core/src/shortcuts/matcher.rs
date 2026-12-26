//! Which shortcuts a key event starts or ends, and whether the event is consumed: a pure reducer
//! over the held keys.

use super::binding::{Binding, Kind, MODIFIER_KEY_CODES, logical_modifier};
use std::collections::BTreeSet;

/// A key event as the matcher sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    ModifierChanged {
        key_code: u16,
        is_down: bool,
    },
    /// The modifier keys held, all at once, when the listener learns them afresh.
    ModifierSnapshot(BTreeSet<u16>),
    KeyChanged {
        key_code: u16,
        is_down: bool,
        is_repeat: bool,
    },
    /// The listener lost track (its tap was disabled, the session locked): nothing is held.
    BackendReset,
}

/// What a shortcut event did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutEvent {
    HoldActivated,
    HoldDeactivated,
    ToggleActivated,
    ToggleDeactivated,
    /// The note pop-up's key went down or up.
    NoteActivated,
    NoteDeactivated,
    /// A key went down under a hold on a bare modifier, starting no dictation shortcut: it goes
    /// through, or opens the note pop-up.
    KeyPressedDuringHold(u16),
}

/// Every binding the matcher tracks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Configuration {
    pub hold: Binding,
    pub toggle: Binding,
    /// The key that opens the note pop-up (⌥S).
    pub note: Binding,
}

impl Default for Configuration {
    fn default() -> Self {
        Self {
            hold: Binding::DISABLED,
            toggle: Binding::DISABLED,
            note: Binding::DISABLED,
        }
    }
}

impl Configuration {
    /// Every binding; the order decides nothing.
    pub fn all_bindings(&self) -> impl Iterator<Item = &Binding> {
        [&self.hold, &self.toggle, &self.note].into_iter()
    }
}

/// The keys held and the shortcuts active.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputState {
    pub pressed_key_codes: BTreeSet<u16>,
    pub pressed_modifier_key_codes: BTreeSet<u16>,
    pub hold_is_active: bool,
    pub toggle_is_active: bool,
    pub note_is_active: bool,
}

impl InputState {}

/// Whether the event is consumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Consume {
    Consume,
    Passthrough,
}

/// The state after an event, what it did, and whether to consume it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchResult {
    pub state: InputState,
    pub events: Vec<ShortcutEvent>,
    pub consume: Consume,
}

fn consume(yes: bool) -> Consume {
    if yes {
        Consume::Consume
    } else {
        Consume::Passthrough
    }
}

/// The next state for `event`.
pub fn reduce(
    state: &InputState,
    event: &InputEvent,
    configuration: &Configuration,
) -> MatchResult {
    match event {
        InputEvent::BackendReset => {
            let mut next = state.clone();
            next.pressed_key_codes.clear();
            next.pressed_modifier_key_codes.clear();
            let events = update_active(&mut next, configuration);
            MatchResult {
                state: next,
                events,
                consume: Consume::Passthrough,
            }
        }
        InputEvent::ModifierSnapshot(pressed) => {
            let mut next = state.clone();
            next.pressed_modifier_key_codes = pressed.clone();
            let events = update_active(&mut next, configuration);
            let consumed = !events.is_empty();
            MatchResult {
                state: next,
                events,
                consume: consume(consumed),
            }
        }
        InputEvent::ModifierChanged { key_code, is_down } => {
            let before = should_consume_modifier(*key_code, state, configuration);
            let mut next = state.clone();
            if *is_down {
                next.pressed_modifier_key_codes.insert(*key_code);
            } else {
                next.pressed_modifier_key_codes.remove(key_code);
            }
            let after = should_consume_modifier(*key_code, &next, configuration);
            let events = update_active(&mut next, configuration);
            MatchResult {
                state: next,
                events,
                consume: consume(before || after),
            }
        }
        InputEvent::KeyChanged {
            key_code,
            is_down,
            is_repeat,
        } => {
            let before = should_consume_key(*key_code, state, configuration);
            if *is_repeat {
                return MatchResult {
                    state: state.clone(),
                    events: Vec::new(),
                    consume: consume(before),
                };
            }
            let mut next = state.clone();
            if *is_down {
                next.pressed_key_codes.insert(*key_code);
            } else {
                next.pressed_key_codes.remove(key_code);
            }
            let after = should_consume_key(*key_code, &next, configuration);
            let mut events = update_active(&mut next, configuration);
            // A key under a bare-modifier hold that fired nothing: the hold may be half of a
            // system chord. One that opened the note pop-up is half of that shortcut (Right
            // Option + S, where Right Option alone is the hold key).
            let passed = events.is_empty() && !before && !after;
            let opened_note = events == [ShortcutEvent::NoteActivated];
            if *is_down
                && state.hold_is_active
                && next.hold_is_active
                && configuration.hold.kind == Kind::ModifierKey
                && (passed || opened_note)
            {
                events.push(ShortcutEvent::KeyPressedDuringHold(*key_code));
            }
            MatchResult {
                state: next,
                events,
                consume: consume(before || after),
            }
        }
    }
}

fn update_active(state: &mut InputState, configuration: &Configuration) -> Vec<ShortcutEvent> {
    let previous = state.clone();
    state.hold_is_active = is_active(&configuration.hold, state);
    state.toggle_is_active = is_active(&configuration.toggle, state);
    state.note_is_active = is_active(&configuration.note, state);

    let mut activations: Vec<(ShortcutEvent, usize)> = Vec::new();
    let mut deactivations: Vec<(ShortcutEvent, usize)> = Vec::new();
    let score = |b: &Binding| b.specificity_score();
    if !previous.hold_is_active && state.hold_is_active {
        activations.push((ShortcutEvent::HoldActivated, score(&configuration.hold)));
    }
    if !previous.toggle_is_active && state.toggle_is_active {
        activations.push((ShortcutEvent::ToggleActivated, score(&configuration.toggle)));
    }
    if !previous.note_is_active && state.note_is_active {
        activations.push((ShortcutEvent::NoteActivated, score(&configuration.note)));
    }
    if previous.note_is_active && !state.note_is_active {
        deactivations.push((ShortcutEvent::NoteDeactivated, score(&configuration.note)));
    }
    if previous.hold_is_active && !state.hold_is_active {
        deactivations.push((ShortcutEvent::HoldDeactivated, score(&configuration.hold)));
    }
    if previous.toggle_is_active && !state.toggle_is_active {
        deactivations.push((
            ShortcutEvent::ToggleDeactivated,
            score(&configuration.toggle),
        ));
    }
    // The more specific activation first, the less specific deactivation first; stable.
    activations.sort_by_key(|a| std::cmp::Reverse(a.1));
    deactivations.sort_by_key(|a| a.1);
    activations
        .into_iter()
        .chain(deactivations)
        .map(|(e, _)| e)
        .collect()
}

fn is_active(binding: &Binding, state: &InputState) -> bool {
    if binding.is_disabled() || !binding.modifiers_are_active(&state.pressed_modifier_key_codes) {
        return false;
    }
    match binding.kind {
        Kind::Disabled => false,
        Kind::Key => state.pressed_key_codes.contains(&binding.key_code),
        Kind::ModifierKey => state.pressed_modifier_key_codes.contains(&binding.key_code),
    }
}

fn should_consume_key(key_code: u16, state: &InputState, configuration: &Configuration) -> bool {
    configuration
        .all_bindings()
        .filter(|b| b.kind == Kind::Key && b.key_code == key_code)
        .any(|b| is_active(b, state))
}

fn should_consume_modifier(
    key_code: u16,
    state: &InputState,
    configuration: &Configuration,
) -> bool {
    configuration
        .all_bindings()
        .filter(|b| !b.is_disabled() && modifier_event_affects(key_code, b))
        .any(|b| is_active(b, state))
}

fn modifier_event_affects(key_code: u16, binding: &Binding) -> bool {
    if binding.key_code == key_code {
        return true;
    }
    if binding.exact_modifier_key_codes.is_some() {
        return MODIFIER_KEY_CODES.contains(&key_code);
    }
    MODIFIER_KEY_CODES.contains(&key_code)
        && logical_modifier(key_code).is_some_and(|m| binding.modifiers.contains(m))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcuts::binding::{Modifiers, codes};
    use ShortcutEvent::*;

    type Config = Configuration;
    type State = InputState;

    fn fn_hold() -> Binding {
        Binding::modifier_key(codes::FUNCTION)
    }

    fn default_toggle() -> Binding {
        fn_hold().with_added_modifiers(Modifiers::COMMAND)
    }

    fn config(hold: Binding, toggle: Binding) -> Config {
        Config {
            hold,
            toggle,
            note: Binding::DISABLED,
        }
    }

    #[test]
    fn the_note_key_opens_on_option_s_and_s_is_consumed() {
        let configuration = Config {
            note: Binding::key(codes::S, Modifiers::OPTION),
            ..config(
                Binding::modifier_key(codes::RIGHT_OPTION),
                Binding::DISABLED,
            )
        };
        let left_option = reduce(
            &State::default(),
            &modifier(codes::OPTION, true),
            &configuration,
        );
        let s_down = reduce(
            &left_option.state,
            &InputEvent::KeyChanged {
                key_code: codes::S,
                is_down: true,
                is_repeat: false,
            },
            &configuration,
        );
        assert_eq!(s_down.events, [NoteActivated]);
        assert_eq!(s_down.consume, Consume::Consume);
        // S alone types an s.
        let plain = reduce(
            &State::default(),
            &InputEvent::KeyChanged {
                key_code: codes::S,
                is_down: true,
                is_repeat: false,
            },
            &configuration,
        );
        assert!(plain.events.is_empty());
        assert_eq!(plain.consume, Consume::Passthrough);
    }

    /// The hold key's own side with S opens the note pop-up, and the hold it began is told of
    /// the key, so its take is dropped as any chord's is.
    #[test]
    fn the_note_key_under_the_hold_key_is_reported_as_a_chord() {
        let c = Config {
            note: Binding::key(codes::S, Modifiers::OPTION),
            ..config(
                Binding::modifier_key(codes::RIGHT_OPTION),
                Binding::DISABLED,
            )
        };
        let r = run(
            &c,
            &[
                modifier(codes::RIGHT_OPTION, true),
                key(codes::S, true, false),
                key(codes::S, false, false),
            ],
        );
        assert_eq!(r[0].events, [HoldActivated]);
        assert_eq!(r[1].events, [NoteActivated, KeyPressedDuringHold(codes::S)]);
        assert_eq!(r[1].consume, Consume::Consume);
        assert_eq!(r[2].events, [NoteDeactivated]);
    }

    fn modifier(code: u16, down: bool) -> InputEvent {
        InputEvent::ModifierChanged {
            key_code: code,
            is_down: down,
        }
    }

    fn key(code: u16, down: bool, repeat: bool) -> InputEvent {
        InputEvent::KeyChanged {
            key_code: code,
            is_down: down,
            is_repeat: repeat,
        }
    }

    /// Runs `events` from an empty state, returning each result.
    fn run(configuration: &Config, events: &[InputEvent]) -> Vec<MatchResult> {
        let mut state = State::default();
        events
            .iter()
            .map(|e| {
                let result = reduce(&state, e, configuration);
                state = result.state.clone();
                result
            })
            .collect()
    }

    #[test]
    fn bare_fn_hold_lifecycle() {
        let r = run(
            &config(fn_hold(), Binding::DISABLED),
            &[modifier(63, true), modifier(63, false)],
        );
        assert_eq!(r[0].events, [HoldActivated]);
        assert_eq!(r[0].consume, Consume::Consume);
        assert_eq!(r[1].events, [HoldDeactivated]);
        assert_eq!(r[1].consume, Consume::Consume);
    }

    #[test]
    fn default_shortcut_specificity_ordering() {
        let r = run(
            &config(fn_hold(), default_toggle()),
            &[modifier(55, true), modifier(63, true), modifier(63, false)],
        );
        assert_eq!(r[1].events, [ToggleActivated, HoldActivated]);
        assert_eq!(r[2].events, [HoldDeactivated, ToggleDeactivated]);
    }

    #[test]
    fn right_option_is_side_specific() {
        let c = config(Binding::modifier_key(61), Binding::DISABLED);
        assert!(run(&c, &[modifier(58, true)])[0].events.is_empty());
        assert_eq!(run(&c, &[modifier(61, true)])[0].events, [HoldActivated]);
    }

    #[test]
    fn reducer_honours_exact_modifier_matching() {
        let binding = Binding::key(96, Modifiers::COMMAND).with_exact(&[55]);
        let c = config(binding.clone(), Binding::DISABLED);
        assert!(
            run(&c, &[modifier(54, true), key(96, true, false)])[1]
                .events
                .is_empty()
        );
        assert_eq!(
            run(&c, &[modifier(55, true), key(96, true, false)])[1].events,
            [HoldActivated]
        );
        let shifted = [modifier(55, true), modifier(56, true), key(96, true, false)];
        assert!(run(&c, &shifted)[2].events.is_empty());
    }

    #[test]
    fn a_toggle_on_both_options_needs_both() {
        let toggle =
            crate::shortcuts::key_names::parse("Left Option + Right Option").expect("reads");
        let c = config(Binding::modifier_key(codes::RIGHT_OPTION), toggle);
        assert_eq!(
            run(&c, &[modifier(codes::RIGHT_OPTION, true)])[0].events,
            [HoldActivated]
        );
        let both = [
            modifier(codes::OPTION, true),
            modifier(codes::RIGHT_OPTION, true),
        ];
        assert_eq!(run(&c, &both)[1].events, [ToggleActivated, HoldActivated]);
    }

    #[test]
    fn repeated_key_down_does_not_reactivate() {
        let c = config(Binding::key(96, Modifiers::NONE), Binding::DISABLED);
        let r = run(&c, &[key(96, true, false), key(96, true, true)]);
        assert_eq!(r[0].events, [HoldActivated]);
        assert!(r[1].events.is_empty());
        assert_eq!(r[1].state, r[0].state);
        assert_eq!(r[1].consume, Consume::Consume);
    }

    #[test]
    fn backend_reset_clears_active_bindings() {
        let r = run(
            &config(fn_hold(), default_toggle()),
            &[
                modifier(55, true),
                modifier(63, true),
                InputEvent::BackendReset,
            ],
        );
        assert_eq!(r[2].events, [HoldDeactivated, ToggleDeactivated]);
        assert_eq!(r[2].consume, Consume::Passthrough);
        assert!(r[2].state.pressed_key_codes.is_empty());
        assert!(r[2].state.pressed_modifier_key_codes.is_empty());
        assert!(!r[2].state.hold_is_active && !r[2].state.toggle_is_active);
    }

    #[test]
    fn a_key_under_a_bare_modifier_hold_is_reported() {
        let c = config(fn_hold(), Binding::DISABLED);
        let r = run(
            &c,
            &[
                modifier(63, true),
                key(14, true, false),
                key(14, false, false),
            ],
        );
        assert_eq!(r[1].events, [KeyPressedDuringHold(14)]);
        assert_eq!(r[1].consume, Consume::Passthrough);
        assert!(r[1].state.hold_is_active);
        assert!(r[2].events.is_empty());
        let repeated = reduce(&r[1].state, &key(14, true, true), &c);
        assert!(repeated.events.is_empty());
    }

    #[test]
    fn a_key_under_a_key_hold_is_not_reported() {
        let c = config(Binding::key(96, Modifiers::NONE), Binding::DISABLED);
        assert!(
            run(&c, &[key(96, true, false), key(14, true, false)])[1]
                .events
                .is_empty()
        );
    }

    #[test]
    fn a_snapshot_without_the_hold_key_ends_the_hold() {
        let c = config(Binding::modifier_key(61), Binding::DISABLED);
        let r = run(
            &c,
            &[
                modifier(61, true),
                InputEvent::ModifierSnapshot(BTreeSet::new()),
            ],
        );
        assert_eq!(r[1].events, [HoldDeactivated]);
    }
}
