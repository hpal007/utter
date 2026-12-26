//! Shortcuts as text a person types in `settings.toml` and `utter config set`
//! (`"Right Option"`, `"Ctrl + Right Alt"`, `"Left Cmd + K"`, `"off"`): the name of a binding
//! and the binding a name gives (reference/guides/cli.md, "Key names"). Bindings are stored as
//! key codes, and `Binding::display_name` uses glyphs that cannot be typed and a "Cmd" that
//! stands for either side or the left one.
//!
//! A name gives the binding the recorder would make for those keys held: each modifier named by
//! side, a modifier named without one meaning either side, and only those keys. A binding that
//! no name gives back exactly (such as one that accepts extra modifiers) has `None` from
//! [`name`] and stays in its key-code form.

use super::binding::{Binding, KEY_LABELS, Kind, Modifiers, Os, codes, normalized_exact};
use std::collections::BTreeSet;

/// The text for a binding that is off.
pub const OFF: &str = "off";

/// A modifier family: its names on each OS, the extra names accepted, and its keys (left, right).
struct Family {
    family: Modifiers,
    mac: &'static str,
    windows: &'static str,
    aliases: &'static [&'static str],
    left: u16,
    right: u16,
}

const FAMILIES: [Family; 4] = [
    Family {
        family: Modifiers::COMMAND,
        mac: "Cmd",
        windows: "Win",
        aliases: &["cmd", "command", "win", "windows", "super", "meta"],
        left: 55,
        right: 54,
    },
    Family {
        family: Modifiers::CONTROL,
        mac: "Ctrl",
        windows: "Ctrl",
        aliases: &["ctrl", "control"],
        left: 59,
        right: 62,
    },
    Family {
        family: Modifiers::OPTION,
        mac: "Option",
        windows: "Alt",
        aliases: &["option", "opt", "alt"],
        left: 58,
        right: 61,
    },
    Family {
        family: Modifiers::SHIFT,
        mac: "Shift",
        windows: "Shift",
        aliases: &["shift"],
        left: 56,
        right: 60,
    },
];

/// Names for keys whose label is a glyph, and the extra names accepted for some keys.
const TYPED_NAMES: &[(u16, &str)] = &[
    (10, "Section"),
    (36, "Return"),
    (48, "Tab"),
    (51, "Backspace"),
    (123, "Left Arrow"),
    (124, "Right Arrow"),
    (125, "Down Arrow"),
    (126, "Up Arrow"),
    (93, "Yen"),
    // `+` joins keys, so this one is spelled out.
    (69, "Keypad Plus"),
];

const ALIASES: &[(&str, u16)] = &[
    ("escape", 53),
    ("delete", 117),
    ("forward delete", 117),
    ("page up", 116),
    ("page down", 121),
    ("space bar", 49),
    ("spacebar", 49),
    ("left", 123),
    ("right", 124),
    ("down", 125),
    ("up", 126),
];

impl Family {
    fn name(&self, os: Os) -> &'static str {
        match os {
            Os::Mac => self.mac,
            Os::Windows => self.windows,
        }
    }
}

/// The name a key is written with: its label, or a word where the label is a glyph.
fn key_name(key_code: u16) -> Option<&'static str> {
    TYPED_NAMES
        .iter()
        .chain(KEY_LABELS.iter())
        .find(|(code, _)| *code == key_code)
        .map(|(_, name)| *name)
}

/// The names [`parse`] accepts on `os`: the modifiers by side, then every key.
pub fn all_names(os: Os) -> Vec<String> {
    let mut names = Vec::new();
    for family in &FAMILIES {
        let name = family.name(os);
        names.push(name.to_owned());
        names.push(format!("Left {name}"));
        names.push(format!("Right {name}"));
    }
    if os == Os::Mac {
        names.push("Fn".to_owned());
    }
    for (code, _) in KEY_LABELS {
        if let Some(name) = key_name(*code) {
            names.push(name.to_owned());
        }
    }
    names
}

/// `binding` as typed text on `os`; `None` when no text gives it back exactly.
pub fn name(binding: &Binding, os: Os) -> Option<String> {
    let binding = binding.normalized();
    if binding.is_disabled() {
        return Some(OFF.to_owned());
    }
    let mut rest = binding.exact_modifier_key_codes.clone().unwrap_or_default();
    if binding.kind == Kind::ModifierKey {
        rest.remove(&binding.key_code);
    }
    let mut tokens = Vec::new();
    for family in &FAMILIES {
        let name = family.name(os);
        match (rest.contains(&family.left), rest.contains(&family.right)) {
            (true, true) => tokens.push(name.to_owned()),
            (true, false) => tokens.push(format!("Left {name}")),
            (false, true) => tokens.push(format!("Right {name}")),
            (false, false) if binding.modifiers.contains(family.family) => {
                tokens.push(name.to_owned());
            }
            (false, false) => {}
        }
    }
    if rest.contains(&codes::FUNCTION) || binding.modifiers.contains(Modifiers::FUNCTION) {
        tokens.push("Fn".to_owned());
    }
    tokens.push(match binding.kind {
        Kind::ModifierKey => modifier_key_name(binding.key_code, os)?,
        _ => key_name(binding.key_code)?.to_owned(),
    });
    let text = tokens.join(" + ");
    (parse(&text).ok().as_ref() == Some(&binding)).then_some(text)
}

/// A modifier key on its own, by side (`Right Option`).
fn modifier_key_name(key_code: u16, os: Os) -> Option<String> {
    if key_code == codes::FUNCTION {
        return Some("Fn".to_owned());
    }
    FAMILIES.iter().find_map(|family| {
        let name = family.name(os);
        if key_code == family.left {
            Some(format!("Left {name}"))
        } else if key_code == family.right {
            Some(format!("Right {name}"))
        } else {
            None
        }
    })
}

/// One name read: a modifier (its family and the keys it allows) or a key.
enum Token {
    Modifier {
        family: Modifiers,
        keys: Vec<u16>,
        /// The key a name without a side stands for when it is the shortcut's own key.
        alone: u16,
    },
    Key(u16),
}

fn token(text: &str) -> Result<Token, String> {
    let lower = text.trim().to_lowercase();
    let (side, rest) = if let Some(rest) = lower.strip_prefix("left ") {
        (Some(true), rest.trim())
    } else if let Some(rest) = lower.strip_prefix("right ") {
        (Some(false), rest.trim())
    } else {
        (None, lower.as_str())
    };
    if rest == "fn" || rest == "function" {
        return Ok(Token::Modifier {
            family: Modifiers::FUNCTION,
            keys: vec![codes::FUNCTION],
            alone: codes::FUNCTION,
        });
    }
    if let Some(family) = FAMILIES.iter().find(|f| f.aliases.contains(&rest)) {
        let keys = match side {
            Some(true) => vec![family.left],
            Some(false) => vec![family.right],
            None => vec![family.left, family.right],
        };
        return Ok(Token::Modifier {
            family: family.family,
            keys,
            alone: if side == Some(false) {
                family.right
            } else {
                family.left
            },
        });
    }
    // "Left" and "Right" alone, or "Left Arrow", are keys.
    if let Some((code, _)) = TYPED_NAMES
        .iter()
        .chain(KEY_LABELS.iter())
        .find(|(_, name)| name.to_lowercase() == lower)
    {
        return Ok(Token::Key(*code));
    }
    if let Some((_, code)) = ALIASES.iter().find(|(alias, _)| *alias == lower) {
        return Ok(Token::Key(*code));
    }
    Err(format!(
        "\"{}\" is not a key name; `utter keys` lists them",
        text.trim()
    ))
}

/// The binding `text` names: keys joined by `+`, modifiers first, the shortcut's own key last;
/// `off` for none. Says why when it does not read.
pub fn parse(text: &str) -> Result<Binding, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("no keys named".into());
    }
    if ["off", "disabled", "none"].contains(&text.to_lowercase().as_str()) {
        return Ok(Binding::DISABLED);
    }
    let tokens: Vec<Token> = text.split('+').map(token).collect::<Result<_, _>>()?;
    let Some((last, before)) = tokens.split_last() else {
        return Err("no keys named".into());
    };
    let mut exact = BTreeSet::new();
    let mut modifiers = Modifiers::NONE;
    for token in before {
        match token {
            Token::Modifier { family, keys, .. } => {
                modifiers.insert(*family);
                exact.extend(keys.iter().copied());
            }
            Token::Key(_) => {
                return Err(
                    "only modifiers can come before the last key (\"Ctrl + Right Alt\")".into(),
                );
            }
        }
    }
    let binding = match last {
        Token::Key(code) => Binding {
            key_code: *code,
            modifiers,
            kind: Kind::Key,
            exact_modifier_key_codes: normalized_exact(Some(&exact)),
        },
        Token::Modifier { family, alone, .. } => {
            modifiers.remove(*family);
            exact.insert(*alone);
            Binding {
                key_code: *alone,
                modifiers,
                kind: Kind::ModifierKey,
                exact_modifier_key_codes: normalized_exact(Some(&exact)),
            }
        }
    };
    Ok(binding.normalized())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(codes: &[u16]) -> Option<BTreeSet<u16>> {
        Some(codes.iter().copied().collect())
    }

    #[test]
    fn names_read_as_the_recorder_would_record_them() {
        assert_eq!(parse("off"), Ok(Binding::DISABLED));
        assert_eq!(
            parse("Right Option"),
            Ok(Binding::modifier_key(61).with_exact(&[61]))
        );
        assert_eq!(parse("right alt"), parse("Right Option"));
        let toggle = parse("Ctrl + Right Alt").expect("reads");
        assert_eq!(toggle.kind, Kind::ModifierKey);
        assert_eq!(toggle.key_code, 61);
        assert_eq!(toggle.modifiers, Modifiers::CONTROL);
        assert_eq!(toggle.exact_modifier_key_codes, set(&[59, 61, 62]));
        let key = parse("Left Cmd + K").expect("reads");
        assert_eq!(key, Binding::key(40, Modifiers::COMMAND).with_exact(&[55]));
        assert_eq!(parse("F5"), Ok(Binding::key(96, Modifiers::NONE)));
        assert_eq!(
            parse("Fn"),
            Ok(Binding::modifier_key(63).with_exact(&[63]).normalized())
        );
        assert_eq!(parse("cmd+shift+space").map(|b| b.key_code), Ok(49));
    }

    #[test]
    fn what_does_not_read_says_why() {
        assert!(parse("").is_err());
        assert!(
            parse("Right Opshun")
                .expect_err("no")
                .contains("utter keys")
        );
        assert!(
            parse("K + Cmd")
                .expect_err("no")
                .contains("before the last key")
        );
    }

    #[test]
    fn every_name_reads_back_on_both_oses() {
        for os in [Os::Mac, Os::Windows] {
            for name in all_names(os) {
                let binding = parse(&name).unwrap_or_else(|e| panic!("{name}: {e}"));
                let written = super::name(&binding, os).unwrap_or_else(|| panic!("{name}"));
                assert_eq!(parse(&written), Ok(binding), "{name} written {written}");
            }
            // A modifier named without a side, as the shortcut's own key, is its left one.
            assert_eq!(
                super::name(&parse("Cmd").expect("reads"), os).map(|n| n.starts_with("Left")),
                Some(true)
            );
        }
    }

    #[test]
    fn bindings_go_to_names_and_back() {
        let modifiers = [
            "",
            "Ctrl + ",
            "Left Cmd + Shift + ",
            "Right Option + Left Shift + ",
        ];
        for os in [Os::Mac, Os::Windows] {
            for prefix in modifiers {
                for (code, _) in KEY_LABELS {
                    let binding = Binding {
                        key_code: *code,
                        ..parse(&format!("{prefix}A")).expect("reads")
                    };
                    let text = name(&binding, os).unwrap_or_else(|| panic!("{binding:?}"));
                    assert_eq!(parse(&text), Ok(binding.normalized()), "{text}");
                }
            }
        }
        assert_eq!(
            name(&parse("Ctrl + Right Alt").expect("reads"), Os::Windows).as_deref(),
            Some("Ctrl + Right Alt")
        );
        assert_eq!(
            name(&parse("Ctrl + Right Alt").expect("reads"), Os::Mac).as_deref(),
            Some("Ctrl + Right Option")
        );
    }

    #[test]
    fn a_binding_loose_about_extra_modifiers_has_no_name() {
        // The default hold key and a plain Cmd+K: either side, any other modifier allowed.
        assert_eq!(name(&Binding::modifier_key(61), Os::Mac), None);
        assert_eq!(name(&Binding::key(40, Modifiers::COMMAND), Os::Mac), None);
        assert_eq!(name(&Binding::DISABLED, Os::Mac).as_deref(), Some(OFF));
    }
}
