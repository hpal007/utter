//! The Utter app: a background process with the dictation overlay, a menu bar icon and a window
//! for setup and meetings. It is also configured through settings.toml and the `utter` command.

#![forbid(unsafe_code)]

mod added_models;
mod answers;
mod app_icons;
mod app_log;
mod ask;
mod audio_cleanup;
mod banner;
mod calendar;
#[cfg(windows)]
mod calendar_accounts;
mod call_mic;
mod call_names;
mod calls;
mod circle;
mod claude_login;
mod clean_ahead;
mod cleanup;
mod commands;
mod context;
mod control;
mod dataset;
mod debug_actions;
mod dictation;
mod dictionary;
mod floating;
mod folders;
mod history;
mod history_actions;
mod hotkey;
mod learning;
mod live_words;
mod main_window;
mod meeting;
mod meeting_ask;
mod meeting_continue;
mod meeting_delete;
mod meeting_gists;
mod meeting_keep;
mod meeting_live;
mod meeting_search;
mod meeting_tasks;
mod meeting_transcript;
mod meeting_words;
mod naming;
mod note_window;
mod notes;
mod notices;
mod one_copy;
mod overlay;
mod read_ahead;
mod readiness;
#[cfg(test)]
#[path = "../../crates/utter-core/tests/support/schema_check.rs"]
mod schema_check;
mod session;
mod settings;
mod setup_actions;
mod suggest;
mod tray;
mod typed;
mod updates;

use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{Manager, RunEvent};
use tauri_specta::{Builder, ErrorHandlingMode, collect_commands, collect_events};

/// How often old dictations are looked for, besides at launch and after each dictation.
const HISTORY_SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(3600);

/// The typed commands and events the webviews see (`src/bindings.ts`), plus the socket replies
/// the window reads through `ask`.
pub fn specta_builder() -> Builder<tauri::Wry> {
    use utter_common::protocol;
    Builder::<tauri::Wry>::new()
        // A failed command resolves to `{ status: "error", error }` rather than rejecting: the
        // webview checks `result.status` (tauri-specta's default is `Throw`).
        .error_handling(ErrorHandlingMode::Result)
        .commands(collect_commands![
            ask::ask,
            added_models::models_pick_file,
            app_icons::app_icon,
            overlay::overlay_look,
            note_window::note_hide,
            main_window::onboarding_done,
            typed::dictation_placed,
            note_window::note_open_on,
            note_window::note_meeting_notes,
            banner::banner_height,
            banner::banner_click,
            banner::banner_answer,
            circle::circle_press,
        ])
        .events(collect_events![
            overlay::OverlayLook,
            circle::CircleState,
            circle::CircleSound,
            circle::CircleWords,
            banner::BannerState,
            meeting::MeetingRecording,
            meeting_delete::MeetingDeleted,
        ])
        .typ::<answers::DictationDetail>()
        .typ::<commands::DictionaryInfo>()
        .typ::<commands::InsightsInfo>()
        .typ::<history_actions::HistoryEntry>()
        .typ::<meeting::MeetingRow>()
        .typ::<meeting::MeetingStatus>()
        .typ::<protocol::AgentLink>()
        .typ::<protocol::Calendar>()
        .typ::<protocol::CalendarAccount>()
        .typ::<protocol::Check>()
        .typ::<protocol::ConfigSet>()
        .typ::<protocol::DayNote>()
        .typ::<protocol::Folder>()
        .typ::<protocol::HistoryText>()
        .typ::<protocol::KeyCaptured>()
        .typ::<protocol::KeyDone>()
        .typ::<protocol::LiveEvent>()
        .typ::<protocol::LogTail>()
        .typ::<protocol::Login>()
        .typ::<protocol::MeetingAudio>()
        .typ::<protocol::MeetingHit>()
        .typ::<protocol::Mic>()
        .typ::<protocol::Model>()
        .typ::<protocol::ModelFile>()
        .typ::<protocol::ModelsCatalog>()
        .typ::<protocol::ModelSuggestion>()
        .typ::<protocol::PullProgress>()
        .typ::<protocol::Recording>()
        .typ::<protocol::SettingChoices>()
        .typ::<protocol::Status>()
        .typ::<protocol::NewVersion>()
        .typ::<utter_common::writeup::WriteUp>()
        .constant(
            "SYSTEM_MICROPHONE",
            utter_common::settings::SYSTEM_MICROPHONE,
        )
}

/// Builds and runs the app until `utter stop`, the menu bar icon's Quit or the window asks it
/// to quit.
pub fn run() -> tauri::Result<()> {
    let tauri_context = tauri::generate_context!();
    app_log::start(&tauri_context.config().identifier);

    let specta = specta_builder();
    let builder = tauri::Builder::default()
        // tao would register for raw keyboard input while a window of ours is in front, and
        // Windows then seems to leave out this process's own key hook (os-integration.md,
        // pitfall 1). Utter reads no device events. Does nothing on macOS.
        .device_event_filter(tauri::DeviceEventFilter::Always)
        // A second launch (the Start menu, on Windows) shows the running copy's window as it was
        // left; registered first, as the plugin requires.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            main_window::open_on(app, main_window::LAST);
        }))
        // The file picker Settings → AI & Models opens to add a model, from Rust only.
        .plugin(tauri_plugin_dialog::init());
    #[cfg(target_os = "macos")]
    let builder = builder
        .plugin(tauri_nspanel::init())
        .enable_macos_default_menu(false);

    let app = builder
        .invoke_handler(specta.invoke_handler())
        .on_menu_event(|app, event| {
            tray::menu_event(app, &event);
            main_window::menu_event(app, &event);
        })
        .setup(move |app| {
            specta.mount_events(app)?;
            let handle = app.handle().clone();
            let config_dir = handle.path().app_config_dir()?;
            let data_dir = handle.path().app_local_data_dir()?;
            // Before any file is opened: two copies would write over each other's.
            match one_copy::take(&data_dir) {
                Ok(Some(only)) => {
                    app.manage(only);
                }
                Ok(None) => {
                    tracing::warn!("Utter is running already; this copy ends");
                    std::process::exit(0);
                }
                Err(error) => {
                    tracing::error!(%error, "whether another copy runs is not known");
                }
            }
            let models_dir = data_dir.join("models");
            let settings = Arc::new(settings::SettingsStore::load(&config_dir));
            notices::init(&config_dir);
            let dictionary = Arc::new(dictionary::DictionaryStore::load(&config_dir));
            let cleanup = cleanup::Cleanup::new(
                handle.path().resource_dir().ok().as_deref(),
                &data_dir,
                &models_dir,
                Arc::clone(&settings),
            );
            let history = history::History::open(&data_dir).map(Arc::new);
            match &history {
                Ok(history) => start_history_sweep(Arc::clone(history), Arc::clone(&settings)),
                Err(error) => tracing::error!(%error, "History is unavailable"),
            }
            let learning = learning::Learning::new(
                handle.clone(),
                Arc::clone(&settings),
                Arc::clone(&dictionary),
                history.as_ref().ok().cloned(),
                &config_dir,
            );
            // One loaded speech model shared by dictation and live meeting transcription.
            let speech = Arc::new(utter_engines::asr::Shared::default());
            app.manage(Arc::clone(&speech));
            let dictation = dictation::Dictation::start(
                handle.clone(),
                Arc::clone(&settings),
                Arc::clone(&dictionary),
                cleanup.clone(),
                history.as_ref().ok().cloned(),
                Arc::clone(&learning),
                speech,
                models_dir.clone(),
            );
            app.manage(Arc::clone(&learning));
            let hotkeys = hotkey::HotkeyService::start(
                app.handle().clone(),
                dictation.clone(),
                learning,
                &settings.get(),
            );
            // Electron apps build their accessibility tree only when asked, so ask ahead of a dictation.
            utter_platform::context::watch_electron_apps();
            app.manage(Arc::clone(&settings));
            app.manage(dictionary);
            app.manage(dictation);
            app.manage(typed::Handed::default());
            app.manage(cleanup);
            app.manage(hotkeys);
            let recording = handle.clone();
            app.manage(meeting_transcript::SummaryHelper::new(
                handle.path().resource_dir().ok().as_deref(),
                &data_dir,
                move || {
                    recording
                        .try_state::<Arc<meeting::Meetings>>()
                        .is_some_and(|meetings| meetings.is_recording())
                },
            ));
            app.manage(meeting_words::WordsHelper::new(
                handle.path().resource_dir().ok().as_deref(),
                &data_dir,
            ));
            naming::forget_voice_memory(&data_dir, &models_dir);
            app.manage(Arc::new(folders::Folders::new(&data_dir)));
            app.manage(notes::Notes::new(&data_dir));
            note_window::init(&handle);
            let meetings = Arc::new(meeting::Meetings::new(&data_dir, &models_dir));
            // A kept meeting is transcribed after Stop.
            meetings.transcribe_with(handle.clone());
            {
                // A meeting recording stops and is kept when the computer sleeps.
                let meetings = Arc::clone(&meetings);
                utter_platform::power::watch(move |power| match power {
                    utter_platform::power::Power::Sleeping => meetings.sleeping(),
                    utter_platform::power::Power::Woke => meetings.woke(),
                });
            }
            app.manage(meetings);
            // The window plays a dictation's recording through the asset protocol, which reaches
            // the recordings' folder and, once `meeting.audio` lets them through, the meeting
            // halves asked for; nothing else (its scope in tauri.conf.json is empty).
            if let Ok(history) = &history
                && let Err(error) = app
                    .asset_protocol_scope()
                    .allow_directory(history.audio_dir(), false)
            {
                tracing::warn!(%error, "the window cannot play recordings");
            }
            app.manage(commands::HistoryState(history));
            app.manage(Arc::new(commands::Models::new(models_dir)));
            // Old audio the settings no longer keep, now and once a day.
            audio_cleanup::start(handle.clone());
            {
                let handle = handle.clone();
                settings.on_change(move |s| {
                    overlay::settings_changed(&handle, s);
                    tray::nudge();
                });
            }
            overlay::create(&handle)?;
            tray::create(&handle)?;
            app.manage(calls::Calls::start(handle.clone()));
            call_mic::start(handle.clone());
            call_names::start(handle.clone());
            overlay::settings_changed(&handle, &settings.get());
            updates::start(Arc::clone(&settings));
            // The `utter` command's socket, and hand edits of settings.toml.
            control::start(&handle);
            Ok(())
        })
        .build(tauri_context)?;

    // Set between build() and run(): the Dock icon shows only while the window is open.
    #[cfg(target_os = "macos")]
    let mut app = app;
    #[cfg(target_os = "macos")]
    app.set_activation_policy(tauri::ActivationPolicy::Accessory);

    tracing::info!(version = utter_common::version::LINE, "Utter started");
    app.run(|app, event| match event {
        // Running now, with the Dock icon off: the window opens if a dictation could not start.
        RunEvent::Ready => main_window::open_if_needed(app),
        // Utter opened again from Finder, Spotlight or the Dock.
        #[cfg(target_os = "macos")]
        // Opening Utter again (the Dock, Finder, Spotlight): the window as it was left.
        RunEvent::Reopen { .. } => main_window::open_on(app, main_window::LAST),
        // The overlay hiding is not quitting; only `utter stop` (code Some) is.
        RunEvent::ExitRequested {
            code: None, api, ..
        } => api.prevent_exit(),
        // The helpers never outlive the app (on Windows their Job Objects also see to it).
        RunEvent::Exit => {
            // Restore the clipboard now if a paste's restore timer has not fired yet.
            utter_platform::delivery::restore_now();
            let meetings = app.state::<Arc<meeting::Meetings>>();
            // Deleted meetings still waiting for Undo, before a recording kept now could join one.
            meeting_delete::quit(&meetings, utter_platform::trash::trash);
            meetings.close();
            meeting_transcript::quit(app);
            app.state::<cleanup::Cleanup>().quit();
            app.state::<Arc<meeting_transcript::SummaryHelper>>().quit();
            app.state::<Arc<meeting_words::WordsHelper>>().quit();
            // Tauri's own cleanup, which `exit_now` would otherwise skip.
            app.cleanup_before_exit();
            tracing::info!("Utter quit");
            // Not `exit`: another thread may still be inside the engines' C++ code.
            utter_engines::exit_now(0);
        }
        _ => {}
    });
    Ok(())
}

/// Applies the retention setting now and every hour after.
fn start_history_sweep(history: Arc<history::History>, settings: Arc<settings::SettingsStore>) {
    let spawned = std::thread::Builder::new()
        .name("utter-history-sweep".into())
        .spawn(move || {
            loop {
                if let Some(retention) = settings.retention_to_apply() {
                    match history.sweep(retention.into(), history::now_ms()) {
                        Ok(0) => {}
                        Ok(removed) => tracing::info!(removed, "old dictations deleted"),
                        Err(error) => tracing::warn!(%error, "History sweep failed"),
                    }
                }
                std::thread::sleep(HISTORY_SWEEP_INTERVAL);
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "the History sweep could not start");
    }
}

/// A random version-4 UUID in its text form, upper-case as Utter's files write them.
pub(crate) fn new_uuid() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    // Each `RandomState` is seeded afresh by the OS.
    let high = RandomState::new().hash_one(nanos);
    let low = RandomState::new().hash_one(nanos.wrapping_add(1));
    let mut b = (u128::from(high) << 64 | u128::from(low)).to_be_bytes();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02X}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

#[cfg(test)]
mod tests {
    use specta_typescript::Typescript;

    /// `src/bindings.ts` is what the commands and events export; `UPDATE_BINDINGS=1` rewrites it.
    #[test]
    fn bindings_are_current() {
        let committed = concat!(env!("CARGO_MANIFEST_DIR"), "/../src/bindings.ts");
        let fresh = std::env::temp_dir().join(format!("utter-bindings-{}.ts", std::process::id()));
        super::specta_builder()
            .export(Typescript::default(), &fresh)
            .expect("bindings export");
        let fresh_text = std::fs::read_to_string(&fresh).expect("exported bindings");
        let _ = std::fs::remove_file(&fresh);
        if std::env::var_os("UPDATE_BINDINGS").is_some() {
            std::fs::write(committed, &fresh_text).expect("write bindings");
            return;
        }
        let current = std::fs::read_to_string(committed).unwrap_or_default();
        assert!(
            current == fresh_text,
            "src/bindings.ts is stale: run `UPDATE_BINDINGS=1 cargo test -p utter-app bindings`"
        );
    }
}
