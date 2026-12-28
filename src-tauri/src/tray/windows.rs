//! The tray icon on Windows: the app's icon, the window on a click and Tauri's menu on a right
//! click, its lines cut to [`MENU_CHARS`]. It holds what the Mac's menu does, the next meeting's
//! line joining it.

use super::{Cleanup, MenuState, Status, act};
use crate::main_window;
use crate::settings::MeetingSummarySource;
use tauri::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Wry};

/// The icon's id.
const ID: &str = "utter";
/// The start of every id in the icon's menu; the window's menus have their own.
const PREFIX: &str = "tray:";
/// The most characters a line keeps.
const MENU_CHARS: usize = 44;
/// The meeting summary's writers in the order the menu lists them: (setting, value, words).
const SUMMARIES: [(MeetingSummarySource, &str, &str); 4] = [
    (MeetingSummarySource::Off, "off", "Off"),
    (MeetingSummarySource::Gemma, "gemma-4-e4b", "On this PC"),
    (
        MeetingSummarySource::ClaudePlan,
        "claude-plan",
        "Claude plan",
    ),
    (MeetingSummarySource::Cloud, "cloud", "Cloud"),
];

pub(super) fn create(app: &AppHandle) -> tauri::Result<()> {
    let builder = TrayIconBuilder::with_id(ID).tooltip(&app.package_info().name);
    let builder = match app.default_window_icon() {
        Some(icon) => builder.icon(icon.clone()),
        None => builder,
    };
    builder
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                main_window::open_on(tray.app_handle(), main_window::LAST);
            }
        })
        .build(app)?;
    Ok(())
}

/// Sets the menu for `state`. On the main thread.
pub(super) fn show(app: &AppHandle, state: &MenuState) {
    let Some(tray) = app.tray_by_id(ID) else {
        return;
    };
    match menu(app, state) {
        Ok(menu) => {
            if let Err(error) = tray.set_menu(Some(menu)) {
                tracing::warn!(%error, "the tray icon's menu not set");
            }
        }
        Err(error) => tracing::warn!(%error, "the tray icon's menu not made"),
    }
}

/// An item of the icon's menu picked; other menus' items are left to theirs.
pub(super) fn menu_event(app: &AppHandle, event: &MenuEvent) {
    if let Some(what) = event.id().as_ref().strip_prefix(PREFIX) {
        act(app, what);
    }
}

/// The first line: "Dictate   Right Alt", loading, paused, or what to fix.
fn status_line(status: &Status) -> String {
    match status {
        Status::Ready(Some(key)) => format!("Dictate   {key}"),
        Status::Ready(None) => "Dictate".to_owned(),
        Status::Loading => "Loading the speech model".to_owned(),
        Status::Paused(reason) => reason.clone(),
        Status::Problem(reason) => format!("{reason}: open Settings…"),
    }
}

/// One choice of a submenu: the item's id, its words and whether it is the one in use.
type Choice = (String, String, bool);

/// Cleanup's choices: off, the cleanup models on this computer, and the cloud while it is used.
fn cleanup_choices(state: &MenuState) -> Vec<Choice> {
    let chosen = match &state.cleanup {
        Cleanup::Local(model) => model.as_deref(),
        Cleanup::Off | Cleanup::Cloud => None,
    };
    let mut choices = vec![(
        "cleanup-off".to_owned(),
        "Off, words as heard".to_owned(),
        state.cleanup == Cleanup::Off,
    )];
    choices.extend(state.cleanup_models.iter().map(|(id, name)| {
        (
            format!("cleanup:{id}"),
            name.clone(),
            Some(id.as_str()) == chosen,
        )
    }));
    if state.cleanup == Cleanup::Cloud {
        choices.push(("cleanup-cloud".to_owned(), "Cloud".to_owned(), true));
    }
    choices
}

/// The submenus that pick a setting, by title, in the menu's order.
fn pickers(state: &MenuState) -> Vec<(&'static str, Vec<Choice>)> {
    let listed = |kind: &str, choices: &[(String, String)], chosen: Option<&str>| {
        choices
            .iter()
            .map(|(value, name)| {
                (
                    format!("{kind}:{value}"),
                    name.clone(),
                    Some(value.as_str()) == chosen,
                )
            })
            .collect()
    };
    vec![
        (
            "Speech model",
            listed("model", &state.speech_models, state.model.as_deref()),
        ),
        ("Cleanup", cleanup_choices(state)),
        ("Microphone", listed("mic", &state.mics, Some(&state.mic))),
        (
            "Meeting summary",
            SUMMARIES
                .iter()
                .map(|(source, value, words)| {
                    (
                        format!("summary:{value}"),
                        (*words).to_owned(),
                        *source == state.summary,
                    )
                })
                .collect(),
        ),
    ]
}

/// The menu for `state`.
fn menu(app: &AppHandle, state: &MenuState) -> tauri::Result<Menu<Wry>> {
    let item = |id: &str, text: &str, enabled: bool| {
        MenuItem::with_id(
            app,
            format!("{PREFIX}{id}"),
            plain(text),
            enabled,
            None::<&str>,
        )
    };
    let check = |id: &str, text: &str, checked: bool| {
        CheckMenuItem::with_id(
            app,
            format!("{PREFIX}{id}"),
            plain(text),
            true,
            checked,
            None::<&str>,
        )
    };
    let menu = Menu::new(app)?;
    let status = fitted(&status_line(&state.status));
    menu.append(&if matches!(state.status, Status::Problem(_)) {
        item("fix", &status, true)?
    } else {
        item("status", &status, false)?
    })?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    // Meeting summaries on the Claude plan fall to Gemma until Claude Code is signed in again.
    if state.claude_signed_out {
        menu.append(&item(
            "claude-login",
            "Claude sign-in expired: sign in again…",
            true,
        )?)?;
        menu.append(&PredefinedMenuItem::separator(app)?)?;
    }
    if let Some(version) = &state.update {
        menu.append(&item(
            "update",
            &format!("Utter {version} is available…"),
            true,
        )?)?;
        menu.append(&PredefinedMenuItem::separator(app)?)?;
    }
    // The next meeting, picked to join it: its call link opens and it records under its title.
    // Hidden while a meeting records, so it never starts a second.
    if let Some(next) = state.next.as_ref().filter(|_| !state.recording) {
        menu.append(&item(
            &format!("next:{}", next.id),
            &fitted(&next.line()),
            true,
        )?)?;
    }
    if state.recording {
        menu.append(&item("stop", "Stop meeting", true)?)?;
        menu.append(&item("live", "Show the live transcript", true)?)?;
    } else {
        menu.append(&item("start", "Start meeting", true)?)?;
    }
    // Today's note in the pop-up, its key at the end of the line as Windows menus show one.
    let note = match &state.note_key {
        Some(key) => format!("Add to today’s note\t{key}"),
        None => "Add to today’s note".to_owned(),
    };
    menu.append(&item("note", &note, true)?)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    // The last few finished meetings, each opening its page, then the list of them all.
    if !state.past.is_empty() {
        let past = Submenu::new(app, "Past meetings", true)?;
        for meeting in &state.past {
            past.append(&item(
                &format!("past:{}", meeting.id),
                &fitted(&format!("{} · {}", meeting.title, meeting.when)),
                true,
            )?)?;
        }
        past.append(&PredefinedMenuItem::separator(app)?)?;
        past.append(&item("meetings", "All meetings…", true)?)?;
        menu.append(&past)?;
    }
    menu.append(&check(
        "calls",
        "Ask to record calls",
        state.ask_to_record_calls,
    )?)?;
    menu.append(&item("copy-last", "Copy last dictation", true)?)?;
    for (title, choices) in pickers(state) {
        let picker = Submenu::new(app, title, !choices.is_empty())?;
        for (id, name, chosen) in &choices {
            picker.append(&check(id, name, *chosen)?)?;
        }
        menu.append(&picker)?;
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&item("open", "Open Utter", true)?)?;
    menu.append(&item("settings", "Settings…", true)?)?;
    menu.append(&MenuItem::with_id(
        app,
        format!("{PREFIX}quit"),
        plain(&format!("Quit {}", app.package_info().name)),
        true,
        Some("CmdOrCtrl+Q"),
    )?)?;
    Ok(menu)
}

/// `text` cut to [`MENU_CHARS`] with "…".
fn fitted(text: &str) -> String {
    if text.chars().count() > MENU_CHARS {
        let kept: String = text.chars().take(MENU_CHARS - 1).collect();
        format!("{}…", kept.trim_end())
    } else {
        text.to_owned()
    }
}

/// `text` shown as it is: a menu takes `&` for the key that picks an item.
fn plain(text: &str) -> String {
    text.replace('&', "&&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_cut_to_the_menus_width() {
        assert_eq!(fitted("Dictate"), "Dictate");
        let cut = fitted(&"x".repeat(80));
        assert_eq!(cut.chars().count(), MENU_CHARS);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn the_status_line_says_what_to_do() {
        assert_eq!(
            status_line(&Status::Ready(Some("Right Alt".into()))),
            "Dictate   Right Alt"
        );
        assert_eq!(
            status_line(&Status::Problem("The microphone is off".into())),
            "The microphone is off: open Settings…"
        );
    }

    #[test]
    fn each_picker_marks_the_choice_in_use() {
        let state = MenuState {
            status: Status::Loading,
            next: None,
            past: Vec::new(),
            recording: false,
            clock: None,
            recording_title: None,
            note_key: None,
            mics: vec![("built-in".into(), "Laptop microphone".into())],
            mic: "built-in".into(),
            speech_models: vec![("a".into(), "A".into()), ("b".into(), "B".into())],
            model: Some("b".into()),
            cleanup_models: vec![("c".into(), "C".into())],
            cleanup: Cleanup::Local(Some("c".into())),
            ask_to_record_calls: true,
            summary: MeetingSummarySource::Gemma,
            claude_signed_out: false,
            update: None,
        };
        let marked: Vec<_> = pickers(&state)
            .into_iter()
            .map(|(title, choices)| {
                let chosen: Vec<_> = choices.into_iter().filter(|c| c.2).map(|c| c.0).collect();
                (title, chosen)
            })
            .collect();
        let expected = [
            ("Speech model", "model:b"),
            ("Cleanup", "cleanup:c"),
            ("Microphone", "mic:built-in"),
            ("Meeting summary", "summary:gemma-4-e4b"),
        ];
        assert_eq!(
            marked,
            expected.map(|(title, id)| (title, vec![id.to_owned()]))
        );
    }

    #[test]
    fn an_ampersand_shows_as_itself() {
        assert_eq!(plain("Q&A with Asha"), "Q&&A with Asha");
    }
}
