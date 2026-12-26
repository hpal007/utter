//! The window's single Tauri command, `ask`: it sends the same requests `utter` sends over the
//! socket and is answered by the same code (`control::answer`), with a long job's progress
//! streamed back on a channel.

use crate::main_window;
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, WebviewWindow};
use utter_common::protocol::{Command, ErrorKind, Reply};
use utter_common::socket::Progress;

/// One progress line of a long job, as the socket sends it (`PullProgress`, `KeyCaptured`, a
/// meeting's `LiveEvent`). Typed `unknown` in TypeScript; the caller knows what it asked for.
#[derive(Debug, Serialize, specta::Type)]
pub struct Update(#[specta(type = specta_typescript::Unknown)] serde_json::Value);

/// Answers `command` as the socket would; `updates` receives a long job's progress (a download's
/// megabytes, the keys held). Only the window and the debug window may call it; the overlay has
/// its own commands.
#[tauri::command]
pub async fn ask(
    app: AppHandle,
    window: WebviewWindow,
    command: Command,
    updates: Channel<Update>,
) -> Reply {
    // Utter's own windows: the window, the debug window, onboarding and the note pop-up.
    if ![
        main_window::LABEL,
        main_window::DEBUG_LABEL,
        main_window::ONBOARDING_LABEL,
        crate::note_window::LABEL,
    ]
    .contains(&window.label())
    {
        return Reply::failed(ErrorKind::Failed, "only Utter's windows ask Utter this way");
    }
    let label = window.label().to_owned();
    tauri::async_runtime::spawn_blocking(move || {
        let mut sink = |progress: serde_json::Value| {
            // The window closing means the asker went away: a download or key capture stops.
            if app.get_webview_window(&label).is_none() {
                return Err(std::io::Error::other("the window closed"));
            }
            updates
                .send(Update(progress))
                .map_err(std::io::Error::other)
        };
        let answer = crate::control::answer(&app, command, &mut Progress::to(&mut sink));
        if let Some(then) = answer.then {
            then();
        }
        answer.reply
    })
    .await
    .unwrap_or_else(|error| Reply::failed(ErrorKind::Failed, error.to_string()))
}
