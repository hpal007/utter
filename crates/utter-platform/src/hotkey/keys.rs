//! Translation between `handy-keys` (the key listener) and `utter_core::shortcuts`: keys and
//! modifiers to key codes, and bindings to hotkeys.

use handy_keys::{Hotkey, Key, Modifiers as Sides};
use utter_core::shortcuts::binding::{
    Binding, Kind, Modifiers, codes, logical_modifier, matching_modifier_key_codes,
};

/// Each key and its code: the macOS virtual key code on every OS, so bindings mean the same
/// everywhere, or a code from 0x100 for keys macOS has none for
/// (`utter_core::shortcuts::binding::KEY_LABELS`).
const KEYS: &[(Key, u16)] = &[
    (Key::A, 0),
    (Key::S, 1),
    (Key::D, 2),
    (Key::F, 3),
    (Key::H, 4),
    (Key::G, 5),
    (Key::Z, 6),
    (Key::X, 7),
    (Key::C, 8),
    (Key::V, 9),
    (Key::Section, 10),
    (Key::B, 11),
    (Key::Q, 12),
    (Key::W, 13),
    (Key::E, 14),
    (Key::R, 15),
    (Key::Y, 16),
    (Key::T, 17),
    (Key::Num1, 18),
    (Key::Num2, 19),
    (Key::Num3, 20),
    (Key::Num4, 21),
    (Key::Num6, 22),
    (Key::Num5, 23),
    (Key::Equal, 24),
    (Key::Num9, 25),
    (Key::Num7, 26),
    (Key::Minus, 27),
    (Key::Num8, 28),
    (Key::Num0, 29),
    (Key::RightBracket, 30),
    (Key::O, 31),
    (Key::U, 32),
    (Key::LeftBracket, 33),
    (Key::I, 34),
    (Key::P, 35),
    (Key::Return, 36),
    (Key::L, 37),
    (Key::J, 38),
    (Key::Quote, 39),
    (Key::K, 40),
    (Key::Semicolon, 41),
    (Key::Backslash, 42),
    (Key::Comma, 43),
    (Key::Slash, 44),
    (Key::N, 45),
    (Key::M, 46),
    (Key::Period, 47),
    (Key::Tab, 48),
    (Key::Space, 49),
    (Key::Grave, 50),
    (Key::Delete, 51),
    (Key::Escape, 53),
    (Key::CapsLock, 57),
    (Key::F17, 64),
    (Key::KeypadDecimal, 65),
    (Key::KeypadMultiply, 67),
    (Key::KeypadPlus, 69),
    (Key::KeypadClear, 71),
    (Key::KeypadDivide, 75),
    (Key::KeypadEnter, 76),
    (Key::KeypadMinus, 78),
    (Key::F18, 79),
    (Key::F19, 80),
    (Key::KeypadEquals, 81),
    (Key::Keypad0, 82),
    (Key::Keypad1, 83),
    (Key::Keypad2, 84),
    (Key::Keypad3, 85),
    (Key::Keypad4, 86),
    (Key::Keypad5, 87),
    (Key::Keypad6, 88),
    (Key::Keypad7, 89),
    (Key::F20, 90),
    (Key::Keypad8, 91),
    (Key::Keypad9, 92),
    (Key::JisYen, 93),
    (Key::JisUnderscore, 94),
    (Key::KeypadComma, 95),
    (Key::F5, 96),
    (Key::F6, 97),
    (Key::F7, 98),
    (Key::F3, 99),
    (Key::F8, 100),
    (Key::F9, 101),
    (Key::JisEisu, 102),
    (Key::F11, 103),
    (Key::JisKana, 104),
    (Key::F13, 105),
    (Key::F16, 106),
    (Key::F14, 107),
    (Key::F10, 109),
    (Key::ContextMenu, 110),
    (Key::F12, 111),
    (Key::F15, 113),
    (Key::Insert, 114),
    (Key::Home, 115),
    (Key::PageUp, 116),
    (Key::ForwardDelete, 117),
    (Key::F4, 118),
    (Key::End, 119),
    (Key::F2, 120),
    (Key::PageDown, 121),
    (Key::F1, 122),
    (Key::LeftArrow, 123),
    (Key::RightArrow, 124),
    (Key::DownArrow, 125),
    (Key::UpArrow, 126),
    (Key::Dictation, 176),
    (Key::F21, 0x100),
    (Key::F22, 0x101),
    (Key::F23, 0x102),
    (Key::F24, 0x103),
    (Key::Pause, 0x104),
    (Key::ScrollLock, 0x105),
    (Key::NumLock, 0x106),
    (Key::PrintScreen, 0x107),
    (Key::PlayPause, 0x108),
    (Key::Stop, 0x109),
    (Key::PrevTrack, 0x10A),
    (Key::NextTrack, 0x10B),
];

/// Each side-specific modifier and its key code; Fn has only one side.
pub(crate) const SIDES: [(Sides, u16); 9] = [
    (Sides::CMD_LEFT, codes::COMMAND),
    (Sides::CMD_RIGHT, codes::RIGHT_COMMAND),
    (Sides::SHIFT_LEFT, codes::SHIFT),
    (Sides::SHIFT_RIGHT, codes::RIGHT_SHIFT),
    (Sides::CTRL_LEFT, codes::CONTROL),
    (Sides::CTRL_RIGHT, codes::RIGHT_CONTROL),
    (Sides::OPT_LEFT, codes::OPTION),
    (Sides::OPT_RIGHT, codes::RIGHT_OPTION),
    (Sides::FN, codes::FUNCTION),
];

/// A key's code; mouse buttons have none.
pub fn key_code(key: Key) -> Option<u16> {
    KEYS.iter().find(|(k, _)| *k == key).map(|(_, c)| *c)
}

/// The key with this code.
pub fn key_for(code: u16) -> Option<Key> {
    KEYS.iter().find(|(_, c)| *c == code).map(|(k, _)| *k)
}

/// The code of one side modifier (or Fn).
pub fn modifier_code(side: Sides) -> Option<u16> {
    SIDES.iter().find(|(s, _)| *s == side).map(|(_, c)| *c)
}

/// The key codes of the side modifiers in `held`, without Fn (macOS carries it in key events'
/// flags).
pub fn side_codes(held: Sides) -> std::collections::BTreeSet<u16> {
    SIDES
        .iter()
        .filter(|(s, c)| *c != codes::FUNCTION && held.contains(*s))
        .map(|(_, c)| *c)
        .collect()
}

/// The `handy-keys` modifier bits a binding's modifiers ask for: a side where its exact codes
/// name one, both sides otherwise.
fn sides_for(families: Modifiers, exact: Option<&std::collections::BTreeSet<u16>>) -> Sides {
    let groups = [
        (
            Modifiers::COMMAND,
            Sides::CMD,
            [codes::COMMAND, codes::RIGHT_COMMAND],
        ),
        (
            Modifiers::CONTROL,
            Sides::CTRL,
            [codes::CONTROL, codes::RIGHT_CONTROL],
        ),
        (
            Modifiers::OPTION,
            Sides::OPT,
            [codes::OPTION, codes::RIGHT_OPTION],
        ),
        (
            Modifiers::SHIFT,
            Sides::SHIFT,
            [codes::SHIFT, codes::RIGHT_SHIFT],
        ),
    ];
    let mut sides = Sides::empty();
    for (family, both, keys) in groups {
        let named: Vec<u16> = keys
            .iter()
            .copied()
            .filter(|k| exact.is_some_and(|e| e.contains(k)))
            .collect();
        if named.len() == 1 {
            sides |= modifier_sides(named[0]);
        } else if !named.is_empty() || families.contains(family) {
            sides |= both;
        }
    }
    if families.contains(Modifiers::FUNCTION) || exact.is_some_and(|e| e.contains(&codes::FUNCTION))
    {
        sides |= Sides::FN;
    }
    sides
}

fn modifier_sides(code: u16) -> Sides {
    SIDES
        .iter()
        .find(|(_, c)| *c == code)
        .map_or(Sides::empty(), |(s, _)| *s)
}

/// The hotkeys `handy-keys` consumes for `binding`; none when it is off or names a key it cannot
/// hear.
pub fn hotkeys_for(binding: &Binding) -> Vec<Hotkey> {
    let base = match binding.kind {
        Kind::Disabled => return Vec::new(),
        Kind::Key => {
            let Some(key) = key_for(binding.key_code) else {
                return Vec::new();
            };
            Hotkey {
                modifiers: sides_for(binding.modifiers, binding.exact_modifier_key_codes.as_ref()),
                key: Some(key),
            }
        }
        Kind::ModifierKey => {
            // Its own family is its key's side: both sides would block either key alone.
            let own = logical_modifier(binding.key_code).unwrap_or_default();
            let mut modifiers = binding.modifiers;
            modifiers.remove(own);
            let exact = binding.exact_modifier_key_codes.as_ref().map(|codes| {
                codes
                    .difference(&matching_modifier_key_codes(own))
                    .copied()
                    .collect()
            });
            Hotkey {
                modifiers: sides_for(modifiers, exact.as_ref()) | modifier_sides(binding.key_code),
                key: None,
            }
        }
    };
    let mut all = vec![base];
    if cfg!(target_os = "macos") && base.key.is_some_and(carries_fn) {
        let with_fn: Vec<Hotkey> = all
            .iter()
            .filter(|h| !h.modifiers.contains(Sides::FN))
            .map(|h| Hotkey {
                modifiers: h.modifiers | Sides::FN,
                key: h.key,
            })
            .collect();
        all.extend(with_fn);
    }
    all
}

/// Whether macOS sets the Fn flag on `key`'s events (function keys, arrows, Home, End, Page
/// Up and Down, Forward Delete). `handy-keys` matches modifiers exactly, so these keys need a
/// second hotkey with Fn.
fn carries_fn(key: Key) -> bool {
    matches!(
        key,
        Key::F1
            | Key::F2
            | Key::F3
            | Key::F4
            | Key::F5
            | Key::F6
            | Key::F7
            | Key::F8
            | Key::F9
            | Key::F10
            | Key::F11
            | Key::F12
            | Key::F13
            | Key::F14
            | Key::F15
            | Key::F16
            | Key::F17
            | Key::F18
            | Key::F19
            | Key::F20
            | Key::LeftArrow
            | Key::RightArrow
            | Key::UpArrow
            | Key::DownArrow
            | Key::Home
            | Key::End
            | Key::PageUp
            | Key::PageDown
            | Key::ForwardDelete
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_has_one_code_and_a_name() {
        let mut seen = std::collections::BTreeSet::new();
        for (key, code) in KEYS {
            assert!(seen.insert(*code), "{key:?} shares code {code}");
            assert!(
                utter_core::shortcuts::binding::KEY_LABELS
                    .iter()
                    .any(|(c, _)| c == code),
                "{key:?} has no name"
            );
        }
    }

    #[test]
    fn hotkeys_follow_the_binding() {
        let right_option = Binding::modifier_key(codes::RIGHT_OPTION);
        assert_eq!(
            hotkeys_for(&right_option),
            [Hotkey {
                modifiers: Sides::OPT_RIGHT,
                key: None
            }]
        );
        let toggle =
            Binding::modifier_key(codes::RIGHT_OPTION).with_added_modifiers(Modifiers::COMMAND);
        assert_eq!(
            hotkeys_for(&toggle)[0].modifiers,
            Sides::OPT_RIGHT | Sides::CMD
        );
        let both =
            utter_core::shortcuts::key_names::parse("Left Option + Right Option").expect("reads");
        assert_eq!(hotkeys_for(&both)[0].modifiers, Sides::OPT_RIGHT);
        let recorded = Binding::key(44, Modifiers::OPTION).with_exact(&[codes::RIGHT_OPTION]);
        assert_eq!(
            hotkeys_for(&recorded),
            [Hotkey {
                modifiers: Sides::OPT_RIGHT,
                key: Some(Key::Slash)
            }]
        );
        assert!(hotkeys_for(&Binding::DISABLED).is_empty());
    }

    /// macOS flags a function key as Fn, so the blocked set also names it with Fn; otherwise
    /// the shortcut would fire and the key would still reach the app.
    #[test]
    fn keys_the_mac_flags_as_fn_are_blocked_with_fn_too() {
        let f5 = Binding::key(96, Modifiers::OPTION);
        let blocked = hotkeys_for(&f5);
        let plain = Hotkey {
            modifiers: Sides::OPT,
            key: Some(Key::F5),
        };
        assert!(blocked.contains(&plain));
        let with_fn = Hotkey {
            modifiers: Sides::OPT | Sides::FN,
            key: Some(Key::F5),
        };
        assert_eq!(blocked.contains(&with_fn), cfg!(target_os = "macos"));
        let letter = hotkeys_for(&Binding::key(44, Modifiers::OPTION));
        assert_eq!(letter.len(), 1);
    }
}
