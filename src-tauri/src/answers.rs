//! Control-socket answers for History, Words, meetings, Insights and the debug tools. None asks
//! for confirmation: running the `utter` command is the person's confirmation.

use crate::commands::{self, DictionaryInfo, ExportSummary, HistoryState};
use crate::debug_actions;
use crate::dictation::{Dictation, Redo};
use crate::dictionary::DictionaryStore;
use crate::history_actions::{self, HistoryEntry};
use crate::learning::Learning;
use crate::meeting::{self, Meetings};
use crate::notes::Notes;
use serde::Serialize;
use std::sync::Arc;
use tauri::{AppHandle, Manager};
use utter_common::protocol::{Command, ErrorKind, HistoryText, Recording, Reply};
use utter_core::dictionary::{DictionaryEntry, Snippet};

/// Answers one of this module's commands; `None` for any other.
pub fn answer(app: &AppHandle, command: &Command) -> Option<Result<Reply, String>> {
    let result = match command {
        Command::HistoryList { query, limit } => history_list(app, query, *limit),
        Command::HistoryShow { id } => history_show(app, id),
        Command::HistoryRm { id } => history_rm(app, id),
        Command::HistoryClear => history_clear(app),
        Command::HistoryExport { folder } => history_export(app, folder),
        // Retry transcribes the recording again and puts the words on the clipboard; Clean Again
        // runs only cleanup, over the words as heard.
        Command::HistoryRetry { id } => resolve(app, id).and_then(|id| {
            app.state::<Dictation>()
                .redo(Redo::Retry, &id)
                .map(|text| Reply::done(serde_json::json!({ "text": text })))
        }),
        Command::HistoryCleanAgain { id } => resolve(app, id).and_then(|id| {
            app.state::<Dictation>()
                .redo(Redo::CleanAgain, &id)
                .map(|_| Reply::done(()))
        }),
        Command::HistoryUndoCleanAgain { id } => with_history(app, id, |history, id| {
            history.undo_clean_again(&id).map(Reply::done)
        }),
        Command::HistoryAudio { id } => history_audio(app, id),
        Command::HistoryCopy { id } => with_history(app, id, |history, id| {
            history_actions::copy_dictation(history, &id)
                .map(|text| Reply::done(HistoryText { id, text }))
        }),
        Command::WordsList { query } => Ok(Reply::done(words(app, query, None))),
        Command::WordsAdd { word, write, was } => words_add(app, word, write, was.as_deref()),
        Command::WordsRm { word } => words_rm(app, word),
        Command::WordsRestore { word } => app
            .state::<Arc<DictionaryStore>>()
            .restore_removed(word)
            .map(|_| Reply::done(words(app, "", None))),
        Command::SnippetAdd {
            command,
            payload,
            was,
        } => snippet_add(app, command, payload, was.as_deref()),
        Command::SnippetRm { command } => snippet_rm(app, command),
        Command::WordsImport { text } => words_import(app, text),
        Command::WordsExport => Ok(Reply::done(
            app.state::<Arc<DictionaryStore>>().export_text(),
        )),
        Command::MeetingStatus => Ok(Reply::done(meeting::status(app))),
        Command::MeetingStart { title, .. } => Ok(match meeting::start(app, title.clone()) {
            Ok(status) => Reply::done(status),
            Err(refused) => Reply {
                fix: refused.fix,
                ..Reply::failed(ErrorKind::Failed, refused.why)
            },
        }),
        Command::MeetingStop => meeting::stop(app).map(Reply::done),
        Command::MeetingList => Ok(Reply::done(app.state::<Arc<Meetings>>().rows())),
        Command::MeetingSearch { query, limit } => Ok(Reply::done(crate::meeting_search::search(
            app, query, *limit,
        ))),
        Command::MeetingShow { id } => {
            crate::meeting_transcript::show(app, id.as_deref()).map(Reply::done)
        }
        Command::MeetingWriteup { id } => {
            crate::meeting_transcript::writeup(app, id.as_deref()).map(Reply::done)
        }
        Command::MeetingAudio { id } => crate::meeting_transcript::audio(app, id).map(Reply::done),
        Command::MeetingNote { text, event } => {
            let meetings = app.state::<Arc<Meetings>>();
            // Notes written before a call go with the calendar event, read as it is now.
            let event = event
                .as_deref()
                .filter(|_| !meetings.is_recording())
                .and_then(|id| crate::calendar::find(id, crate::history::now_ms()))
                .map(meeting::NotesEvent::from);
            meetings.note(text, event).map(|()| Reply::done(()))
        }
        Command::CalendarNext => Ok(Reply::done(crate::calendar::next(crate::history::now_ms()))),
        Command::MeetingNoteUndo => app.state::<Arc<Meetings>>().note_undo().map(Reply::done),
        Command::NoteGet { date } => crate::notes::Notes::day(date.as_deref())
            .and_then(|day| app.state::<Notes>().get(&day))
            .map(Reply::done),
        Command::NoteSet { date, text, was } => crate::notes::Notes::day(Some(date))
            .and_then(|day| app.state::<Notes>().set(&day, text, was))
            .inspect(|note| crate::notes::changed(app, &note.date))
            .map(Reply::done),
        Command::NoteAdd { text, date } => crate::notes::Notes::day(date.as_deref())
            .and_then(|day| app.state::<Notes>().add(&day, text))
            .inspect(|note| crate::notes::changed(app, &note.date))
            .map(Reply::done),
        Command::NoteOpen => crate::note_window::show(app).map(|()| Reply::done(())),
        Command::ClaudeLogin => crate::claude_login::open(app).map(|()| Reply::done(())),
        Command::MeetingTranscribe { id } => {
            crate::meeting_transcript::transcribe_again(app, id.as_deref()).map(Reply::done)
        }
        Command::MeetingName { id, label, name } => {
            crate::naming::name(app, id.as_deref(), *label, name).map(Reply::done)
        }
        Command::MeetingDelete { id } => crate::meeting_delete::delete(app, id).map(Reply::done),
        Command::MeetingDeleteUndo { id } => crate::meeting_delete::undo(app, id).map(Reply::done),
        Command::MeetingGists => crate::meeting_gists::write_missing(app).map(Reply::done),
        Command::MeetingTick {
            id,
            index,
            text,
            done,
        } => crate::meeting_tasks::tick(app, id, *index, text, *done).map(Reply::done),
        Command::MeetingTasks => crate::meeting_tasks::rewrite_plain(app).map(Reply::done),
        Command::MeetingFile { id, folder, series } => {
            crate::folders::file(app, id.as_deref(), folder.as_deref(), *series).map(Reply::done)
        }
        Command::FoldersList => crate::folders::list(app).map(Reply::done),
        Command::FoldersRename { name, new_name } => {
            crate::folders::rename(app, name, new_name).map(Reply::done)
        }
        Command::FoldersDelete { name } => crate::folders::delete(app, name).map(Reply::done),
        Command::Stats => app
            .state::<HistoryState>()
            .get()
            .and_then(|history| commands::insights(&history))
            .map(Reply::done),
        Command::DebugOverlay { show } => {
            debug_actions::debug_overlay(app, *show);
            Ok(Reply::done(()))
        }
        Command::DebugNotice { kind } => debug_actions::debug_notice(app, kind).map(Reply::done),
        Command::DebugCorrections => Ok(Reply::done(debug_actions::correction_counts(
            &app.state::<Arc<Learning>>(),
        ))),
        _ => return None,
    };
    Some(result)
}

/// The full id of the dictation `id` names: an exact id, or the one id that starts with it.
fn resolve(app: &AppHandle, id: &str) -> Result<String, String> {
    let id = id.trim();
    let history = app.state::<HistoryState>().get()?;
    if history.get(id)?.is_some() {
        return Ok(id.to_owned());
    }
    let ids = history.search("")?.into_iter().map(|item| item.id);
    id_with_prefix(ids, id)
}

/// The one id among `ids` that starts with `id`, ignoring case; an empty `id` names none.
fn id_with_prefix(ids: impl Iterator<Item = String>, id: &str) -> Result<String, String> {
    if id.is_empty() {
        return Err("no dictation id given; `utter history list` shows them".to_owned());
    }
    let wanted = id.to_uppercase();
    let found: Vec<String> = ids
        .filter(|full| full.to_uppercase().starts_with(&wanted))
        .collect();
    match found.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err(format!(
            "no dictation \"{id}\"; `utter history list` shows them"
        )),
        _ => Err(format!(
            "\"{id}\" starts {} dictations' ids; give more of it",
            found.len()
        )),
    }
}

/// Runs `work` on History with the full id of the dictation `id` names.
fn with_history(
    app: &AppHandle,
    id: &str,
    work: impl FnOnce(&crate::history::History, String) -> Result<Reply, String>,
) -> Result<Reply, String> {
    let id = resolve(app, id)?;
    let history = app.state::<HistoryState>().get()?;
    work(&history, id)
}

fn history_audio(app: &AppHandle, id: &str) -> Result<Reply, String> {
    with_history(app, id, |history, id| {
        let path = history.recording(&id)?.map(|p| p.display().to_string());
        Ok(Reply::done(Recording { id, path }))
    })
}

/// `ms` as local date and time, `2026-10-14 09:30`.
pub(crate) fn local_time(ms: i64) -> String {
    let offset = utter_platform::clock::offset_seconds(ms);
    let t = utter_core::time::Civil::from_seconds(ms.div_euclid(1000) + offset);
    format!("{} {:02}:{:02}", t.date(), t.hour, t.minute)
}

fn history_list(app: &AppHandle, query: &str, limit: Option<u32>) -> Result<Reply, String> {
    let rows = history_actions::list(app, query, limit.map(|limit| limit as usize))?;
    Ok(Reply::done(rows))
}

/// One dictation, as `history.show` answers.
#[derive(Debug, Serialize, specta::Type)]
pub struct DictationDetail {
    entry: HistoryEntry,
    /// What cleanup changed, as runs of `equal`, `deleted` and `inserted`.
    changes: Vec<history_actions::DiffSegment>,
    /// The words as heard and as cleaned.
    heard: String,
    cleaned: String,
    /// The person's correction (`utter history correct`).
    corrected: Option<String>,
    /// The recording kept with it.
    recording: Option<String>,
}

fn history_show(app: &AppHandle, id: &str) -> Result<Reply, String> {
    let id = resolve(app, id)?;
    let history = app.state::<HistoryState>().get()?;
    let item = history.get(&id)?.ok_or(history_actions::GONE)?;
    let entry = history_actions::entries(app, &history, [item.clone()])
        .pop()
        .ok_or(history_actions::GONE)?;
    Ok(Reply::done(DictationDetail {
        entry,
        changes: history_actions::diff(&item.raw_transcript, &item.cleaned_text),
        heard: item.raw_transcript.clone(),
        cleaned: item.cleaned_text.clone(),
        corrected: item.corrected_text.clone(),
        recording: history.recording(&id)?.map(|p| p.display().to_string()),
    }))
}

fn history_rm(app: &AppHandle, id: &str) -> Result<Reply, String> {
    let id = resolve(app, id)?;
    let history = app.state::<HistoryState>().get()?;
    let deleted = history.delete(&id)?;
    Ok(Reply::done(
        serde_json::json!({ "id": id, "deleted": deleted }),
    ))
}

fn history_clear(app: &AppHandle) -> Result<Reply, String> {
    let history = app.state::<HistoryState>().get()?;
    let removed = history.clear()?;
    Ok(Reply::done(serde_json::json!({ "deleted": removed })))
}

fn history_export(app: &AppHandle, folder: &str) -> Result<Reply, String> {
    let destination = std::path::Path::new(folder);
    if !destination.is_dir() {
        return Err(format!("{folder} is not a folder"));
    }
    let history = app.state::<HistoryState>().get()?;
    let summary = history.export(destination, crate::history::now_ms())?;
    Ok(Reply::done(ExportSummary {
        dictations: summary.dictations as u32,
        recordings: summary.recordings as u32,
        folder_name: summary
            .folder
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
        folder_path: summary.folder.display().to_string(),
    }))
}

/// The Writing page's data matching `query`, with an optional notice.
fn words(app: &AppHandle, query: &str, notice: Option<String>) -> DictionaryInfo {
    commands::dictionary_info(&app.state::<Arc<DictionaryStore>>().get(), query, notice)
}

fn words_add(app: &AppHandle, word: &str, write: &str, was: Option<&str>) -> Result<Reply, String> {
    let store = app.state::<Arc<DictionaryStore>>();
    // A word already there is edited in place, matched as the store's duplicate check matches.
    // With `was`, that word is renamed.
    let named = was.unwrap_or(word);
    let existing = entry_id(&store.get().entries, named);
    if let Some(was) = was
        && existing.is_none()
    {
        return Err(format!("\"{was}\" is not in Words"));
    }
    store.save_entry(word, write, existing.as_deref())?;
    Ok(Reply::done(words(app, "", None)))
}

fn words_rm(app: &AppHandle, word: &str) -> Result<Reply, String> {
    let store = app.state::<Arc<DictionaryStore>>();
    let entries = store.get().entries;
    let id = entries
        .iter()
        .find(|e| e.id.0 == word)
        .map(|e| e.id.0.clone())
        .or_else(|| entry_id(&entries, word))
        .ok_or_else(|| format!("\"{word}\" is not in Words"))?;
    store.remove_entry(&id)?;
    Ok(Reply::done(words(app, "", None)))
}

fn snippet_add(
    app: &AppHandle,
    command: &str,
    payload: &str,
    was: Option<&str>,
) -> Result<Reply, String> {
    let store = app.state::<Arc<DictionaryStore>>();
    // A trigger already there gets the new text. With `was`, that snippet is renamed.
    let existing = snippet_id(&store.get().snippets, was.unwrap_or(command));
    if let Some(was) = was
        && existing.is_none()
    {
        return Err(format!("no snippet \"{was}\""));
    }
    store.save_snippet(command, payload, existing.as_deref())?;
    Ok(Reply::done(words(app, "", None)))
}

fn snippet_rm(app: &AppHandle, command: &str) -> Result<Reply, String> {
    let store = app.state::<Arc<DictionaryStore>>();
    let snippets = store.get().snippets;
    let id = snippets
        .iter()
        .find(|s| s.id.0 == command)
        .map(|s| s.id.0.clone())
        .or_else(|| snippet_id(&snippets, command))
        .ok_or_else(|| format!("no snippet \"{command}\""))?;
    store.remove_snippet(&id)?;
    Ok(Reply::done(words(app, "", None)))
}

fn words_import(app: &AppHandle, text: &str) -> Result<Reply, String> {
    let (_, imported) = app.state::<Arc<DictionaryStore>>().import(text)?;
    let skipped = if imported.skipped > 0 {
        format!(", {} skipped as empty", imported.skipped)
    } else {
        String::new()
    };
    let summary = format!(
        "Imported: {} added, {} updated{skipped}.",
        imported.added, imported.updated
    );
    Ok(Reply::done(words(app, "", Some(summary))))
}

/// The id of the Words entry for `word`, compared as the store compares words for duplicates.
fn entry_id(entries: &[DictionaryEntry], word: &str) -> Option<String> {
    entries
        .iter()
        .find(|e| DictionaryEntry::same_word(&e.word, word))
        .map(|e| e.id.0.clone())
}

/// The id of the snippet triggered by `command`, compared as the store compares triggers.
fn snippet_id(snippets: &[Snippet], command: &str) -> Option<String> {
    snippets
        .iter()
        .find(|s| DictionaryEntry::same_word(&s.command, command))
        .map(|s| s.id.0.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use utter_core::dictionary::{Id, Kind, Source};

    #[test]
    fn a_dictation_id_prefix_must_name_exactly_one() {
        let ids = || ["AB12-0001".to_owned(), "AB13-0002".to_owned()].into_iter();
        assert_eq!(id_with_prefix(ids(), "ab12").as_deref(), Ok("AB12-0001"));
        assert!(id_with_prefix(ids(), "AB1").is_err());
        assert!(id_with_prefix(ids(), "ff").is_err());
        // An empty prefix starts every id; it must not pick the only dictation.
        assert!(id_with_prefix(["AB12-0001".to_owned()].into_iter(), "").is_err());
    }

    #[test]
    fn a_canonically_equal_word_or_trigger_finds_the_existing_one() {
        let precomposed = "Caf\u{e9}";
        let combining = "Cafe\u{301}";
        let entry = DictionaryEntry::new(
            Id("w1".into()),
            precomposed.into(),
            Kind::Boost,
            None,
            Source::Manual,
        );
        assert_eq!(entry_id(&[entry], combining).as_deref(), Some("w1"));
        let snippet = Snippet {
            id: Id("s1".into()),
            command: combining.into(),
            payload: "x".into(),
        };
        assert_eq!(snippet_id(&[snippet], precomposed).as_deref(), Some("s1"));
    }
}
