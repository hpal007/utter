//! The menu bar icon on the Mac: a template image (`icons/tray.png`, the app icon's mouth)
//! coloured by the menu bar, and a menu of rows drawn by `status_menu`, words only: what Utter is
//! doing in big light type at the top, then the rows. The next meeting's row joins it: its call
//! link opens and the meeting records under its title. Past meetings lists the last few, each
//! opening its page in the window.

use super::{Cleanup, MenuState, Status, act, nudge};
use tauri::AppHandle;
use utter_common::settings::MeetingSummarySource;
use utter_platform::status_menu::{self, Choice, Row, Tint, Tone, Trailing};

/// The meeting summary's writers in the order the menu lists them: (setting, value, words).
const SUMMARIES: [(MeetingSummarySource, &str, &str); 4] = [
    (MeetingSummarySource::Off, "off", "Off"),
    (MeetingSummarySource::Gemma, "gemma-4-e4b", "On this Mac"),
    (
        MeetingSummarySource::ClaudePlan,
        "claude-plan",
        "Claude plan",
    ),
    (MeetingSummarySource::Cloud, "cloud", "Cloud"),
];

/// A model's name short enough for the group's line: "Cohere Transcribe Nano" is "Cohere
/// Nano", "Utter dictation cleanup (Gemma)" is "Gemma".
fn short_name(name: &str) -> String {
    if let Some(inside) = name
        .strip_suffix(')')
        .and_then(|rest| rest.rsplit_once('(').map(|(_, inside)| inside))
    {
        return inside.trim().to_owned();
    }
    name.replace(" Transcribe", "")
}

pub(super) fn create(app: &AppHandle) {
    let handle = app.clone();
    status_menu::create(
        include_bytes!("../../icons/tray.png"),
        &app.package_info().name,
        move |id| act(&handle, id),
        nudge,
    );
}

/// Shows the rows for `state`. On the main thread.
pub(super) fn show(_app: &AppHandle, state: &MenuState) {
    status_menu::show(rows(state, utter_common::version::LINE));
}

fn item(id: &str, title: &str, trailing: Trailing, closes: bool) -> Row {
    Row::Item {
        id: id.to_owned(),
        tint: Tint::Plain,
        title: title.to_owned(),
        chip: None,
        detail: None,
        trailing,
        closes,
    }
}

/// The menu's rows for `state`: the header, what to fix, the next meeting (while none records),
/// the meeting to start or stop, today's note and the last dictation to copy; Dictation's speech
/// model, cleanup and microphone; Meetings' past meetings, call prompt and summary; and the footer
/// with Open Utter, Settings, the version and Quit.
fn rows(state: &MenuState, version: &str) -> Vec<Row> {
    let (tone, title, status) = header(state);
    let mut rows = vec![
        Row::Header {
            title,
            tone,
            status,
        },
        Row::Separator,
    ];
    if let Status::Problem(_) = &state.status {
        rows.push(Row::Item {
            id: "fix".into(),
            tint: Tint::Attention,
            title: "Open Settings to fix it".into(),
            chip: None,
            detail: None,
            trailing: Trailing::Away,
            closes: true,
        });
        rows.push(Row::Separator);
    }
    // Meeting summaries on the Claude plan fall to Gemma until Claude Code is signed in again.
    if state.claude_signed_out {
        rows.push(Row::Item {
            id: "claude-login".into(),
            tint: Tint::Attention,
            title: "Claude sign-in expired".into(),
            chip: None,
            detail: Some("Sign in again in Terminal; Gemma writes summaries until then".into()),
            trailing: Trailing::Away,
            closes: true,
        });
        rows.push(Row::Separator);
    }
    if let Some(version) = &state.update {
        rows.push(Row::Item {
            id: "update".into(),
            tint: Tint::Plain,
            title: format!("Utter {version} is available"),
            chip: None,
            detail: Some("Open its download page".into()),
            trailing: Trailing::Away,
            closes: true,
        });
        rows.push(Row::Separator);
    }
    // One row, picked to join it; hidden while a meeting records, so it never starts a second.
    if let Some(next) = state.next.as_ref().filter(|_| !state.recording) {
        rows.push(Row::Section(
            if next.when.is_none() {
                "Now"
            } else {
                "Next meeting"
            }
            .into(),
        ));
        rows.push(Row::Item {
            id: format!("next:{}", next.id),
            tint: Tint::Plain,
            title: next.title.clone(),
            chip: None,
            detail: next.when.clone(),
            trailing: Trailing::None,
            closes: true,
        });
        rows.push(Row::Separator);
    }
    if state.recording {
        // The clock is the header's, said once.
        rows.push(item("stop", "Stop meeting", Trailing::None, true));
        rows.push(item("live", "Live transcript", Trailing::Away, true));
    } else {
        rows.push(item("start", "Start meeting", Trailing::None, true));
    }
    // Today's note in the pop-up, its key at the end as a Mac menu shows one.
    rows.push(item(
        "note",
        "Add to today’s note",
        state
            .note_key
            .clone()
            .map_or(Trailing::None, Trailing::Note),
        true,
    ));
    rows.push(item(
        "copy-last",
        "Copy last dictation",
        Trailing::None,
        true,
    ));
    rows.push(Row::Separator);
    rows.push(Row::Section("Dictation".into()));
    rows.push(speech_model(state));
    rows.push(cleanup(state));
    rows.push(Row::Group {
        id: "mic".into(),
        title: "Microphone".into(),
        detail: state
            .mics
            .iter()
            .find(|(value, _)| *value == state.mic)
            .map_or_else(String::new, |(_, label)| short_mic(label)),
        choices: state
            .mics
            .iter()
            .map(|(value, label)| Choice {
                id: format!("mic:{value}"),
                title: label.clone(),
                checked: *value == state.mic,
                detail: None,
                closes: false,
            })
            .collect(),
    });
    rows.push(Row::Separator);
    rows.push(Row::Section("Meetings".into()));
    rows.extend(past_meetings(state));
    rows.push(Row::Switch {
        id: "calls".into(),
        title: "Ask to record calls".into(),
        on: state.ask_to_record_calls,
    });
    rows.push(Row::Group {
        id: "summary".into(),
        title: "Summary".into(),
        detail: SUMMARIES
            .iter()
            .find(|(source, ..)| *source == state.summary)
            .map_or_else(String::new, |(.., words)| (*words).to_owned()),
        choices: SUMMARIES
            .iter()
            .map(|(source, value, words)| Choice {
                id: format!("summary:{value}"),
                title: (*words).to_owned(),
                checked: *source == state.summary,
                detail: None,
                closes: false,
            })
            .collect(),
    });
    rows.push(Row::Separator);
    rows.push(Row::Footer {
        start: vec![
            ("open".into(), "Open Utter".into()),
            ("settings".into(), "Settings".into()),
        ],
        version: version.to_owned(),
        detail: String::new(),
        end: vec![("quit".into(), "Quit".into())],
    });
    rows
}

/// The header: its tone, the big words ("Ready", "Recording 12:04") and the line under them.
fn header(state: &MenuState) -> (Tone, String, String) {
    if state.recording {
        let title = state.clock.as_ref().map_or_else(
            || "Recording".to_owned(),
            |clock| format!("Recording {clock}"),
        );
        return (
            Tone::Recording,
            title,
            state.recording_title.clone().unwrap_or_default(),
        );
    }
    match &state.status {
        Status::Ready(Some(key)) => (
            Tone::Ready,
            "Ready".into(),
            format!("Hold {key} to dictate"),
        ),
        Status::Ready(None) => (Tone::Ready, "Ready".into(), "Ready to dictate".into()),
        Status::Loading => (
            Tone::Busy,
            "Loading".into(),
            "The speech model is loading".into(),
        ),
        // "Paused: secure input is on" says "Paused" big and the reason under it.
        Status::Paused(reason) => (
            Tone::Busy,
            "Paused".into(),
            sentence(reason.trim_start_matches("Paused: ")),
        ),
        Status::Problem(reason) => (Tone::Problem, "Not ready".into(), reason.clone()),
    }
}

/// `words` with a capital first letter.
fn sentence(words: &str) -> String {
    let mut chars = words.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// A microphone short enough for the group's line: "Built-in · MacBook Pro Microphone" is
/// "Built-in".
fn short_mic(label: &str) -> String {
    label
        .split_once(" · ")
        .map_or(label, |(kind, _)| kind)
        .to_owned()
}

/// Past meetings: the last few finished ones, newest first, each with when it was and its gist
/// under its title, then All meetings…; none while there are none. Each opens its page in the
/// window and closes the menu.
fn past_meetings(state: &MenuState) -> Option<Row> {
    if state.past.is_empty() {
        return None;
    }
    let mut choices: Vec<Choice> = state
        .past
        .iter()
        .map(|meeting| Choice {
            id: format!("past:{}", meeting.id),
            title: meeting.title.clone(),
            checked: false,
            detail: Some(match &meeting.gist {
                Some(gist) => format!("{} · {gist}", meeting.when),
                None => meeting.when.clone(),
            }),
            closes: true,
        })
        .collect();
    choices.push(Choice {
        id: "meetings".into(),
        title: "All meetings…".into(),
        checked: false,
        detail: None,
        closes: true,
    });
    Some(Row::Group {
        id: "past".into(),
        title: "Past meetings".into(),
        detail: String::new(),
        choices,
    })
}

/// Dictation's speech model: the ones on this computer.
fn speech_model(state: &MenuState) -> Row {
    let chosen = state.model.as_deref();
    Row::Group {
        id: "model".into(),
        title: "Speech model".into(),
        detail: state
            .speech_models
            .iter()
            .find(|(id, _)| Some(id.as_str()) == chosen)
            .map_or_else(|| "None".to_owned(), |(_, name)| short_name(name)),
        choices: state
            .speech_models
            .iter()
            .map(|(id, name)| Choice {
                id: format!("model:{id}"),
                title: name.clone(),
                checked: Some(id.as_str()) == chosen,
                detail: None,
                closes: false,
            })
            .collect(),
    }
}

/// Cleanup: off, the cleanup models on this computer, and the cloud while it is the one used.
fn cleanup(state: &MenuState) -> Row {
    let chosen = match &state.cleanup {
        Cleanup::Local(model) => model.as_deref(),
        Cleanup::Off | Cleanup::Cloud => None,
    };
    let mut choices = vec![Choice {
        id: "cleanup-off".into(),
        title: "Off, words as heard".into(),
        checked: state.cleanup == Cleanup::Off,
        detail: None,
        closes: false,
    }];
    choices.extend(state.cleanup_models.iter().map(|(id, name)| Choice {
        id: format!("cleanup:{id}"),
        title: name.clone(),
        checked: Some(id.as_str()) == chosen,
        detail: None,
        closes: false,
    }));
    if state.cleanup == Cleanup::Cloud {
        choices.push(Choice {
            id: "cleanup-cloud".into(),
            title: "Cloud".into(),
            checked: true,
            detail: None,
            closes: false,
        });
    }
    let detail = match &state.cleanup {
        Cleanup::Off => "Off".to_owned(),
        Cleanup::Cloud => "Cloud".to_owned(),
        Cleanup::Local(_) => state
            .cleanup_models
            .iter()
            .find(|(id, _)| Some(id.as_str()) == chosen)
            .map_or_else(|| "None".to_owned(), |(_, name)| short_name(name)),
    };
    Row::Group {
        id: "cleanup".into(),
        title: "Cleanup".into(),
        detail,
        choices,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{NextMeeting, PastMeeting};
    use super::*;

    fn state() -> MenuState {
        MenuState {
            status: Status::Ready(Some("Right ⌥".into())),
            next: None,
            past: Vec::new(),
            recording: false,
            clock: None,
            recording_title: None,
            note_key: Some("⌥S".into()),
            mics: vec![
                (String::new(), "Built-in · MacBook Air Microphone".into()),
                ("pods".into(), "AirPods".into()),
            ],
            mic: String::new(),
            speech_models: vec![
                ("nemotron-3.5-1120ms".into(), "Nemotron 3.5".into()),
                ("cohere-nano".into(), "Cohere Transcribe Nano".into()),
            ],
            model: Some("cohere-nano".into()),
            cleanup_models: vec![
                (
                    "utter-dictation-cleanup-gemma".into(),
                    "Utter dictation cleanup (Gemma)".into(),
                ),
                ("my-model".into(), "my-model.gguf".into()),
            ],
            cleanup: Cleanup::Local(Some("utter-dictation-cleanup-gemma".into())),
            ask_to_record_calls: true,
            summary: MeetingSummarySource::Gemma,
            claude_signed_out: false,
            update: None,
        }
    }

    fn ids(rows: &[Row]) -> Vec<&str> {
        rows.iter()
            .filter_map(|row| match row {
                Row::Item { id, .. } | Row::Group { id, .. } | Row::Switch { id, .. } => {
                    Some(id.as_str())
                }
                _ => None,
            })
            // Rows with nothing to pick have no id.
            .filter(|id| !id.is_empty())
            .collect()
    }

    #[test]
    fn the_header_says_the_key_to_hold() {
        let rows = rows(&state(), "0.0.1");
        let Row::Header {
            tone,
            title,
            status,
        } = &rows[0]
        else {
            panic!("no header: {rows:?}");
        };
        assert_eq!(
            (*tone, title.as_str(), status.as_str()),
            (Tone::Ready, "Ready", "Hold Right ⌥ to dictate")
        );
        assert_eq!(
            ids(&rows),
            [
                "start",
                "note",
                "copy-last",
                "model",
                "cleanup",
                "mic",
                "calls",
                "summary"
            ]
        );
        // Start meeting in ink, as the other items are.
        assert!(rows.iter().any(|row| matches!(
            row,
            Row::Item { id, tint: Tint::Plain, .. } if id == "start"
        )));
        assert!(rows.contains(&Row::Section("Dictation".into())));
        assert!(rows.contains(&Row::Section("Meetings".into())));
    }

    #[test]
    fn the_footer_opens_utter_and_settings_and_quits() {
        let rows = rows(&state(), "0.0.1");
        let Some(Row::Footer { start, end, .. }) = rows.last() else {
            panic!("no footer: {rows:?}");
        };
        let words = |buttons: &[(String, String)]| -> Vec<String> {
            buttons.iter().map(|(_, words)| words.clone()).collect()
        };
        assert_eq!(words(start), ["Open Utter", "Settings"]);
        assert_eq!(words(end), ["Quit"]);
    }

    /// The group `id`'s detail and its choices as (id, title, checked).
    fn group<'a>(rows: &'a [Row], id: &str) -> (&'a str, Vec<(&'a str, &'a str, bool)>) {
        rows.iter()
            .find_map(|row| match row {
                Row::Group {
                    id: group,
                    detail,
                    choices,
                    ..
                } if group == id => Some((
                    detail.as_str(),
                    choices
                        .iter()
                        .map(|c| (c.id.as_str(), c.title.as_str(), c.checked))
                        .collect(),
                )),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no group {id}: {rows:?}"))
    }

    #[test]
    fn the_speech_model_lists_the_ones_here() {
        let rows = rows(&state(), "0.0.1");
        assert_eq!(
            group(&rows, "model"),
            (
                "Cohere Nano",
                vec![
                    ("model:nemotron-3.5-1120ms", "Nemotron 3.5", false),
                    ("model:cohere-nano", "Cohere Transcribe Nano", true),
                ]
            )
        );
    }

    #[test]
    fn cleanup_offers_off_and_the_models_here() {
        let rows = rows(&state(), "0.0.1");
        assert_eq!(
            group(&rows, "cleanup"),
            (
                "Gemma",
                vec![
                    ("cleanup-off", "Off, words as heard", false),
                    (
                        "cleanup:utter-dictation-cleanup-gemma",
                        "Utter dictation cleanup (Gemma)",
                        true
                    ),
                    ("cleanup:my-model", "my-model.gguf", false),
                ]
            )
        );
        let off = rows_for(MenuState {
            cleanup: Cleanup::Off,
            ..state()
        });
        let (detail, choices) = group(&off, "cleanup");
        assert_eq!(detail, "Off");
        assert_eq!(choices.iter().filter(|c| c.2).count(), 1);
        assert!(choices[0].2);
        // The cloud shows, checked, only while it cleans up.
        let cloud = rows_for(MenuState {
            cleanup: Cleanup::Cloud,
            ..state()
        });
        let (detail, choices) = group(&cloud, "cleanup");
        assert_eq!(detail, "Cloud");
        assert_eq!(
            choices.last().copied(),
            Some(("cleanup-cloud", "Cloud", true))
        );
        assert_eq!(choices.iter().filter(|c| c.2).count(), 1);
    }

    fn rows_for(state: MenuState) -> Vec<Row> {
        rows(&state, "0.0.1")
    }

    #[test]
    fn meetings_have_the_call_switch_and_the_summary() {
        let rows = rows(&state(), "0.0.1");
        assert!(rows.contains(&Row::Switch {
            id: "calls".into(),
            title: "Ask to record calls".into(),
            on: true,
        }));
        assert_eq!(
            group(&rows, "summary"),
            (
                "On this Mac",
                vec![
                    ("summary:off", "Off", false),
                    ("summary:gemma-4-e4b", "On this Mac", true),
                    ("summary:claude-plan", "Claude plan", false),
                    ("summary:cloud", "Cloud", false),
                ]
            )
        );
    }

    #[test]
    fn a_pause_says_paused_big_and_why_under_it() {
        let rows = rows_for(MenuState {
            status: Status::Paused("Paused: secure input is on".into()),
            ..state()
        });
        assert!(matches!(
            &rows[0],
            Row::Header { tone: Tone::Busy, title, status }
                if title == "Paused" && status == "Secure input is on"
        ));
    }

    #[test]
    fn the_microphone_shows_short_beside_its_group() {
        assert_eq!(short_mic("Built-in · MacBook Air Microphone"), "Built-in");
        assert_eq!(short_mic("AirPods"), "AirPods");
    }

    #[test]
    fn short_names_fit_the_groups_line() {
        assert_eq!(short_name("Cohere Transcribe Nano"), "Cohere Nano");
        assert_eq!(short_name("Nemotron 3.5"), "Nemotron 3.5");
        assert_eq!(short_name("Utter dictation cleanup (Gemma)"), "Gemma");
    }

    #[test]
    fn a_problem_gets_a_row_that_opens_settings() {
        let rows = rows(
            &MenuState {
                status: Status::Problem("Microphone access is off".into()),
                ..state()
            },
            "0.0.1",
        );
        assert!(matches!(
            &rows[0],
            Row::Header {
                tone: Tone::Problem,
                title,
                status,
            } if title == "Not ready" && status == "Microphone access is off"
        ));
        assert_eq!(ids(&rows)[0], "fix");
    }

    /// A sign-in Claude Code found expired gets a row under the header that opens Terminal on
    /// `claude auth login`; none shows while it is signed in.
    #[test]
    fn an_expired_claude_sign_in_gets_a_row_that_signs_in() {
        let rows = rows(
            &MenuState {
                claude_signed_out: true,
                ..state()
            },
            "0.0.1",
        );
        assert_eq!(ids(&rows)[0], "claude-login");
        assert!(matches!(
            &rows[2],
            Row::Item { title, tint: Tint::Attention, closes: true, .. }
                if title == "Claude sign-in expired"
        ));
        assert!(!ids(&rows_for(state())).contains(&"claude-login"));
    }

    #[test]
    fn a_new_version_gets_a_row_that_opens_its_page() {
        let rows = rows(
            &MenuState {
                update: Some("0.2.9".into()),
                ..state()
            },
            "0.2.8",
        );
        assert_eq!(ids(&rows)[0], "update");
        assert!(matches!(
            &rows[2],
            Row::Item { title, trailing: Trailing::Away, closes: true, .. }
                if title == "Utter 0.2.9 is available"
        ));
        assert!(!ids(&rows_for(state())).contains(&"update"));
    }

    #[test]
    fn a_recording_offers_stop_and_its_transcript() {
        let rows = rows(
            &MenuState {
                recording: true,
                clock: Some("12:04".into()),
                recording_title: Some("Weekly sync".into()),
                ..state()
            },
            "0.0.1",
        );
        assert!(matches!(
            &rows[0],
            Row::Header {
                tone: Tone::Recording,
                title,
                status,
            } if title == "Recording 12:04" && status == "Weekly sync"
        ));
        // The clock once, in the header; Stop meeting has none.
        assert!(rows.iter().any(|row| matches!(
            row,
            Row::Item { id, trailing: Trailing::None, .. } if id == "stop"
        )));
        assert_eq!(
            ids(&rows),
            [
                "stop",
                "live",
                "note",
                "copy-last",
                "model",
                "cleanup",
                "mic",
                "calls",
                "summary"
            ]
        );
    }

    fn with_next(recording: bool) -> MenuState {
        MenuState {
            next: Some(NextMeeting {
                id: "abc@2026".into(),
                title: "Weekly sync".into(),
                when: Some("in 12 min".into()),
            }),
            recording,
            ..state()
        }
    }

    #[test]
    fn the_next_meeting_shows_when_it_starts() {
        let rows = rows_for(with_next(false));
        assert!(rows.contains(&Row::Section("Next meeting".into())));
        assert!(rows.iter().any(|row| matches!(
            row,
            Row::Item { title, detail: Some(when), .. } if title == "Weekly sync" && when == "in 12 min"
        )));
    }

    #[test]
    fn the_next_meeting_is_one_row_that_joins_it_and_closes() {
        let rows = rows_for(with_next(false));
        let joins: Vec<_> = rows
            .iter()
            .filter_map(|row| match row {
                Row::Item { id, closes, .. } if id.starts_with("next:") => Some((id, *closes)),
                _ => None,
            })
            .collect();
        assert_eq!(joins, [(&"next:abc@2026".to_owned(), true)]);
        // Start meeting stays as it is.
        assert_eq!(
            ids(&rows),
            [
                "next:abc@2026",
                "start",
                "note",
                "copy-last",
                "model",
                "cleanup",
                "mic",
                "calls",
                "summary"
            ]
        );
    }

    #[test]
    fn the_next_meeting_is_hidden_while_one_records() {
        let rows = rows_for(with_next(true));
        assert!(!rows.contains(&Row::Section("Next meeting".into())));
        assert!(!ids(&rows).iter().any(|id| id.starts_with("next:")));
    }

    fn past(count: usize) -> Vec<PastMeeting> {
        (0..count)
            .map(|n| PastMeeting {
                id: format!("2026-12-1{n}T10-00-00Z-AB{n}"),
                title: format!("Meeting {n}"),
                when: format!("Day {n}"),
                gist: (n % 2 == 0).then(|| format!("Gist {n}")),
            })
            .collect()
    }

    #[test]
    fn past_meetings_come_first_in_meetings_and_open_their_pages() {
        let rows = rows_for(MenuState {
            past: past(5),
            ..state()
        });
        assert_eq!(
            ids(&rows),
            [
                "start",
                "note",
                "copy-last",
                "model",
                "cleanup",
                "mic",
                "past",
                "calls",
                "summary"
            ]
        );
        let section = rows
            .iter()
            .position(|row| *row == Row::Section("Meetings".into()))
            .expect("a Meetings section");
        assert!(matches!(&rows[section + 1], Row::Group { id, .. } if id == "past"));
        let Some(Row::Group { choices, .. }) = rows.get(section + 1) else {
            unreachable!();
        };
        let shown: Vec<(&str, &str, Option<&str>)> = choices
            .iter()
            .map(|c| (c.id.as_str(), c.title.as_str(), c.detail.as_deref()))
            .collect();
        // In the order given, newest first, with All meetings… last.
        assert_eq!(
            shown,
            [
                (
                    "past:2026-12-10T10-00-00Z-AB0",
                    "Meeting 0",
                    Some("Day 0 · Gist 0")
                ),
                ("past:2026-12-11T10-00-00Z-AB1", "Meeting 1", Some("Day 1")),
                (
                    "past:2026-12-12T10-00-00Z-AB2",
                    "Meeting 2",
                    Some("Day 2 · Gist 2")
                ),
                ("past:2026-12-13T10-00-00Z-AB3", "Meeting 3", Some("Day 3")),
                (
                    "past:2026-12-14T10-00-00Z-AB4",
                    "Meeting 4",
                    Some("Day 4 · Gist 4")
                ),
                ("meetings", "All meetings…", None),
            ]
        );
        // No checks; every entry closes the menu.
        assert!(choices.iter().all(|c| !c.checked && c.closes));
    }

    #[test]
    fn past_meetings_are_absent_with_none() {
        let rows = rows_for(state());
        assert!(!ids(&rows).contains(&"past"));
    }

    #[test]
    fn the_microphone_lists_its_choices() {
        let rows = rows(&state(), "0.0.1");
        let (detail, choices) = group(&rows, "mic");
        assert_eq!(detail, "Built-in");
        assert_eq!(choices.len(), 2);
        assert_eq!(choices.iter().filter(|c| c.2).count(), 1);
    }
}
