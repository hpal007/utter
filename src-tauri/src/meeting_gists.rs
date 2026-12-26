//! `meeting.gists`: a one-time job that writes a gist, the line under a meeting's title in the
//! list, for each meeting summarized before the summary wrote one. Each gist comes from the
//! saved title and key points, never the transcript, on Gemma on this computer, whatever
//! summary model is chosen: `utter meeting gists` is the person asking for it.

use std::path::Path;
use std::sync::Arc;

use tauri::{AppHandle, Manager};
use utter_common::protocol::GistsWritten;
use utter_core::meetings::summary::{self, MeetingPrompt, SummaryError};

use crate::meeting::Meetings;
use crate::meeting_transcript::{GemmaWriter, read_record, unless_written_up, written};

/// Writes the missing gists on Gemma; an error when Gemma cannot run or stops answering.
pub fn write_missing(app: &AppHandle) -> Result<GistsWritten, String> {
    let gemma = GemmaWriter::new(app)?;
    let dir = app.state::<Arc<Meetings>>().folder().to_owned();
    backfill(&dir, &mut |prompt| gemma.ask(prompt))
}

/// Asks `ask` for the gist of each meeting in `dir` with a summary and no gist, oldest first,
/// and writes each one as it comes. A meeting being written up, or whose summary changed while
/// it was asked, is left for its own summary's gist. A reply that is not a gist is counted and
/// the meeting left without one; an error about the model or the connection stops the job,
/// what was written staying written.
fn backfill(
    dir: &Path,
    ask: &mut dyn FnMut(&MeetingPrompt) -> Result<String, SummaryError>,
) -> Result<GistsWritten, String> {
    let mut done = GistsWritten::default();
    for id in ids(dir) {
        let Ok(record) = read_record(dir, &id) else {
            continue;
        };
        let Some(asked) = record.summary.clone().filter(|s| s.gist.is_none()) else {
            continue;
        };
        let title = (!record.title_is_placeholder).then_some(record.title.as_str());
        let reply = match ask(&summary::gist_prompt(title, &asked)) {
            Ok(reply) => reply,
            Err(error) if error.is_about_the_reply() => {
                done.unreadable += 1;
                continue;
            }
            Err(error) => return Err(error.to_string()),
        };
        let Some(gist) = summary::clean_gist(&reply) else {
            tracing::info!(meeting = %id, "gist: the reply was not a gist");
            done.unreadable += 1;
            continue;
        };
        let saved = unless_written_up(&id, "", || {
            let mut fresh = read_record(dir, &id)?;
            match fresh.summary.as_mut() {
                Some(now) if *now == asked => now.gist = Some(gist),
                _ => return Ok(false),
            }
            written(dir, &fresh);
            Ok(true)
        });
        if saved == Ok(true) {
            tracing::info!(meeting = %id, "gist written");
            done.written += 1;
        } else {
            done.busy += 1;
        }
    }
    Ok(done)
}

/// The ids of the meeting records in `dir`, oldest first (stamps sort by time).
pub(crate) fn ids(dir: &Path) -> Vec<String> {
    let mut ids: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            name.strip_suffix(".meeting.json").map(str::to_owned)
        })
        .collect();
    ids.sort();
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use utter_core::meetings::MeetingRecord;
    use utter_core::meetings::summary::MeetingSummary;

    fn record(id: &str, title: &str, gist: Option<&str>) -> MeetingRecord {
        let mut record = MeetingRecord::new_call(id.into(), 0);
        record.title = title.into();
        record.title_is_placeholder = false;
        record.summary = Some(MeetingSummary {
            points: vec![format!("{title} was decided.")],
            action_items: vec![
                serde_json::from_value(serde_json::json!("Asha: Send the list"))
                    .expect("a plain item"),
            ],
            gist: gist.map(str::to_owned),
            ..MeetingSummary::default()
        });
        record
    }

    /// Meetings without a gist get one from their title and points; one with a gist, one
    /// with no summary and one whose reply is no gist are left as they are; the rest of each
    /// record, Markdown included, is kept.
    #[test]
    fn missing_gists_are_written_from_the_saved_summary() {
        let dir = std::env::temp_dir().join(format!("utter-gists-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a temporary folder");
        let a = record("2026-11-01T09-00-00Z-AAAA", "Beat Plan Review", None);
        let b = record(
            "2026-11-02T09-00-00Z-BBBB",
            "Chair Prices",
            Some("Office chair prices"),
        );
        let c = record("2026-11-03T09-00-00Z-CCCC", "Runaway", None);
        let mut d = MeetingRecord::new_call("2026-11-04T09-00-00Z-DDDD".into(), 0);
        d.title = "No summary".into();
        for r in [&a, &b, &c, &d] {
            written(&dir, r);
        }
        let mut asked = Vec::new();
        let done = backfill(&dir, &mut |prompt| {
            asked.push(prompt.user.clone());
            Ok(if prompt.user.contains("Runaway") {
                "This gist runs on far past the eight words a gist may have.".into()
            } else {
                "Class A visit frequency stays the same.".into()
            })
        })
        .expect("written");
        assert_eq!(
            done,
            GistsWritten {
                written: 1,
                unreadable: 1,
                busy: 0
            }
        );
        assert_eq!(asked.len(), 2);
        assert!(asked[0].contains("Title: Beat Plan Review"));
        assert!(!asked[0].contains("Send the list"));
        let read = |r: &MeetingRecord| read_record(&dir, &r.id).expect("a record");
        let mut expected = a.clone();
        expected.summary.as_mut().expect("a summary").gist =
            Some("Class A visit frequency stays the same".into());
        assert_eq!(read(&a), expected);
        assert_eq!(read(&b), b);
        assert_eq!(read(&c), c);
        assert_eq!(read(&d).summary, None);
        assert!(
            dir.join(utter_core::meetings::markdown::file_name(&a.id))
                .exists()
        );

        // Run again, nothing is asked: every summary with a readable gist has one.
        let mut again = 0;
        backfill(&dir, &mut |_| {
            again += 1;
            Ok("Still far more than the eight words a gist may have.".into())
        })
        .expect("asked again");
        assert_eq!(
            again, 1,
            "only the one whose reply was no gist is asked again"
        );

        // Gemma not answering stops the job with why.
        let failed = backfill(&dir, &mut |_| {
            Err(SummaryError::Failed("Gemma is not loaded.".into()))
        });
        assert_eq!(failed, Err("Gemma is not loaded.".into()));
        std::fs::remove_dir_all(&dir).expect("removed");
    }
}
