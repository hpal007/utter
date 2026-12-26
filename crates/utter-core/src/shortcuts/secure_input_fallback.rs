//! The secure-input fallback: while a password field's secure input hides key presses from the
//! key listener, the shortcuts are registered as system hotkeys instead. Decides which ones and
//! what each press reports.

use std::time::Duration;

use super::binding::{Kind, Modifiers, codes};
use super::matcher::{Configuration, ShortcutEvent};

/// How long secure input must stay on before the hotkeys are registered.
pub const SUSTAINED_AFTER: Duration = Duration::from_secs(3);

/// The shortcut a hotkey stands in for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Hold,
    Toggle,
    /// Escape, registered only while it cancels something.
    Escape,
}

/// One hotkey: its key code and modifiers, either side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Registration {
    pub role: Role,
    pub key_code: u16,
    pub modifiers: Modifiers,
}

/// The hotkeys for `configuration`: every binding on a key, without Fn, which a system hotkey
/// cannot carry; bare modifiers still reach the listener. One per key and modifiers, the first
/// role winning. Escape is added while `escape_cancels`.
pub fn registrations(configuration: &Configuration, escape_cancels: bool) -> Vec<Registration> {
    let roles = [
        (Role::Hold, &configuration.hold),
        (Role::Toggle, &configuration.toggle),
    ];
    let mut result: Vec<Registration> = Vec::new();
    for (role, binding) in roles {
        if binding.kind != Kind::Key || binding.modifiers.contains(Modifiers::FUNCTION) {
            continue;
        }
        let taken = result
            .iter()
            .any(|r| r.key_code == binding.key_code && r.modifiers == binding.modifiers);
        if !taken {
            result.push(Registration {
                role,
                key_code: binding.key_code,
                modifiers: binding.modifiers,
            });
        }
    }
    let escape_taken = result
        .iter()
        .any(|r| r.key_code == codes::ESCAPE && r.modifiers.is_empty());
    if escape_cancels && !escape_taken {
        result.push(Registration {
            role: Role::Escape,
            key_code: codes::ESCAPE,
            modifiers: Modifiers::NONE,
        });
    }
    result
}

/// What a hotkey press or release reports, as the listener would have; Escape reports none
/// (the caller reports Escape itself).
pub fn events(role: Role, pressed: bool) -> Vec<ShortcutEvent> {
    match role {
        Role::Hold => vec![if pressed {
            ShortcutEvent::HoldActivated
        } else {
            ShortcutEvent::HoldDeactivated
        }],
        Role::Toggle => vec![if pressed {
            ShortcutEvent::ToggleActivated
        } else {
            ShortcutEvent::ToggleDeactivated
        }],
        _ => Vec::new(),
    }
}

/// The holds a hotkey started and has not ended. The listener never saw their press, so when
/// the hotkey's release does not come (secure input ended and the hotkey was removed), the
/// listener's key up ends them instead.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Held {
    roles: Vec<Role>,
}

impl Held {
    /// What a hotkey press or release reports: a hold's release only once, after its press.
    pub fn hotkey(&mut self, role: Role, pressed: bool) -> Vec<ShortcutEvent> {
        if matches!(role, Role::Hold | Role::Toggle) {
            let held = self.roles.contains(&role);
            if pressed == held {
                return Vec::new();
            }
            if pressed {
                self.roles.push(role);
            } else {
                self.roles.retain(|r| *r != role);
            }
        }
        events(role, pressed)
    }

    /// The releases of the holds on `key_code`, which the listener saw go up.
    pub fn key_up(&mut self, key_code: u16, configuration: &Configuration) -> Vec<ShortcutEvent> {
        let on_key = |role: &Role| {
            let binding = match role {
                Role::Hold => &configuration.hold,
                Role::Toggle => &configuration.toggle,
                _ => return false,
            };
            binding.kind == Kind::Key && binding.key_code == key_code
        };
        let (ended, kept): (Vec<_>, Vec<_>) = self.roles.drain(..).partition(on_key);
        self.roles = kept;
        ended.into_iter().flat_map(|r| events(r, false)).collect()
    }

    /// The releases of every hold, as when the bindings change.
    pub fn end_all(&mut self) -> Vec<ShortcutEvent> {
        self.roles
            .drain(..)
            .flat_map(|r| events(r, false))
            .collect()
    }
}

/// Whether secure input, on for `on_for` (`None` when off), has lasted long enough.
pub fn is_sustained(on_for: Option<Duration>) -> bool {
    on_for.is_some_and(|d| d >= SUSTAINED_AFTER)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcuts::binding::Binding;

    fn right_option() -> Binding {
        Binding::modifier_key(codes::RIGHT_OPTION)
    }

    fn f5() -> Binding {
        Binding::key(codes::F5, Modifiers::NONE)
    }

    #[test]
    fn only_keyed_bindings_without_fn() {
        let configuration = Configuration {
            hold: Binding::key(14, Modifiers::FUNCTION),
            toggle: Binding::key(9, Modifiers::CONTROL.union(Modifiers::COMMAND)),
            note: Binding::DISABLED,
        };

        assert_eq!(
            registrations(&configuration, false),
            [Registration {
                role: Role::Toggle,
                key_code: 9,
                modifiers: Modifiers::CONTROL.union(Modifiers::COMMAND),
            },]
        );
    }

    #[test]
    fn escape_only_while_it_cancels() {
        let configuration = Configuration {
            hold: right_option(),
            toggle: right_option().with_added_modifiers(Modifiers::COMMAND),
            note: Binding::DISABLED,
        };

        assert_eq!(registrations(&configuration, false), []);
        assert_eq!(
            registrations(&configuration, true),
            [Registration {
                role: Role::Escape,
                key_code: codes::ESCAPE,
                modifiers: Modifiers::NONE,
            }]
        );
    }

    #[test]
    fn one_registration_per_key() {
        let configuration = Configuration {
            hold: f5(),
            toggle: f5(),
            note: Binding::DISABLED,
        };

        assert_eq!(
            registrations(&configuration, false),
            [Registration {
                role: Role::Hold,
                key_code: codes::F5,
                modifiers: Modifiers::NONE,
            }]
        );
    }

    #[test]
    fn events_are_what_the_listener_reports() {
        use ShortcutEvent as E;
        assert_eq!(events(Role::Hold, true), [E::HoldActivated]);
        assert_eq!(events(Role::Hold, false), [E::HoldDeactivated]);
        assert_eq!(events(Role::Toggle, false), [E::ToggleDeactivated]);
        assert_eq!(events(Role::Escape, true), []);
    }

    #[test]
    fn a_hold_a_hotkey_started_ends_once() {
        use ShortcutEvent as E;
        let configuration = Configuration {
            hold: f5(),
            ..Configuration::default()
        };
        let mut held = Held::default();
        assert_eq!(held.hotkey(Role::Hold, true), [E::HoldActivated]);
        assert_eq!(held.hotkey(Role::Hold, true), []);
        assert_eq!(held.hotkey(Role::Hold, false), [E::HoldDeactivated]);
        assert_eq!(held.hotkey(Role::Hold, false), []);
        // Secure input ended while F5 was held: the listener's key up ends the hold, once.
        held.hotkey(Role::Hold, true);
        assert_eq!(held.key_up(codes::ESCAPE, &configuration), []);
        assert_eq!(held.key_up(codes::F5, &configuration), [E::HoldDeactivated]);
        assert_eq!(held.hotkey(Role::Hold, false), []);
        assert_eq!(held.key_up(codes::F5, &configuration), []);
        held.hotkey(Role::Hold, true);
        assert_eq!(held.end_all(), [E::HoldDeactivated]);
        assert_eq!(held.end_all(), []);
    }

    #[test]
    fn sustained_after_three_seconds() {
        assert!(!is_sustained(None));
        assert!(!is_sustained(Some(Duration::from_secs(2))));
        assert!(is_sustained(Some(Duration::from_secs(3))));
    }
}
