//! The menu bar icon and its menu on the Mac: an `NSStatusItem` whose `NSMenu` is made of rows
//! drawn by custom views. The app says what the rows are; a picked row comes back as its id.
//! Elsewhere these do nothing: Windows uses Tauri's tray menu.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod views;

/// What Utter is doing, which colours the header's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ready,
    /// Loading or paused.
    Busy,
    Recording,
    Problem,
}

/// What sits at the right end of an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trailing {
    None,
    /// A check mark, shown or not.
    Check(bool),
    /// The item opens something outside the menu.
    Away,
    /// Quiet words at the end, such as a meeting's running time.
    Note(String),
}

/// One choice of a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub title: String,
    pub checked: bool,
    /// A quieter second line under the title, cut with "…" when longer.
    pub detail: Option<String>,
    /// Picking it closes the menu, as an item that opens something elsewhere does.
    pub closes: bool,
}

/// The colour of an item's title.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tint {
    #[default]
    Plain,
    Attention,
}

/// A row of the menu, top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// What Utter is doing in big light type ("Ready", "Recording 12:04"), and a quieter line
    /// under it ("Hold Right ⌥ to dictate").
    Header {
        title: String,
        tone: Tone,
        status: String,
    },
    /// A small label over the rows that follow.
    Section(String),
    /// A row with a title and an optional detail under it.
    Item {
        id: String,
        tint: Tint,
        title: String,
        chip: Option<String>,
        detail: Option<String>,
        trailing: Trailing,
        /// Picking it closes the menu.
        closes: bool,
    },
    /// An item whose choices open under it when it is clicked, with the menu kept open.
    Group {
        id: String,
        title: String,
        detail: String,
        choices: Vec<Choice>,
    },
    /// A row with an on/off switch at the right end; a click flips it with the menu kept open.
    Switch {
        id: String,
        title: String,
        on: bool,
    },
    Separator,
    /// Word buttons at the left, the version, and quieter word buttons at the right end, each
    /// filled under the pointer: (id, words).
    Footer {
        start: Vec<(String, String)>,
        version: String,
        detail: String,
        end: Vec<(String, String)>,
    },
}

/// A line as drawn: the rows with the open group's choices under it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Line<'a> {
    /// A row, and whether it is the open group.
    Row(&'a Row, bool),
    Choice(&'a Choice),
}

/// The lines `rows` draw with the group `open` names open.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn lines<'a>(rows: &'a [Row], open: Option<&str>) -> Vec<Line<'a>> {
    let mut lines = Vec::new();
    for row in rows {
        match row {
            Row::Group { id, choices, .. } if Some(id.as_str()) == open => {
                lines.push(Line::Row(row, true));
                lines.extend(choices.iter().map(Line::Choice));
            }
            _ => lines.push(Line::Row(row, false)),
        }
    }
    lines
}

/// Whether a picked id closes the menu: an item or a choice that says so, and the footer's
/// buttons; a switch does not.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn closes(rows: &[Row], id: &str) -> bool {
    rows.iter().any(|row| match row {
        Row::Item {
            id: item, closes, ..
        } => item == id && *closes,
        Row::Group { choices, .. } => choices
            .iter()
            .any(|choice| choice.id == id && choice.closes),
        Row::Footer { start, end, .. } => start.iter().chain(end).any(|(button, _)| button == id),
        _ => false,
    })
}

/// Puts the icon in the menu bar with an empty menu: `icon_png` is a template image drawn at 2×,
/// `on_pick` gets a picked row's id and `on_open` is called as the menu opens. Main thread; once.
pub fn create(
    icon_png: &[u8],
    tooltip: &str,
    on_pick: impl Fn(&str) + 'static,
    on_open: impl Fn() + 'static,
) {
    #[cfg(target_os = "macos")]
    macos::create(icon_png, tooltip, Box::new(on_pick), Box::new(on_open));
    #[cfg(not(target_os = "macos"))]
    let _ = (icon_png, tooltip, on_pick, on_open);
}

/// Shows `rows` in the menu, open or not. Main thread.
pub fn show(rows: Vec<Row>) {
    #[cfg(target_os = "macos")]
    macos::show(rows);
    #[cfg(not(target_os = "macos"))]
    let _ = rows;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group() -> Row {
        Row::Group {
            id: "theme".into(),
            title: "Theme".into(),
            detail: "Light".into(),
            choices: vec![
                Choice {
                    id: "theme:light".into(),
                    title: "Light".into(),
                    checked: true,
                    detail: None,
                    closes: false,
                },
                Choice {
                    id: "theme:dark".into(),
                    title: "Dark".into(),
                    checked: false,
                    detail: None,
                    closes: false,
                },
                Choice {
                    id: "theme:more".into(),
                    title: "More themes".into(),
                    checked: false,
                    detail: Some("Opens Settings".into()),
                    closes: true,
                },
            ],
        }
    }

    #[test]
    fn an_open_group_shows_its_choices_under_it() {
        let rows = [Row::Separator, group(), Row::Separator];
        assert_eq!(lines(&rows, None).len(), 3);
        let open = lines(&rows, Some("theme"));
        assert_eq!(open.len(), 6);
        assert_eq!(open[1], Line::Row(&rows[1], true));
        assert!(matches!(open[2], Line::Choice(choice) if choice.id == "theme:light"));
        assert_eq!(lines(&rows, Some("mic")).len(), 3);
    }

    #[test]
    fn items_and_choices_that_leave_and_the_footer_buttons_close_the_menu_and_a_switch_does_not() {
        let rows = [
            Row::Header {
                title: "Ready".into(),
                tone: Tone::Ready,
                status: "Hold Right ⌥ to dictate".into(),
            },
            Row::Item {
                id: "setup".into(),
                tint: Tint::Plain,
                title: "Setup".into(),
                chip: None,
                detail: None,
                trailing: Trailing::Away,
                closes: true,
            },
            Row::Item {
                id: "login".into(),
                tint: Tint::Plain,
                title: "Start at login".into(),
                chip: None,
                detail: None,
                trailing: Trailing::Check(true),
                closes: false,
            },
            group(),
            Row::Switch {
                id: "calls".into(),
                title: "Ask to record calls".into(),
                on: true,
            },
            Row::Footer {
                start: vec![("settings".into(), "Settings".into())],
                version: "0.0.1".into(),
                detail: String::new(),
                end: vec![("quit".into(), "Quit".into())],
            },
        ];
        assert!(closes(&rows, "setup"));
        assert!(!closes(&rows, "login"));
        assert!(!closes(&rows, "theme:light"));
        assert!(closes(&rows, "theme:more"));
        assert!(!closes(&rows, "calls"));
        assert!(closes(&rows, "settings"));
        assert!(closes(&rows, "quit"));
    }
}
