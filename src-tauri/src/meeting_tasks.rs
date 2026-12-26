//! A meeting's tasks in the app: one ticked or unticked in its file (`meeting.tick`), and
//! `meeting.tasks`, a one-time job that rewrites the action items of meetings summarized before
//! items said who does them and by when, from each saved summary (never the transcript) on Gemma
//! on this computer, whatever summary model is chosen: `utter meeting tasks` is the person asking
//! for it.

use std::path::Path;
use std::sync::Arc;

use tauri::{AppHandle, Manager};
use utter_common::protocol::TasksRewritten;
use utter_core::meetings::MeetingRecord;
use utter_core::meetings::summary::{MeetingPrompt, SummaryError};
use utter_core::meetings::tasks;

use crate::meeting::Meetings;
use crate::meeting_gists::ids;
use crate::meeting_transcript::{GemmaWriter, read_record, resolve, unless_written_up, written};

/// Why a task of a meeting being written up is not ticked.
const BEING_WRITTEN_UP: &str = "This meeting is being written up; tick its tasks once it is done.";

/// The day the meeting started on, in this computer's time, from which its tasks' due days are
/// worked out.
pub(crate) fn local_day(record: &MeetingRecord) -> i64 {
    let offset = utter_platform::clock::offset_seconds(record.started_at * 1000);
    tasks::day_of(record.started_at + offset)
}

/// Ticks (`done`) or unticks the action item at `index` of the meeting `id`, which must still
/// read `text`; answers `done`.
pub fn tick(app: &AppHandle, id: &str, index: u32, text: &str, done: bool) -> Result<bool, String> {
    let dir = app.state::<Arc<Meetings>>().folder().to_owned();
    let id = resolve(&dir, Some(id))?;
    unless_written_up(&id, BEING_WRITTEN_UP, || {
        tick_in(&dir, &id, index, text, done)
    })
}

/// [`tick`] on the meeting files in `dir`.
fn tick_in(dir: &Path, id: &str, index: u32, text: &str, done: bool) -> Result<bool, String> {
    let mut record = read_record(dir, id)?;
    let item = record
        .summary
        .as_mut()
        .and_then(|summary| summary.action_items.get_mut(index as usize))
        .filter(|item| item.text == text)
        .ok_or("This task has changed since it was shown; look at the meeting again.")?;
    item.done = done;
    written(dir, &record);
    Ok(done)
}

/// Rewrites the action items saved as plain lines on Gemma; an error when Gemma cannot run or
/// stops answering.
pub fn rewrite_plain(app: &AppHandle) -> Result<TasksRewritten, String> {
    let gemma = GemmaWriter::new(app)?;
    let dir = app.state::<Arc<Meetings>>().folder().to_owned();
    backfill(&dir, &local_day, &mut |prompt| gemma.ask(prompt))
}

/// Asks `ask` to rewrite the plain action items of each meeting in `dir` that has any, oldest
/// first, from its speakers, points and those items, and writes each meeting as it comes, the
/// due days worked out from `day_of` the meeting. A meeting being written up, or whose summary
/// changed while it was asked, is left for its own summary. A reply that does not give every
/// item back is counted and the meeting left as it was; an error about the model or the
/// connection stops the job, what was written staying written.
fn backfill(
    dir: &Path,
    day_of: &dyn Fn(&MeetingRecord) -> i64,
    ask: &mut dyn FnMut(&MeetingPrompt) -> Result<String, SummaryError>,
) -> Result<TasksRewritten, String> {
    let mut done = TasksRewritten::default();
    for id in ids(dir) {
        let Ok(record) = read_record(dir, &id) else {
            continue;
        };
        let Some(asked) = record
            .summary
            .clone()
            .filter(|s| s.action_items.iter().any(|item| item.plain))
        else {
            continue;
        };
        let speakers = record.task_owners();
        let reply = match ask(&tasks::rewrite_prompt(&speakers, &asked)) {
            Ok(reply) => reply,
            Err(error) if error.is_about_the_reply() => {
                done.unreadable += 1;
                continue;
            }
            Err(error) => return Err(error.to_string()),
        };
        let Some(items) = tasks::rewritten(&asked, &reply, &speakers, Some(day_of(&record))) else {
            tracing::info!(meeting = %id, "tasks: the reply did not give every item back");
            done.unreadable += 1;
            continue;
        };
        let saved = unless_written_up(&id, "", || {
            let mut fresh = read_record(dir, &id)?;
            match fresh.summary.as_mut() {
                Some(now) if *now == asked => now.action_items = items,
                _ => return Ok(false),
            }
            written(dir, &fresh);
            Ok(true)
        });
        if saved == Ok(true) {
            tracing::info!(meeting = %id, "tasks rewritten");
            done.written += 1;
        } else {
            done.busy += 1;
        }
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use utter_core::meetings::summary::MeetingSummary;
    use utter_core::meetings::tasks::ActionItem;
    use utter_core::time::days_from_civil;

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("utter-tasks-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a temporary folder");
        dir
    }

    /// A meeting started at `started` (Unix seconds) whose summary has `items` (JSON, as a
    /// meeting file holds them).
    fn record(id: &str, started: i64, items: serde_json::Value) -> MeetingRecord {
        let mut record = MeetingRecord::new_call(id.into(), started);
        record.title = id.into();
        record.summary = Some(MeetingSummary {
            points: vec!["Asha shares the deck.".into()],
            action_items: serde_json::from_value(items).expect("items"),
            gist: None,
            ..MeetingSummary::default()
        });
        record
    }

    fn items(dir: &Path, id: &str) -> Vec<ActionItem> {
        read_record(dir, id)
            .expect("the record")
            .summary
            .expect("a summary")
            .action_items
    }

    /// A tick is saved in the file, an untick too; a task changed since it was shown, or one
    /// past the end, is refused and nothing changes.
    #[test]
    fn a_tick_is_saved_in_the_meeting_file() {
        let dir = folder("tick");
        let id = "2026-11-02T09-00-00Z-AAAA";
        written(
            &dir,
            &record(
                id,
                0,
                serde_json::json!([{"text": "Send the deck", "owner": "You"}, "Asha: Book it"]),
            ),
        );
        assert_eq!(tick_in(&dir, id, 0, "Send the deck", true), Ok(true));
        assert!(items(&dir, id)[0].done);
        let file =
            std::fs::read_to_string(dir.join(format!("{id}.meeting.json"))).expect("the file");
        assert!(file.contains("\"done\" : true"), "{file}");
        // An old plain item can be ticked too.
        assert_eq!(tick_in(&dir, id, 1, "Asha: Book it", true), Ok(true));
        assert!(items(&dir, id)[1].done);
        assert_eq!(tick_in(&dir, id, 0, "Send the deck", false), Ok(false));
        assert!(!items(&dir, id)[0].done);
        assert!(tick_in(&dir, id, 0, "Send the file", true).is_err());
        assert!(tick_in(&dir, id, 5, "Send the deck", true).is_err());
        assert!(!items(&dir, id)[0].done);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Plain items are rewritten from the saved summary, a ticked one kept; a meeting with
    /// none plain is not asked; a reply missing an item leaves the meeting as it was; a run
    /// again asks only what is left.
    #[test]
    fn plain_items_are_rewritten_from_the_saved_summary() {
        let dir = folder("backfill");
        let a = "2026-11-02T09-00-00Z-AAAA";
        let b = "2026-11-02T10-00-00Z-BBBB";
        let c = "2026-11-02T11-00-00Z-CCCC";
        written(
            &dir,
            &record(
                a,
                0,
                serde_json::json!(["You to send the deck by Friday", {"text": "Asha: Book it", "done": true}]),
            ),
        );
        written(
            &dir,
            &record(
                b,
                0,
                serde_json::json!([{"text": "Send it", "owner": "You"}]),
            ),
        );
        written(
            &dir,
            &record(
                c,
                0,
                serde_json::json!(["Speaker 2: Call the bank", "Fix it"]),
            ),
        );
        let mut asked = Vec::new();
        let monday = |_: &MeetingRecord| days_from_civil(2026, 11, 2);
        let done = backfill(&dir, &monday, &mut |prompt| {
            asked.push(prompt.user.clone());
            Ok(if prompt.user.contains("send the deck") {
                "ACTION ITEMS:\n- You: Send the deck {by Friday}".into()
            } else {
                "ACTION ITEMS:\n- Speaker 2: Call the bank".into()
            })
        })
        .expect("ran");
        assert_eq!(
            done,
            TasksRewritten {
                written: 1,
                unreadable: 1,
                busy: 0
            }
        );
        assert_eq!(asked.len(), 2, "the meeting with none plain is not asked");
        let rewritten = items(&dir, a);
        assert_eq!(
            (
                rewritten[0].owner.as_deref(),
                rewritten[0].text.as_str(),
                rewritten[0].due.as_deref(),
                rewritten[0].plain
            ),
            (Some("You"), "Send the deck", Some("2026-11-06"), false)
        );
        assert!(rewritten[1].done);
        assert!(items(&dir, c).iter().all(|item| item.plain));
        let markdown = std::fs::read_to_string(dir.join(format!("{a}.md"))).expect("the Markdown");
        assert!(
            markdown.contains("- [ ] Send the deck (due Fri 6 Nov)"),
            "{markdown}"
        );
        let mut again = 0;
        backfill(&dir, &monday, &mut |_| {
            again += 1;
            Ok("ACTION ITEMS:\n- Speaker 2: Call the bank\n- Fix it".into())
        })
        .expect("ran");
        assert_eq!(again, 1, "only the meeting still plain is asked");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
