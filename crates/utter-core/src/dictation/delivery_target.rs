//! Whether the place a dictation was meant for is still there when the text is ready, why the
//! words were kept on the clipboard instead of pasted, and how delivery ended.

/// The target at paste time compared with the one at key up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetComparison {
    pub app_same: bool,
    pub window_same: bool,
    pub field_same: bool,
    pub field_found: bool,
}

/// What changed about the target between key up and paste.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    AppChanged,
    FieldGone,
    WindowChanged,
    FieldChanged,
}

impl Change {
    /// The stored key for this change.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AppChanged => "appChanged",
            Self::FieldGone => "fieldGone",
            Self::WindowChanged => "windowChanged",
            Self::FieldChanged => "fieldChanged",
        }
    }

    /// The change a stored key names.
    pub fn from_raw(raw: &str) -> Option<Self> {
        [
            Self::AppChanged,
            Self::FieldGone,
            Self::WindowChanged,
            Self::FieldChanged,
        ]
        .into_iter()
        .find(|change| change.as_str() == raw)
    }
}

/// The first thing that changed, or `None` when the target is as it was.
pub fn change(facts: TargetComparison) -> Option<Change> {
    if !facts.app_same {
        return Some(Change::AppChanged);
    }
    if !facts.field_found {
        return Some(Change::FieldGone);
    }
    if !facts.window_same {
        return Some(Change::WindowChanged);
    }
    if !facts.field_same {
        return Some(Change::FieldChanged);
    }
    None
}

/// Terminals, by bundle identifier (lower-cased) on macOS and executable name on Windows. A
/// terminal's text is its whole screen, prompts and line wrapping included, so reading it back
/// cannot tell whether a paste went in.
const TERMINALS: &[&str] = &[
    "com.apple.terminal",
    "com.googlecode.iterm2",
    "com.mitchellh.ghostty",
    "net.kovidgoyal.kitty",
    "org.alacritty",
    "com.github.wez.wezterm",
    "dev.warp.warp-stable",
    "windowsterminal.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
];

/// Whether `app` (an app identifier) is a terminal, where a paste is not read back.
pub fn is_terminal(app: Option<&str>) -> bool {
    app.is_some_and(|app| TERMINALS.contains(&app.to_lowercase().as_str()))
}

/// Why the words were offered instead of pasted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfferReason {
    /// No text field was focused.
    NoTarget,
    /// Secure input is on; `holder` names the app holding it when known, and
    /// `holder_is_target` says whether that is the app the text was meant for.
    SecureInput {
        holder: Option<String>,
        holder_is_target: Option<bool>,
    },
    /// The app, window or field changed between key up and paste.
    TargetChanged {
        change: Change,
        app_name: Option<String>,
    },
    /// Windows: the app in front runs as administrator and Utter does not, so the keys it
    /// sends would be dropped.
    Elevated { app_name: Option<String> },
    /// The field is a password field. Windows does not block a paste there, so Utter never
    /// pastes a dictation into one.
    PasswordField,
}

impl OfferReason {
    /// Whether the overlay says the words were kept: not when there was no text field to paste
    /// into, where the clipboard is the plain outcome.
    pub fn noticed(&self) -> bool {
        !matches!(
            self,
            Self::NoTarget
                | Self::TargetChanged {
                    change: Change::FieldGone,
                    ..
                }
        )
    }

    /// The notice's title.
    pub fn title(&self) -> String {
        match self {
            Self::NoTarget => "No text field was focused".into(),
            Self::SecureInput { holder, .. } => match holder {
                Some(holder) => format!("Not pasted: {holder} holds secure input"),
                None => "Not pasted: secure input is on".into(),
            },
            Self::TargetChanged { change, app_name } => match change {
                Change::AppChanged => match app_name {
                    Some(name) => format!("Not pasted: you switched to {name}"),
                    None => "Not pasted: you switched apps".into(),
                },
                Change::FieldGone => "Not pasted: no text field to paste into".into(),
                Change::WindowChanged => "Not pasted: the window changed".into(),
                Change::FieldChanged => "Not pasted: the text box changed".into(),
            },
            Self::Elevated { app_name } => match app_name {
                Some(name) => format!("Not pasted: {name} runs as administrator"),
                None => "Not pasted: the app runs as administrator".into(),
            },
            Self::PasswordField => "Not pasted into a password field".into(),
        }
    }

    /// A short key for counting and storing; never a name.
    pub fn key(&self) -> &'static str {
        match self {
            Self::NoTarget => "noTarget",
            Self::SecureInput {
                holder_is_target, ..
            } => match holder_is_target {
                Some(true) => "secureInputTarget",
                Some(false) => "secureInputOther",
                None => "secureInput",
            },
            Self::TargetChanged { change, .. } => change.as_str(),
            Self::Elevated { .. } => "elevatedTarget",
            Self::PasswordField => "passwordField",
        }
    }

    /// The reason a stored key names, without the name it never kept.
    pub fn from_key(key: &str) -> Option<Self> {
        let secure = |holder_is_target| Self::SecureInput {
            holder: None,
            holder_is_target,
        };
        match key {
            "noTarget" => Some(Self::NoTarget),
            "secureInputTarget" => Some(secure(Some(true))),
            "secureInputOther" => Some(secure(Some(false))),
            "secureInput" => Some(secure(None)),
            "elevatedTarget" => Some(Self::Elevated { app_name: None }),
            "passwordField" => Some(Self::PasswordField),
            other => Change::from_raw(other).map(|change| Self::TargetChanged {
                change,
                app_name: None,
            }),
        }
    }
}

/// How a dictation's delivery ended, kept on its History row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryOutcome {
    /// The field held the written text where it was expected.
    Landed,
    /// The field could not be read after the paste.
    Unverified,
    /// The field was read and held something else.
    Mismatched,
    /// Written word by word while speaking.
    Streamed,
    /// Kept on the clipboard instead of pasted.
    Offered(OfferReason),
}

const OFFERED_PREFIX: &str = "offered:";

impl DeliveryOutcome {
    /// The value stored on the History row.
    pub fn serialized(&self) -> String {
        match self {
            Self::Landed => "landed".into(),
            Self::Unverified => "unverified".into(),
            Self::Mismatched => "mismatched".into(),
            Self::Streamed => "streamed".into(),
            Self::Offered(reason) => format!("{OFFERED_PREFIX}{}", reason.key()),
        }
    }

    /// The outcome a stored value names.
    pub fn from_serialized(serialized: &str) -> Option<Self> {
        match serialized {
            "landed" => Some(Self::Landed),
            "unverified" => Some(Self::Unverified),
            "mismatched" => Some(Self::Mismatched),
            "streamed" => Some(Self::Streamed),
            other => other
                .strip_prefix(OFFERED_PREFIX)
                .and_then(OfferReason::from_key)
                .map(Self::Offered),
        }
    }

    /// The History row's mark; `None` when the words landed, which needs no saying.
    pub fn row_mark(&self) -> Option<&'static str> {
        match self {
            Self::Landed | Self::Streamed => None,
            Self::Unverified => Some("unverified"),
            Self::Mismatched => Some("mismatched"),
            Self::Offered(_) => Some("kept here"),
        }
    }
}

/// Who holds secure input, against the app the text is meant for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecureInputState {
    Off,
    Held {
        holder: Option<String>,
        holder_is_target: Option<bool>,
    },
}

impl SecureInputState {
    /// `holder_pid` and `holder_name` are the process holding secure input when it could be
    /// read; `target_pid` is the app the text is meant for.
    pub fn resolve(
        active: bool,
        holder_pid: Option<i64>,
        holder_name: Option<&str>,
        target_pid: Option<i64>,
    ) -> Self {
        if !active {
            return Self::Off;
        }
        let Some(holder_pid) = holder_pid else {
            return Self::Held {
                holder: None,
                holder_is_target: None,
            };
        };
        Self::Held {
            holder: holder_name.map(str::to_owned),
            holder_is_target: target_pid.map(|pid| pid == holder_pid),
        }
    }

    /// A short key for counting; never a name.
    pub fn key(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Held {
                holder_is_target, ..
            } => match holder_is_target {
                Some(true) => "heldByTarget",
                Some(false) => "heldByOther",
                None => "heldUnknown",
            },
        }
    }

    /// Why the words are kept instead of pasted, when secure input is held.
    pub fn offer_reason(&self) -> Option<OfferReason> {
        match self {
            Self::Off => None,
            Self::Held {
                holder,
                holder_is_target,
            } => Some(OfferReason::SecureInput {
                holder: holder.clone(),
                holder_is_target: *holder_is_target,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminals_are_known_by_their_identifiers() {
        assert!(is_terminal(Some("com.mitchellh.ghostty")));
        assert!(is_terminal(Some("com.apple.Terminal")));
        assert!(is_terminal(Some("WindowsTerminal.exe")));
        assert!(!is_terminal(Some("com.apple.TextEdit")));
        assert!(!is_terminal(Some("com.microsoft.VSCode")));
        assert!(!is_terminal(None));
    }

    #[test]
    fn only_a_missing_text_field_is_offered_without_a_notice() {
        assert!(!OfferReason::NoTarget.noticed());
        let gone = OfferReason::TargetChanged {
            change: Change::FieldGone,
            app_name: Some("Notes".into()),
        };
        assert!(!gone.noticed());
        let switched = OfferReason::TargetChanged {
            change: Change::AppChanged,
            app_name: Some("Notes".into()),
        };
        assert!(switched.noticed());
        assert!(OfferReason::PasswordField.noticed());
        assert!(OfferReason::Elevated { app_name: None }.noticed());
        let secure = OfferReason::SecureInput {
            holder: None,
            holder_is_target: None,
        };
        assert!(secure.noticed());
    }

    #[test]
    fn an_elevated_target_is_offered_and_stored_without_its_name() {
        let reason = OfferReason::Elevated {
            app_name: Some("Command Prompt".into()),
        };
        assert_eq!(
            reason.title(),
            "Not pasted: Command Prompt runs as administrator"
        );
        let stored = DeliveryOutcome::Offered(reason).serialized();
        assert_eq!(stored, "offered:elevatedTarget");
        assert_eq!(
            DeliveryOutcome::from_serialized(&stored),
            Some(DeliveryOutcome::Offered(OfferReason::Elevated {
                app_name: None
            }))
        );
    }

    #[test]
    fn a_password_field_is_offered_and_stored() {
        let reason = OfferReason::PasswordField;
        assert_eq!(reason.title(), "Not pasted into a password field");
        let stored = DeliveryOutcome::Offered(reason.clone()).serialized();
        assert_eq!(stored, "offered:passwordField");
        assert_eq!(
            DeliveryOutcome::from_serialized(&stored),
            Some(DeliveryOutcome::Offered(reason))
        );
    }
}
