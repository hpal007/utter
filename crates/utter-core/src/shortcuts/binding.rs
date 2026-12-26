//! A shortcut binding: a key or a modifier key, the modifiers held with it, and which sides of
//! those modifiers it requires. Key codes are macOS virtual key codes on both OSes, so a stored
//! binding means the same key everywhere.

use std::collections::BTreeSet;

/// The modifier families, as the stored bit set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub struct Modifiers(pub u8);

impl Modifiers {
    pub const NONE: Self = Self(0);
    /// Command on macOS, the Windows key on Windows.
    pub const COMMAND: Self = Self(1 << 0);
    pub const CONTROL: Self = Self(1 << 1);
    /// Option on macOS, Alt on Windows.
    pub const OPTION: Self = Self(1 << 2);
    pub const SHIFT: Self = Self(1 << 3);
    pub const FUNCTION: Self = Self(1 << 4);

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }

    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

/// What a binding is bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Kind {
    /// Off.
    #[default]
    Disabled,
    /// A key, with or without modifiers.
    Key,
    /// A modifier key on its own, such as Right Option, with or without other modifiers.
    ModifierKey,
}

impl Kind {
    /// The stored name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Key => "key",
            Self::ModifierKey => "modifierKey",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "disabled" => Some(Self::Disabled),
            "key" => Some(Self::Key),
            "modifierKey" => Some(Self::ModifierKey),
            _ => None,
        }
    }
}

/// The OS whose names a binding is shown with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Mac,
    Windows,
}

/// The modifier keys' codes, and a few other keys'.
pub mod codes {
    pub const RIGHT_COMMAND: u16 = 54;
    pub const COMMAND: u16 = 55;
    pub const SHIFT: u16 = 56;
    pub const OPTION: u16 = 58;
    pub const CONTROL: u16 = 59;
    pub const RIGHT_SHIFT: u16 = 60;
    pub const RIGHT_OPTION: u16 = 61;
    pub const RIGHT_CONTROL: u16 = 62;
    pub const FUNCTION: u16 = 63;
    pub const RETURN: u16 = 36;
    pub const KEYPAD_ENTER: u16 = 76;
    pub const ESCAPE: u16 = 53;
    pub const F5: u16 = 96;
    /// S on a Mac keyboard: the note pop-up's ⌥S.
    pub const S: u16 = 1;
}

/// Every modifier key's code.
pub const MODIFIER_KEY_CODES: [u16; 9] = [54, 55, 56, 58, 59, 60, 61, 62, 63];

/// The order modifier keys are named in.
const MODIFIER_DISPLAY_ORDER: [u16; 9] = [55, 54, 59, 62, 58, 61, 56, 60, 63];

/// Each family and its keys, for exact matching.
const MATCH_SPECS: [(Modifiers, &[u16]); 5] = [
    (Modifiers::COMMAND, &[54, 55]),
    (Modifiers::CONTROL, &[59, 62]),
    (Modifiers::OPTION, &[58, 61]),
    (Modifiers::SHIFT, &[56, 60]),
    (Modifiers::FUNCTION, &[63]),
];

/// A shortcut binding; its display text is derived from it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Binding {
    pub key_code: u16,
    pub modifiers: Modifiers,
    pub kind: Kind,
    /// The modifier keys, by side, that must be the ones held; `None` accepts either side.
    pub exact_modifier_key_codes: Option<BTreeSet<u16>>,
}

impl Binding {
    /// Off.
    pub const DISABLED: Self = Self {
        key_code: 0,
        modifiers: Modifiers::NONE,
        kind: Kind::Disabled,
        exact_modifier_key_codes: None,
    };

    /// A key with these modifiers, either side.
    pub fn key(key_code: u16, modifiers: Modifiers) -> Self {
        Self {
            key_code,
            modifiers,
            kind: Kind::Key,
            exact_modifier_key_codes: None,
        }
    }

    /// A modifier key on its own.
    pub fn modifier_key(key_code: u16) -> Self {
        Self {
            key_code,
            modifiers: Modifiers::NONE,
            kind: Kind::ModifierKey,
            exact_modifier_key_codes: None,
        }
    }

    pub fn with_exact(mut self, codes: &[u16]) -> Self {
        self.exact_modifier_key_codes = Some(codes.iter().copied().collect());
        self
    }

    pub fn is_disabled(&self) -> bool {
        self.kind == Kind::Disabled
    }

    /// The identity text: `kind:keyCode:modifiers:custom:exact,codes`.
    pub fn id(&self) -> String {
        let exact = ordered_exact(
            self.exact_modifier_key_codes
                .as_ref()
                .unwrap_or(&BTreeSet::new()),
        )
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(",");
        format!(
            "{}:{}:{}:custom:{exact}",
            self.kind.as_str(),
            self.key_code,
            self.modifiers.0
        )
    }

    /// How many modifiers it names; the more specific binding wins a tie.
    pub fn specificity_score(&self) -> usize {
        self.modifier_display_names(Os::Mac).len()
    }

    /// Whether it uses Fn.
    pub fn uses_fn_key(&self) -> bool {
        !self.is_disabled()
            && (self.key_code == codes::FUNCTION || self.modifiers.contains(Modifiers::FUNCTION))
    }

    /// With `extra` added to its modifiers, keeping its sides.
    pub fn with_added_modifiers(&self, extra: Modifiers) -> Self {
        if self.is_disabled() {
            return self.clone();
        }
        let exact = match &self.exact_modifier_key_codes {
            Some(codes) if !codes.is_empty() => {
                let mut all = codes.clone();
                all.extend(exact_codes_preserving_sides(extra));
                normalized_exact(Some(&all))
            }
            other => other.clone(),
        };
        Self {
            key_code: self.key_code,
            modifiers: self.modifiers.union(extra),
            kind: self.kind,
            exact_modifier_key_codes: exact,
        }
    }

    /// With exact codes that are not modifier keys dropped and the modifiers the rest imply
    /// added.
    pub fn normalized(&self) -> Self {
        let exact = normalized_exact(self.exact_modifier_key_codes.as_ref());
        let mut extra_codes = exact.clone().unwrap_or_default();
        if self.kind == Kind::ModifierKey {
            extra_codes.remove(&self.key_code);
        }
        let modifiers = self.modifiers.union(modifiers_for(&extra_codes));
        Self {
            key_code: self.key_code,
            modifiers,
            kind: self.kind,
            exact_modifier_key_codes: exact,
        }
    }

    /// Whether both would fire on one press, at the same specificity.
    pub fn conflicts(&self, other: &Self) -> bool {
        if self.is_disabled() || other.is_disabled() {
            return false;
        }
        if self.kind != other.kind || self.key_code != other.key_code {
            return false;
        }
        let ordered: Vec<u16> = MODIFIER_KEY_CODES.to_vec();
        for mask in 0..(1u32 << ordered.len()) {
            let pressed: BTreeSet<u16> = ordered
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, c)| *c)
                .collect();
            if self.is_active(&pressed)
                && other.is_active(&pressed)
                && self.specificity_score() == other.specificity_score()
            {
                return true;
            }
        }
        false
    }

    fn is_active(&self, pressed: &BTreeSet<u16>) -> bool {
        if !self.modifiers_are_active(pressed) {
            return false;
        }
        match self.kind {
            Kind::Disabled => false,
            Kind::Key => true,
            Kind::ModifierKey => pressed.contains(&self.key_code),
        }
    }

    /// The modifiers' names, in display order, sides named where they are exact.
    pub fn modifier_display_names(&self, os: Os) -> Vec<String> {
        let exact = self.displayed_exact();
        modifier_display_names(self.modifiers, exact.as_ref(), os)
    }

    /// The names of its keys, modifiers first; empty when off.
    pub fn tokens(&self, os: Os) -> Vec<String> {
        if self.is_disabled() {
            return Vec::new();
        }
        let mut names = self.modifier_display_names(os);
        let primary = match self.kind {
            Kind::ModifierKey => exact_modifier_label(self.key_code, os).map(str::to_owned),
            _ => None,
        };
        names.push(primary.unwrap_or_else(|| key_label(self.key_code, os)));
        names
    }

    /// Its keys joined, "Cmd ⌘ + K"; "Disabled" when off.
    pub fn display_name(&self, os: Os) -> String {
        if self.is_disabled() {
            return "Disabled".into();
        }
        self.tokens(os).join(" + ")
    }

    fn displayed_exact(&self) -> Option<BTreeSet<u16>> {
        let exact = self.exact_modifier_key_codes.as_ref()?;
        let mut filtered = exact.clone();
        if self.kind == Kind::ModifierKey {
            filtered.remove(&self.key_code);
        }
        normalized_exact(Some(&filtered))
    }

    /// Whether its modifiers are held.
    pub(crate) fn modifiers_are_active(&self, pressed: &BTreeSet<u16>) -> bool {
        if !modifiers_for(pressed).contains(self.modifiers) {
            return false;
        }
        match &self.exact_modifier_key_codes {
            None => true,
            Some(exact) => {
                exact_codes_match(pressed, exact)
                    && self
                        .paired_side()
                        .is_none_or(|side| pressed.contains(&side))
            }
        }
    }

    /// The other side of a modifier key's own family when it is named too ("Left Option +
    /// Right Option"), which must then be held with it.
    fn paired_side(&self) -> Option<u16> {
        if self.kind != Kind::ModifierKey {
            return None;
        }
        let family = logical_modifier(self.key_code)?;
        let exact = self.exact_modifier_key_codes.as_ref()?;
        let (_, keys) = MATCH_SPECS.iter().find(|(f, _)| *f == family)?;
        keys.iter()
            .copied()
            .find(|c| *c != self.key_code && exact.contains(c))
    }

    /// The bare modifier key just pressed as a binding, with the other held modifiers as exact
    /// sides; `None` unless it is held, or when it is alone and `allow_bare` is false (the
    /// recorder).
    pub fn from_modifier_key_code(
        key_code: u16,
        pressed: &BTreeSet<u16>,
        allow_bare: bool,
    ) -> Option<Self> {
        let primary = logical_modifier(key_code)?;
        let active = modifiers_for(pressed);
        if !active.contains(primary) {
            return None;
        }
        let mut extra = active;
        extra.remove(primary);
        if !allow_bare && extra.is_empty() {
            return None;
        }
        Some(Self {
            key_code,
            modifiers: extra,
            kind: Kind::ModifierKey,
            exact_modifier_key_codes: normalized_exact(Some(pressed)),
        })
    }

    /// A key pressed with the held modifiers as a binding; `None` for a modifier key or Escape,
    /// which cancels the recorder.
    pub fn from_key(key_code: u16, pressed: &BTreeSet<u16>) -> Option<Self> {
        if MODIFIER_KEY_CODES.contains(&key_code) || key_code == codes::ESCAPE {
            return None;
        }
        Some(Self {
            key_code,
            modifiers: modifiers_for(pressed),
            kind: Kind::Key,
            exact_modifier_key_codes: normalized_exact(Some(pressed)),
        })
    }
}

/// The family a modifier key belongs to.
pub fn logical_modifier(key_code: u16) -> Option<Modifiers> {
    match key_code {
        54 | 55 => Some(Modifiers::COMMAND),
        59 | 62 => Some(Modifiers::CONTROL),
        58 | 61 => Some(Modifiers::OPTION),
        56 | 60 => Some(Modifiers::SHIFT),
        63 => Some(Modifiers::FUNCTION),
        _ => None,
    }
}

/// The families of the held modifier keys.
pub fn modifiers_for(pressed: &BTreeSet<u16>) -> Modifiers {
    pressed
        .iter()
        .filter_map(|c| logical_modifier(*c))
        .fold(Modifiers::NONE, Modifiers::union)
}

/// Both sides of each family in `modifiers`.
pub fn exact_codes_preserving_sides(modifiers: Modifiers) -> BTreeSet<u16> {
    MATCH_SPECS
        .iter()
        .filter(|(family, _)| modifiers.contains(*family))
        .flat_map(|(_, keys)| keys.iter().copied())
        .collect()
}

/// The modifier keys of the families in `modifiers`.
pub fn matching_modifier_key_codes(modifiers: Modifiers) -> BTreeSet<u16> {
    MODIFIER_KEY_CODES
        .iter()
        .copied()
        .filter(|c| logical_modifier(*c).is_some_and(|m| modifiers.contains(m)))
        .collect()
}

/// Only the modifier keys of `codes`; `None` when none is left.
pub fn normalized_exact(codes: Option<&BTreeSet<u16>>) -> Option<BTreeSet<u16>> {
    let kept: BTreeSet<u16> = codes?
        .iter()
        .copied()
        .filter(|c| MODIFIER_KEY_CODES.contains(c))
        .collect();
    (!kept.is_empty()).then_some(kept)
}

fn ordered_exact(codes: &BTreeSet<u16>) -> Vec<u16> {
    MODIFIER_DISPLAY_ORDER
        .iter()
        .copied()
        .filter(|c| codes.contains(c))
        .collect()
}

/// Whether the held modifier keys are the exact ones, family by family; a family with both
/// sides exact takes either.
pub fn exact_codes_match(pressed: &BTreeSet<u16>, exact: &BTreeSet<u16>) -> bool {
    let exact = normalized_exact(Some(exact)).unwrap_or_default();
    for (_, keys) in MATCH_SPECS {
        let keys: BTreeSet<u16> = keys.iter().copied().collect();
        let exact_keys: BTreeSet<u16> = exact.intersection(&keys).copied().collect();
        let pressed_keys: BTreeSet<u16> = pressed.intersection(&keys).copied().collect();
        if exact_keys.is_empty() {
            if !pressed_keys.is_empty() {
                return false;
            }
            continue;
        }
        if exact_keys.len() == keys.len() {
            if pressed_keys.is_empty() || !pressed_keys.is_subset(&exact_keys) {
                return false;
            }
        } else if pressed_keys != exact_keys {
            return false;
        }
    }
    true
}

/// A modifier key's own name on `os`.
pub fn exact_modifier_label(key_code: u16, os: Os) -> Option<&'static str> {
    let mac = match key_code {
        55 => "Cmd \u{2318}",
        54 => "Right Cmd \u{2318}",
        59 => "Ctrl \u{2303}",
        62 => "Right Ctrl \u{2303}",
        58 => "Option \u{2325}",
        61 => "Right Option \u{2325}",
        56 => "Shift \u{21E7}",
        60 => "Right Shift \u{21E7}",
        63 => "Fn",
        _ => return None,
    };
    Some(match os {
        Os::Mac => mac,
        Os::Windows => match key_code {
            55 => "Win",
            54 => "Right Win",
            59 => "Ctrl",
            62 => "Right Ctrl",
            58 => "Alt",
            61 => "Right Alt",
            56 => "Shift",
            60 => "Right Shift",
            _ => "Fn",
        },
    })
}

/// A family, its name, and each side's code and name.
type DisplaySpec = (Modifiers, &'static str, [(u16, &'static str); 2]);

/// A family's name, and each side's.
fn display_specs(os: Os) -> [DisplaySpec; 4] {
    match os {
        Os::Mac => [
            (
                Modifiers::COMMAND,
                "Cmd \u{2318}",
                [(55, "Cmd \u{2318}"), (54, "Right Cmd \u{2318}")],
            ),
            (
                Modifiers::CONTROL,
                "Ctrl \u{2303}",
                [(59, "Ctrl \u{2303}"), (62, "Right Ctrl \u{2303}")],
            ),
            (
                Modifiers::OPTION,
                "Option \u{2325}",
                [(58, "Option \u{2325}"), (61, "Right Option \u{2325}")],
            ),
            (
                Modifiers::SHIFT,
                "Shift \u{21E7}",
                [(56, "Shift \u{21E7}"), (60, "Right Shift \u{21E7}")],
            ),
        ],
        Os::Windows => [
            (Modifiers::COMMAND, "Win", [(55, "Win"), (54, "Right Win")]),
            (
                Modifiers::CONTROL,
                "Ctrl",
                [(59, "Ctrl"), (62, "Right Ctrl")],
            ),
            (Modifiers::OPTION, "Alt", [(58, "Alt"), (61, "Right Alt")]),
            (
                Modifiers::SHIFT,
                "Shift",
                [(56, "Shift"), (60, "Right Shift")],
            ),
        ],
    }
}

/// The names of `modifiers`, sides named where `exact` names one side.
pub fn modifier_display_names(
    modifiers: Modifiers,
    exact: Option<&BTreeSet<u16>>,
    os: Os,
) -> Vec<String> {
    let exact = normalized_exact(exact).unwrap_or_default();
    let mut names = Vec::new();
    for (family, generic, sides) in display_specs(os) {
        let both = sides.iter().all(|(c, _)| exact.contains(c));
        if both {
            names.push(generic.to_owned());
            continue;
        }
        let named: Vec<String> = sides
            .iter()
            .filter(|(c, _)| exact.contains(c))
            .map(|(_, n)| (*n).to_owned())
            .collect();
        if !named.is_empty() {
            names.extend(named);
        } else if modifiers.contains(family) {
            names.push(generic.to_owned());
        }
    }
    if modifiers.contains(Modifiers::FUNCTION) || exact.contains(&codes::FUNCTION) {
        names.push(fn_label(os).to_owned());
    }
    names
}

fn fn_label(os: Os) -> &'static str {
    match os {
        Os::Mac => "Fn \u{1F310}",
        Os::Windows => "Fn",
    }
}

/// A key's name on its keycap.
pub fn key_label(key_code: u16, os: Os) -> String {
    if let Some(name) = exact_modifier_label(key_code, os) {
        return name.to_owned();
    }
    KEY_LABELS
        .iter()
        .find(|(code, _)| *code == key_code)
        .map_or_else(|| format!("Key {key_code}"), |(_, name)| (*name).to_owned())
}

/// Every key Utter names: the special keys and function keys, the letters, the keypad,
/// and the keys macOS has no code for, numbered from 0x100.
pub const KEY_LABELS: &[(u16, &str)] = &[
    (0, "A"),
    (11, "B"),
    (8, "C"),
    (2, "D"),
    (14, "E"),
    (3, "F"),
    (5, "G"),
    (4, "H"),
    (34, "I"),
    (38, "J"),
    (40, "K"),
    (37, "L"),
    (46, "M"),
    (45, "N"),
    (31, "O"),
    (35, "P"),
    (12, "Q"),
    (15, "R"),
    (1, "S"),
    (17, "T"),
    (32, "U"),
    (9, "V"),
    (13, "W"),
    (7, "X"),
    (16, "Y"),
    (6, "Z"),
    (18, "1"),
    (19, "2"),
    (20, "3"),
    (21, "4"),
    (23, "5"),
    (22, "6"),
    (26, "7"),
    (28, "8"),
    (25, "9"),
    (29, "0"),
    (27, "-"),
    (24, "="),
    (33, "["),
    (30, "]"),
    (42, "\\"),
    (41, ";"),
    (39, "'"),
    (43, ","),
    (47, "."),
    (44, "/"),
    (50, "`"),
    (10, "\u{00A7}"),
    (36, "\u{21A9}"),
    (48, "\u{21E5}"),
    (49, "Space"),
    (51, "\u{232B}"),
    (53, "Esc"),
    (117, "Del"),
    (114, "Insert"),
    (123, "\u{2190}"),
    (124, "\u{2192}"),
    (125, "\u{2193}"),
    (126, "\u{2191}"),
    (115, "Home"),
    (119, "End"),
    (116, "Pg Up"),
    (121, "Pg Down"),
    (122, "F1"),
    (120, "F2"),
    (99, "F3"),
    (118, "F4"),
    (96, "F5"),
    (97, "F6"),
    (98, "F7"),
    (100, "F8"),
    (101, "F9"),
    (109, "F10"),
    (103, "F11"),
    (111, "F12"),
    (105, "F13"),
    (107, "F14"),
    (113, "F15"),
    (106, "F16"),
    (64, "F17"),
    (79, "F18"),
    (80, "F19"),
    (90, "F20"),
    (82, "Keypad 0"),
    (83, "Keypad 1"),
    (84, "Keypad 2"),
    (85, "Keypad 3"),
    (86, "Keypad 4"),
    (87, "Keypad 5"),
    (88, "Keypad 6"),
    (89, "Keypad 7"),
    (91, "Keypad 8"),
    (92, "Keypad 9"),
    (65, "Keypad ."),
    (67, "Keypad *"),
    (69, "Keypad +"),
    (71, "Clear"),
    (75, "Keypad /"),
    (76, "Enter"),
    (78, "Keypad -"),
    (81, "Keypad ="),
    (95, "Keypad ,"),
    (93, "\u{00A5}"),
    (94, "_"),
    (102, "Eisu"),
    (104, "Kana"),
    (57, "Caps Lock"),
    (110, "Menu"),
    (176, "Dictation"),
    (0x100, "F21"),
    (0x101, "F22"),
    (0x102, "F23"),
    (0x103, "F24"),
    (0x104, "Pause"),
    (0x105, "Scroll Lock"),
    (0x106, "Num Lock"),
    (0x107, "Print Screen"),
    (0x108, "Play"),
    (0x109, "Stop"),
    (0x10A, "Previous"),
    (0x10B, "Next"),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn set(codes: &[u16]) -> BTreeSet<u16> {
        codes.iter().copied().collect()
    }

    #[test]
    fn exact_modifier_matching() {
        assert!(exact_codes_match(&set(&[54]), &set(&[54, 55])));
        assert!(exact_codes_match(&set(&[55]), &set(&[54, 55])));
        assert!(!exact_codes_match(&set(&[55, 56]), &set(&[55])));
    }

    #[test]
    fn normalization_and_identity() {
        let stored = Binding::key(96, Modifiers::NONE).with_exact(&[999, 61]);
        let normalized = stored.normalized();
        assert_eq!(normalized.exact_modifier_key_codes, Some(set(&[61])));
        assert_eq!(normalized.modifiers, Modifiers::OPTION);
        let first =
            Binding::key(96, Modifiers::COMMAND.union(Modifiers::OPTION)).with_exact(&[55, 58]);
        let second =
            Binding::key(96, Modifiers::OPTION.union(Modifiers::COMMAND)).with_exact(&[58, 55]);
        assert_eq!(first.id(), second.id());
    }

    #[test]
    fn conflicts() {
        let first = Binding::key(96, Modifiers::COMMAND);
        let same = Binding::key(96, Modifiers::COMMAND);
        let different = Binding::key(97, Modifiers::COMMAND);
        assert!(first.conflicts(&same));
        assert!(same.conflicts(&first));
        assert!(!first.conflicts(&different));
        assert!(!first.conflicts(&Binding::DISABLED));
    }

    #[test]
    fn both_sides_of_a_modifier_key_mean_both_held() {
        let both = crate::shortcuts::key_names::parse("Left Option + Right Option").expect("reads");
        assert!(!both.is_active(&set(&[codes::RIGHT_OPTION])));
        assert!(!both.is_active(&set(&[codes::OPTION])));
        assert!(both.is_active(&set(&[codes::OPTION, codes::RIGHT_OPTION])));
        let recorded =
            Binding::from_modifier_key_code(61, &set(&[58, 61]), true).expect("recorded");
        assert_eq!(recorded.normalized(), both);
        // With the default hold on Right Option, Right Option alone starts only the hold.
        let hold = Binding::modifier_key(codes::RIGHT_OPTION);
        assert!(hold.is_active(&set(&[codes::RIGHT_OPTION])));
        assert!(!both.conflicts(&hold));
    }

    #[test]
    fn names_follow_the_os() {
        let right_option = Binding::modifier_key(61);
        assert_eq!(right_option.tokens(Os::Mac), ["Right Option \u{2325}"]);
        assert_eq!(right_option.tokens(Os::Windows), ["Right Alt"]);
        let toggle = Binding::modifier_key(63).with_added_modifiers(Modifiers::COMMAND);
        assert_eq!(toggle.display_name(Os::Mac), "Cmd \u{2318} + Fn");
        let recorded = Binding::from_key(44, &set(&[61])).expect("a key");
        assert_eq!(recorded.tokens(Os::Mac), ["Right Option \u{2325}", "/"]);
        assert_eq!(Binding::DISABLED.display_name(Os::Mac), "Disabled");
        assert!(Binding::DISABLED.tokens(Os::Mac).is_empty());
    }

    #[test]
    fn the_recorder_builds_bindings() {
        assert_eq!(
            Binding::from_modifier_key_code(61, &set(&[61]), false),
            None
        );
        let bare = Binding::from_modifier_key_code(61, &set(&[61]), true).expect("bare");
        assert_eq!(bare.kind, Kind::ModifierKey);
        assert_eq!(bare.modifiers, Modifiers::NONE);
        assert_eq!(bare.exact_modifier_key_codes, Some(set(&[61])));
        let with_shift = Binding::from_modifier_key_code(63, &set(&[63, 56]), true).expect("fn");
        assert_eq!(with_shift.modifiers, Modifiers::SHIFT);
        assert_eq!(with_shift.tokens(Os::Mac), ["Shift \u{21E7}", "Fn"]);
        assert_eq!(Binding::from_key(codes::ESCAPE, &set(&[])), None);
        assert_eq!(Binding::from_key(55, &set(&[55])), None);
    }
}
