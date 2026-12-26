//! Dictation shortcuts, independent of the OS: key bindings and their names, the matcher that
//! turns key events into shortcut events, the session logic (modes, double tap, start delay,
//! recording limit), and the fallback used while secure input hides key presses.

pub mod binding;
pub mod key_names;
pub mod matcher;
pub mod secure_input_fallback;
pub mod session;

/// What a shortcut does: record while held, or start and stop on presses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Hold,
    Toggle,
    /// Opens the note pop-up.
    Note,
}

impl Role {
    pub const ALL: [Self; 3] = [Self::Hold, Self::Toggle, Self::Note];

    /// The role's name in Settings.
    pub fn title(self) -> &'static str {
        match self {
            Self::Hold => "Hold to Talk",
            Self::Toggle => "Tap to Toggle",
            Self::Note => "Open the note",
        }
    }
}

/// Why `binding` cannot be given `role`, or `None` when it can: every role's keys must differ.
/// `others` are the roles' current bindings.
pub fn refusal(
    role: Role,
    binding: &binding::Binding,
    others: &dyn Fn(Role) -> binding::Binding,
) -> Option<String> {
    let normalized = binding.normalized();
    let taken = Role::ALL
        .into_iter()
        .filter(|other| *other != role)
        .find(|other| normalized.conflicts(&others(*other)))?;
    Some(match (role, taken) {
        (Role::Hold, Role::Toggle) | (Role::Toggle, Role::Hold) => {
            "Hold and tap shortcuts must be distinct.".into()
        }
        _ => format!("{} already uses these keys.", taken.title()),
    })
}

#[cfg(test)]
mod tests {
    use super::binding::{Binding, Modifiers};
    use super::*;

    #[test]
    fn hold_and_toggle_must_differ() {
        let hold = Binding::modifier_key(61);
        let toggle = Binding::key(9, Modifiers::COMMAND.union(Modifiers::SHIFT));
        let others = |role: Role| match role {
            Role::Hold => hold.clone(),
            Role::Toggle => toggle.clone(),
            Role::Note => Binding::DISABLED,
        };
        assert_eq!(
            refusal(Role::Toggle, &hold, &others).as_deref(),
            Some("Hold and tap shortcuts must be distinct.")
        );
        assert_eq!(
            refusal(Role::Hold, &toggle, &others).as_deref(),
            Some("Hold and tap shortcuts must be distinct.")
        );
        assert_eq!(refusal(Role::Toggle, &toggle, &others), None);
        assert_eq!(refusal(Role::Hold, &Binding::DISABLED, &others), None);
    }
}
