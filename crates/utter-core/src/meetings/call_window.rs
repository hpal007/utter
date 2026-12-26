//! What a call app's window shows about who is talking, read from its Accessibility tree: who
//! is in the call, which of them the app marks as talking, and which is you. Only Microsoft
//! Teams (the new app on macOS) is read for now. Every rule fails towards reading nobody, so a
//! Teams that changes its window means "Speaker N", never a wrong name.
//!
//! The shapes of Teams' window come from Yogurt's notes on it (MIT, FrigadeHQ/yogurt,
//! `app/src/main/callNames/parse.ts`), checked against what Teams shows on a Mac.

/// One element of a window's tree, as the platform copies it out.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AxNode {
    pub role: String,
    pub subrole: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub value: Option<String>,
    /// `AXIdentifier`, or the page's element id (`AXDOMIdentifier`) in a web view.
    pub identifier: Option<String>,
    /// The page's CSS classes (`AXDOMClassList`) in a web view.
    pub classes: Vec<String>,
    pub children: Vec<AxNode>,
}

impl AxNode {
    /// Its words: description, title and value, those it has.
    fn texts(&self) -> impl Iterator<Item = &str> {
        [&self.description, &self.title, &self.value]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .filter(|t| !t.trim().is_empty())
    }

    /// Its label: the title, else the description.
    fn label(&self) -> &str {
        self.title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .or(self.description.as_deref())
            .unwrap_or_default()
    }
}

/// One window of a call app: its title and its tree.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AxWindow {
    pub title: Option<String>,
    pub tree: AxNode,
}

/// What one reading of a call window says.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CallReading {
    /// Who the app marks as talking now.
    pub talking: Vec<String>,
    /// Everyone the app shows in the call, you too.
    pub people: Vec<String>,
    /// You, when the app says which one you are.
    pub me: Option<String>,
}

impl CallReading {
    /// Who on the far side the call's sound is now, or `None` when it can't be told: the only
    /// other person in the call, or else the one other person marked as talking.
    pub fn far_speaker(&self) -> Option<String> {
        self.far_speaker_but(&[])
    }

    /// [`Self::far_speaker`], with the talking marks of `stuck` (names the window marks nearly
    /// all the time, see [`super::live_names`]) taken for no mark.
    pub fn far_speaker_but(&self, stuck: &[String]) -> Option<String> {
        let mine = |name: &str| self.me.as_deref().is_some_and(|me| same(me, name));
        let others = unique(self.people.iter().filter(|p| !mine(p)));
        let marked = unique(self.talking.iter().filter(|p| !mine(p)));
        // Someone marked who isn't among the people shown: the list is behind, so it is no proof
        // that the call has just one other person.
        let behind = marked.iter().any(|t| !others.iter().any(|o| same(o, t)));
        if others.len() == 1 && self.me.is_some() && !behind {
            return others.into_iter().next();
        }
        let talking: Vec<String> = marked
            .into_iter()
            .filter(|t| !stuck.iter().any(|s| same(s, t)))
            .collect();
        (talking.len() == 1)
            .then(|| talking.into_iter().next())
            .flatten()
    }
}

/// Two names alike in any case and spacing.
pub(crate) fn same(a: &str, b: &str) -> bool {
    fold(a) == fold(b)
}

fn fold(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Each name once, the first spelling kept, in order.
fn unique<'a>(names: impl Iterator<Item = &'a String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        if !out.iter().any(|o| same(o, name)) {
            out.push(name.clone());
        }
    }
    out
}

/// Words that make a text the window's own words, not a person: "Nobody", "You are speaking".
const NOT_A_PERSON: [&str; 12] = [
    "nobody",
    "no one",
    "everyone",
    "you",
    "speaking",
    "talking",
    "presenting",
    "muted",
    "unmuted",
    // Teams' badges for people from outside, alone (`teams::BADGES`).
    "external",
    "unfamiliar",
    "unverified",
];

/// Whether `text` can be a person's name as Teams shows it: 2 to 60 characters, a letter, no
/// digits or plus sign (a phone number, a count), at most five words, none of them the window's
/// own words ([`NOT_A_PERSON`]).
fn is_name(text: &str) -> bool {
    let count = text.chars().count();
    let folded = fold(text);
    (2..=60).contains(&count)
        && text.chars().any(char::is_alphabetic)
        && !text.chars().any(|c| c.is_ascii_digit() || c == '+')
        && text.split_whitespace().count() <= 5
        && !NOT_A_PERSON.contains(&folded.as_str())
        && !folded
            .split_whitespace()
            .any(|w| matches!(w, "speaking" | "talking" | "presenting"))
}

/// Microsoft Teams, the new app (`com.microsoft.teams2`) on macOS.
pub mod teams {
    use super::{AxNode, AxWindow, CallReading, is_name, same, unique};

    /// The bundle ids it reads.
    pub const APP_IDS: [&str; 2] = ["com.microsoft.teams2", "com.microsoft.teams"];

    /// The call window's hang-up button: only a window with it is a call.
    const HANG_UP: &str = "hangup-button";
    /// Buttons only a 1:1 call has: it has exactly one other person.
    const ONE_TO_ONE: [&str; 3] = [
        "hold-button",
        "transfer-button",
        "consultative-transfer-button",
    ];
    /// Where Teams draws menus and cards that open; never a tile.
    const POPUPS: &str = "fluent-default-layer-host";
    /// The class the last child of a video tile has while its person talks; it moves with the
    /// ring Teams draws around the speaker.
    pub const TALKING_CLASS: &str = "vdi-frame-occlusion";
    /// Bars whose menu items are commands, not tiles.
    const BARS: [&str; 2] = ["AXToolbar", "AXMenuBar"];
    /// Words Teams puts after a person to say they talk.
    const SAYS_TALKING: [&str; 4] = ["speaking", "talking", "active speaker", "now speaking"];
    /// The last words of every tile.
    const TILE_END: [&str; 2] = ["has context menu", "context menu is available"];
    /// How your own tile starts on a Mac.
    const MYSELF: &str = "myself video, ";
    /// What Teams puts in brackets after your own name.
    const SELF_TAGS: [&str; 2] = ["(you)", "(me)"];
    /// Roles Teams puts after a name in its tiles and roster.
    const ROLES: [&str; 9] = [
        "organizer",
        "co-organizer",
        "presenter",
        "attendee",
        "guest",
        "external",
        "host",
        "co-host",
        "interpreter",
    ];
    /// Badges Teams puts after the name of someone from outside the organisation, with or
    /// without brackets: "Irena Rego External unfamiliar", "Irena Rego Unverified".
    const BADGES: [&str; 3] = ["external", "unfamiliar", "unverified"];
    /// Names of the list that is the roster (the People panel).
    const ROSTER_NAMES: [&str; 5] = [
        "participants",
        "attendees",
        "people",
        "in this meeting",
        "meeting participants",
    ];

    /// What a tile says about mute.
    fn muted_word(field: &str) -> Option<bool> {
        match field {
            "muted" | "mic off" | "microphone off" | "mic is off" => Some(true),
            "unmuted" | "mic on" | "microphone on" | "mic is on" => Some(false),
            _ => None,
        }
    }

    /// The name with Teams' own tags taken off: in brackets, "(You)", "(Organizer)", "(Guest)";
    /// and its badges for people from outside, with or without brackets, "External",
    /// "unfamiliar", "Unverified".
    fn clean(name: &str) -> (String, bool) {
        let mut name = name
            .trim()
            .trim_end_matches([',', '.', ':', ';'])
            .trim()
            .to_owned();
        let mut me = false;
        loop {
            if let Some(open) = name.rfind('(').filter(|_| name.ends_with(')')) {
                let tag = name[open..].to_lowercase();
                let tag = tag.as_str();
                let inner = &tag[1..tag.len() - 1];
                let known = SELF_TAGS.contains(&tag)
                    || ROLES.iter().any(|r| tag == format!("({r})"))
                    || BADGES.contains(&inner);
                if !known {
                    break;
                }
                me |= SELF_TAGS.contains(&tag);
                name.truncate(open);
            } else {
                // A bare badge is a last word, never the whole name.
                let Some((rest, last)) = name.rsplit_once(char::is_whitespace) else {
                    break;
                };
                let last = last.trim_matches([',', '.', ':', ';']).to_lowercase();
                if !BADGES.contains(&last.as_str()) {
                    break;
                }
                name = rest.to_owned();
            }
            name = name.trim_end().trim_end_matches(',').trim_end().to_owned();
        }
        (name, me)
    }

    fn fields(label: &str) -> Vec<String> {
        label
            .split(',')
            .map(|f| f.trim().to_lowercase())
            .filter(|f| !f.is_empty())
            .collect()
    }

    /// A video tile's person.
    struct Tile {
        name: String,
        talking: bool,
        me: bool,
        /// `None` when the tile says nothing either way.
        muted: Option<bool>,
    }

    /// The words of the static texts inside `node`.
    fn inner_texts(node: &AxNode, out: &mut Vec<String>) {
        for child in &node.children {
            if child.role == "AXStaticText" {
                out.extend(child.texts().map(|t| t.trim().to_owned()));
            }
            inner_texts(child, out);
        }
    }

    /// A tile's person, when the menu item `node` is a video tile: its label starts with the
    /// name, which it also holds as a text of its own, then Teams' words after commas ("Dana
    /// Smith, Video is off, Unmuted, Has context menu"). With no such text, the label's first
    /// field is the name when the label ends with the context-menu words.
    fn tile(node: &AxNode) -> Option<Tile> {
        let full = node.label().trim();
        // ASCII lowercasing keeps every byte where it was, so offsets in `lower` fit `full`.
        let lower = full.to_ascii_lowercase();
        let myself = lower.starts_with(MYSELF);
        let label = if myself { &full[MYSELF.len()..] } else { full };
        let mut heads = Vec::new();
        inner_texts(node, &mut heads);
        let from_text = heads.iter().find(|head| {
            !head.is_empty()
                && label.starts_with(head.as_str())
                && (label.len() == head.len() || label[head.len()..].trim_start().starts_with(','))
        });
        let (name, rest) = match from_text {
            Some(head) => (head.clone(), label[head.len()..].to_owned()),
            None => {
                let all = fields(label);
                let ends = all
                    .last()
                    .is_some_and(|last| TILE_END.contains(&last.as_str()));
                if all.len() < 3 || !ends {
                    return None;
                }
                let first = label.split(',').next().unwrap_or_default().to_owned();
                let rest = label[first.len()..].to_owned();
                (first, rest)
            }
        };
        let (name, tagged_me) = clean(&name);
        if !is_name(&name) {
            return None;
        }
        let rest = fields(&rest);
        let talking = rest.iter().any(|f| SAYS_TALKING.contains(&f.as_str()))
            || node
                .children
                .last()
                .is_some_and(|last| last.classes.iter().any(|c| c == TALKING_CLASS));
        let muted = rest.iter().find_map(|f| muted_word(f));
        Some(Tile {
            name,
            talking,
            me: myself || tagged_me,
            muted,
        })
    }

    /// A roster row's person: "Dana Smith, Organizer, Unmuted, Speaking".
    fn roster_row(label: &str) -> Option<(String, bool, bool)> {
        let parts: Vec<&str> = label.split(',').map(str::trim).collect();
        let state = parts
            .iter()
            .position(|p| muted_word(&p.to_lowercase()).is_some())?;
        let mut before = parts[..state].to_vec();
        while before.len() > 1
            && before
                .last()
                .is_some_and(|p| ROLES.contains(&p.to_lowercase().as_str()))
        {
            before.pop();
        }
        let (name, me) = clean(&before.join(", "));
        let talking = parts[state..]
            .iter()
            .any(|p| SAYS_TALKING.contains(&p.to_lowercase().as_str()));
        is_name(&name).then_some((name, talking, me))
    }

    /// "Dana Smith is speaking", "Active speaker: Dana Smith": an announcement of who talks.
    fn announced(text: &str) -> Option<String> {
        // ASCII lowercasing keeps every byte where it was, so offsets in `lower` fit `text`.
        let lower = text.to_ascii_lowercase();
        let name = if let Some(at) = lower.find(" is speaking") {
            &text[..at]
        } else {
            let start = ["active speaker:", "now speaking:"]
                .iter()
                .find_map(|p| lower.starts_with(p).then_some(p.len()))?;
            &text[start..]
        };
        let (name, me) = clean(name);
        (is_name(&name) && !me).then_some(name)
    }

    /// "Dana Smith | Microsoft Teams": a 1:1 call's window is titled with the other person.
    fn title_name(title: &str) -> Option<String> {
        let (name, app) = title.split_once('|')?;
        if !app.trim().to_lowercase().starts_with("microsoft teams") {
            return None;
        }
        let (name, _) = clean(name);
        is_name(&name).then_some(name)
    }

    fn has_identifier(node: &AxNode, ids: &[&str]) -> bool {
        node.identifier.as_deref().is_some_and(|i| ids.contains(&i))
            || node.children.iter().any(|c| has_identifier(c, ids))
    }

    #[derive(Default)]
    struct Found {
        tiles: Vec<Tile>,
        /// A tile-shaped menu item whose person couldn't be read.
        unread: bool,
        roster: Vec<String>,
        talking: Vec<String>,
        me: Option<String>,
    }

    fn walk(node: &AxNode, in_bar: bool, in_roster: bool, found: &mut Found) {
        if node.identifier.as_deref() == Some(POPUPS) {
            return;
        }
        let in_bar = in_bar || BARS.contains(&node.role.as_str());
        let is_list = matches!(node.role.as_str(), "AXOutline" | "AXTable" | "AXList");
        let named_roster = is_list && {
            let name = node.label().trim().to_lowercase();
            ROSTER_NAMES.iter().any(|r| name.starts_with(r))
        };
        let in_roster = in_roster || named_roster;
        if node.role == "AXMenuItem" && !in_bar {
            match tile(node) {
                Some(tile) => found.tiles.push(tile),
                None if node.label().split(',').count() >= 3 => found.unread = true,
                None => {}
            }
        }
        if in_roster && node.role == "AXRow" {
            for text in node.texts() {
                if let Some((name, talking, me)) = roster_row(text) {
                    if talking {
                        found.talking.push(name.clone());
                    }
                    if me {
                        found.me = Some(name.clone());
                    }
                    found.roster.push(name);
                }
            }
        }
        // Tiles and roster rows say it in their own words, read above.
        if !matches!(node.role.as_str(), "AXMenuItem" | "AXRow") {
            for text in node.texts() {
                if let Some(name) = announced(text) {
                    found.talking.push(name);
                }
            }
        }
        for child in &node.children {
            walk(child, in_bar, in_roster, found);
        }
    }

    /// What Teams' call windows among `windows` show, or `None` when none is a call.
    pub fn read(windows: &[AxWindow]) -> Option<CallReading> {
        let mut reading: Option<CallReading> = None;
        for window in windows {
            if !has_identifier(&window.tree, &[HANG_UP]) {
                continue;
            }
            let one_to_one = has_identifier(&window.tree, &ONE_TO_ONE);
            let mut found = Found::default();
            walk(&window.tree, false, false, &mut found);
            let me = found
                .me
                .clone()
                .or_else(|| found.tiles.iter().find(|t| t.me).map(|t| t.name.clone()));
            let mine = |name: &str| me.as_deref().is_some_and(|m| same(m, name));
            let mut talking = found.talking.clone();
            talking.extend(
                found
                    .tiles
                    .iter()
                    .filter(|t| t.talking)
                    .map(|t| t.name.clone()),
            );
            let mut people: Vec<String> = found.tiles.iter().map(|t| t.name.clone()).collect();
            people.extend(found.roster.iter().cloned());
            let others: Vec<&Tile> = found
                .tiles
                .iter()
                .filter(|t| !t.me && !mine(&t.name))
                .collect();
            if talking.is_empty() && one_to_one {
                // A 1:1 call: the sound is the one other person's, marked or not. The title
                // says who; a tile alone does when the title can't. Disagreeing, nobody.
                let titled = window.title.as_deref().and_then(title_name);
                let tiled = unique(others.iter().map(|t| &t.name));
                let other = match titled {
                    Some(t) if tiled.is_empty() || tiled.iter().any(|o| same(o, &t)) => Some(t),
                    Some(_) => None,
                    None if tiled.len() == 1 => tiled.into_iter().next(),
                    None => None,
                };
                if let Some(other) = other {
                    people.push(other.clone());
                    talking.push(other);
                }
            } else if talking.is_empty() && !found.unread {
                // A meeting can mark nobody, only who is muted. A muted person can't be heard,
                // so with two or more others, each saying, and just one unmuted, it is them.
                let open: Vec<&&Tile> = others.iter().filter(|t| t.muted == Some(false)).collect();
                if others.len() >= 2 && others.iter().all(|t| t.muted.is_some()) && open.len() == 1
                {
                    talking.push(open[0].name.clone());
                }
            }
            let all = reading.get_or_insert_with(CallReading::default);
            all.talking.extend(talking);
            all.people.extend(people);
            if all.me.is_none() {
                all.me = me;
            }
        }
        reading.map(|mut r| {
            r.talking = unique(r.talking.iter());
            r.people = unique(r.people.iter());
            r
        })
    }
}

#[cfg(test)]
mod tests {
    use super::teams::{TALKING_CLASS, read};
    use super::{AxNode, AxWindow, CallReading};

    fn node(role: &str, title: &str, children: Vec<AxNode>) -> AxNode {
        AxNode {
            role: role.into(),
            title: (!title.is_empty()).then(|| title.into()),
            children,
            ..AxNode::default()
        }
    }

    fn with_id(mut n: AxNode, id: &str) -> AxNode {
        n.identifier = Some(id.into());
        n
    }

    fn text(words: &str) -> AxNode {
        node("AXStaticText", words, vec![])
    }

    /// A video tile: the label, a text with the name, and, while they talk, the marked child.
    fn tile(label: &str, name: &str, talking: bool) -> AxNode {
        let mut last = node("AXGroup", "", vec![]);
        if talking {
            last.classes = vec![TALKING_CLASS.into()];
        }
        node("AXMenuItem", label, vec![text(name), last])
    }

    fn call(title: &str, mut stage: Vec<AxNode>, extra_ids: &[&str]) -> AxWindow {
        stage.push(with_id(node("AXButton", "Leave", vec![]), "hangup-button"));
        for id in extra_ids {
            stage.push(with_id(node("AXButton", "", vec![]), id));
        }
        AxWindow {
            title: Some(title.into()),
            tree: node("AXWindow", title, vec![node("AXGroup", "", stage)]),
        }
    }

    #[test]
    fn the_marked_tile_is_who_talks_in_a_meeting() {
        let window = call(
            "Weekly sync | Microsoft Teams",
            vec![
                tile(
                    "Myself video, Maya Sen, Unmuted, Has context menu",
                    "Maya Sen",
                    false,
                ),
                tile(
                    "Dana Smith, Video is off, Unmuted, Has context menu",
                    "Dana Smith",
                    true,
                ),
                tile(
                    "Ravi Kumar, Video is off, Muted, Has context menu",
                    "Ravi Kumar",
                    false,
                ),
            ],
            &[],
        );
        let reading = read(&[window]).unwrap_or_default();
        assert_eq!(reading.me.as_deref(), Some("Maya Sen"));
        assert_eq!(reading.talking, vec!["Dana Smith"]);
        assert_eq!(reading.far_speaker().as_deref(), Some("Dana Smith"));
    }

    /// "İ" lowercases to three bytes from two, so a name cut by offsets in fully lowercased text
    /// came out as "İlker İnce i"; it is read whole.
    #[test]
    fn an_announced_name_whose_case_changes_length_is_read_whole() {
        let window = call(
            "Weekly sync | Microsoft Teams",
            vec![text("İlker İnce is speaking")],
            &[],
        );
        let reading = read(&[window]).unwrap_or_default();
        assert_eq!(reading.talking, vec!["İlker İnce"]);
    }

    /// Teams puts badges after someone from outside, with no brackets; seen on a Mac in Dec 2026
    /// as "Irena Maria Rego External unfamiliar" and "Irena Maria Rego Unverified". Each is the
    /// one person.
    #[test]
    fn outside_badges_are_taken_off_the_name() {
        for shown in [
            "Irena Maria Rego External unfamiliar",
            "Irena Maria Rego Unverified",
            "Irena Maria Rego (External)",
            "Irena Maria Rego",
        ] {
            let window = call(
                "Weekly sync | Microsoft Teams",
                vec![
                    tile(
                        "Myself video, Maya Sen, Unmuted, Has context menu",
                        "Maya Sen",
                        false,
                    ),
                    tile(
                        &format!("{shown}, Video is off, Unmuted, Has context menu"),
                        shown,
                        true,
                    ),
                    tile("Rohan Shah, Muted, Has context menu", "Rohan Shah", false),
                ],
                &[],
            );
            let reading = read(&[window]).unwrap_or_default();
            assert_eq!(
                reading.far_speaker().as_deref(),
                Some("Irena Maria Rego"),
                "{shown}"
            );
        }
        let window = call(
            "Weekly sync | Microsoft Teams",
            vec![text("Irena Maria Rego External unfamiliar is speaking")],
            &[],
        );
        assert_eq!(
            read(&[window]).unwrap_or_default().talking,
            vec!["Irena Maria Rego"]
        );
    }

    /// A badge word alone is no name.
    #[test]
    fn a_badge_alone_is_not_a_name() {
        let window = call(
            "Weekly sync | Microsoft Teams",
            vec![text("External is speaking")],
            &[],
        );
        assert!(read(&[window]).unwrap_or_default().talking.is_empty());
    }

    /// The Teams window's own words, which were once read as people.
    #[test]
    fn the_windows_own_words_are_not_people() {
        let window = call(
            "Weekly sync | Microsoft Teams",
            vec![
                text("Nobody is speaking"),
                text("You are speaking"),
                text("Active speaker: You"),
            ],
            &[],
        );
        assert!(read(&[window]).unwrap_or_default().talking.is_empty());
    }

    #[test]
    fn two_marked_at_once_name_nobody() {
        let window = call(
            "Weekly sync | Microsoft Teams",
            vec![
                tile(
                    "Myself video, Maya Sen, Unmuted, Has context menu",
                    "Maya Sen",
                    false,
                ),
                tile("Dana Smith, Unmuted, Has context menu", "Dana Smith", true),
                tile("Ravi Kumar, Unmuted, Has context menu", "Ravi Kumar", true),
            ],
            &[],
        );
        assert_eq!(read(&[window]).unwrap_or_default().far_speaker(), None);
    }

    #[test]
    fn with_nobody_marked_the_only_unmuted_other_talks() {
        let stage = |ravi: &str| {
            vec![
                tile(
                    "Myself video, Maya Sen, Unmuted, Has context menu",
                    "Maya Sen",
                    false,
                ),
                tile("Dana Smith, Unmuted, Has context menu", "Dana Smith", false),
                tile(
                    &format!("Ravi Kumar, {ravi}, Has context menu"),
                    "Ravi Kumar",
                    false,
                ),
            ]
        };
        let muted =
            read(&[call("Sync | Microsoft Teams", stage("Muted"), &[])]).unwrap_or_default();
        assert_eq!(muted.far_speaker().as_deref(), Some("Dana Smith"));
        let open =
            read(&[call("Sync | Microsoft Teams", stage("Unmuted"), &[])]).unwrap_or_default();
        assert_eq!(open.far_speaker(), None);
    }

    #[test]
    fn a_one_to_one_call_is_the_other_person_from_its_title() {
        let window = call(
            "Dana Smith | Microsoft Teams",
            vec![tile(
                "Myself video, Maya Sen, Has context menu",
                "Maya Sen",
                false,
            )],
            &["hold-button"],
        );
        assert_eq!(
            read(&[window]).unwrap_or_default().far_speaker().as_deref(),
            Some("Dana Smith")
        );
    }

    #[test]
    fn a_window_without_a_call_reads_nothing() {
        let chat = AxWindow {
            title: Some("Chat | Microsoft Teams".into()),
            tree: node(
                "AXWindow",
                "",
                vec![tile("Dana Smith, Has context menu, x", "Dana Smith", true)],
            ),
        };
        assert_eq!(read(&[chat]), None);
    }

    #[test]
    fn menus_toolbars_and_popups_are_never_tiles() {
        let toolbar = node(
            "AXToolbar",
            "",
            vec![tile("Raise, hand, Has context menu", "Raise", true)],
        );
        let popup = with_id(
            node(
                "AXGroup",
                "",
                vec![tile(
                    "Dana Smith, Unmuted, Has context menu",
                    "Dana Smith",
                    true,
                )],
            ),
            "fluent-default-layer-host",
        );
        let reading =
            read(&[call("Sync | Microsoft Teams", vec![toolbar, popup], &[])]).unwrap_or_default();
        assert_eq!(reading, CallReading::default());
    }

    #[test]
    fn the_roster_marks_who_is_speaking() {
        let roster = node(
            "AXOutline",
            "Participants",
            vec![
                node("AXRow", "Maya Sen (You), Organizer, Unmuted", vec![]),
                node("AXRow", "Dana Smith, Presenter, Unmuted, Speaking", vec![]),
                node("AXRow", "Ravi Kumar, Muted", vec![]),
            ],
        );
        let reading =
            read(&[call("Sync | Microsoft Teams", vec![roster], &[])]).unwrap_or_default();
        assert_eq!(reading.me.as_deref(), Some("Maya Sen"));
        assert_eq!(reading.people, vec!["Maya Sen", "Dana Smith", "Ravi Kumar"]);
        assert_eq!(reading.far_speaker().as_deref(), Some("Dana Smith"));
    }

    #[test]
    fn the_only_other_person_is_the_far_side_whoever_is_marked() {
        let reading = CallReading {
            talking: vec![],
            people: vec!["Maya Sen".into(), "Dana Smith".into()],
            me: Some("maya sen".into()),
        };
        assert_eq!(reading.far_speaker().as_deref(), Some("Dana Smith"));
        // Someone marked who isn't listed yet: the list is behind, so no one is assumed.
        let behind = CallReading {
            talking: vec!["Ravi Kumar".into(), "Asha Rao".into()],
            ..reading
        };
        assert_eq!(behind.far_speaker(), None);
    }
}
