//! What `utter debug` does: a dictation's circle with simulated levels, its banners on demand,
//! and how correction watches ended.

use crate::banner;
use crate::circle::{self, CircleWords};
use crate::learning::Learning;
use crate::overlay;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tauri::AppHandle;
use utter_common::protocol::{CorrectionCounts, ReasonCount};
use utter_core::dictation::delivery_target::OfferReason;
use utter_core::dictation::void_dictation::{self, Verdict};
use utter_core::models::{cleanup_notice, engine_label};

/// The debug overlay's run; a newer run or Stop ends the one before.
static RUN: AtomicU64 = AtomicU64::new(0);
/// How long the debug overlay runs unless stopped.
const OVERLAY_RUN_TIME: Duration = Duration::from_secs(10);

/// What it says meanwhile, a word every quarter of a second after the first second.
const OVERLAY_WORDS: &str = "Can you move the design review to Thursday afternoon? The new build is \
     ready, but I want to test it on the older laptop first. If everything looks fine, we can share it \
     with the team.";

/// Shows a dictation's circle with simulated levels and words for ten seconds, or hides it.
pub fn debug_overlay(app: &AppHandle, show: bool) {
    let run = RUN.fetch_add(1, Ordering::SeqCst) + 1;
    if !show {
        overlay::dictation_over(app);
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let step = Duration::from_millis(50);
        let steps = OVERLAY_RUN_TIME.as_millis() / step.as_millis();
        for i in 0..steps {
            if RUN.load(Ordering::SeqCst) != run {
                return;
            }
            let t = i as f32 * 0.05;
            let level = (0.35 + 0.3 * (t * 5.0).sin() + 0.2 * (t * 13.0).sin()).clamp(0.0, 1.0);
            // The second half as a locked recording.
            overlay::listening(&app, level, i >= steps / 2);
            if i >= 20 && i % 5 == 0 {
                let said = usize::try_from((i - 20) / 5 + 1).unwrap_or(usize::MAX);
                let words = OVERLAY_WORDS.split_whitespace().take(said);
                circle::words(
                    &app,
                    &CircleWords {
                        first: 0,
                        words: words.map(str::to_owned).collect(),
                    },
                );
            }
            std::thread::sleep(step);
        }
        if RUN.load(Ordering::SeqCst) == run {
            overlay::dictation_over(&app);
        }
    });
}

/// Shows one of the banners as a dictation would: `tooShort`, `silent`, `drowned`,
/// `noWords`, `learned`, `noTarget`, `cleanupDidntRun` or `cleanupFellBack`; the cleanup notices
/// without spending their quiet period.
pub fn debug_notice(app: &AppHandle, kind: &str) -> Result<(), String> {
    RUN.fetch_add(1, Ordering::SeqCst);
    let (headline, detail) = match kind {
        "tooShort" | "silent" | "drowned" | "noWords" => {
            let verdict = match kind {
                "tooShort" => Verdict::TooShort,
                "silent" => Verdict::Silent,
                "drowned" => Verdict::Drowned,
                _ => Verdict::NoWords,
            };
            let notice = void_dictation::notice(verdict, "MacBook Pro Microphone")
                .ok_or("the verdict gives no notice")?;
            (notice.title, notice.detail)
        }
        "learned" => (
            "Learned \u{201C}Marisol\u{201D}".to_owned(),
            "Heard as \u{201C}Mari Sol\u{201D}.".to_owned(),
        ),
        "noTarget" => (
            OfferReason::NoTarget.title(),
            "The words are on the clipboard.".to_owned(),
        ),
        "cleanupDidntRun" | "cleanupFellBack" => {
            let engine = if kind == "cleanupDidntRun" {
                engine_label::failed(engine_label::CLOUD)
            } else {
                engine_label::after_failed(
                    engine_label::LOCAL,
                    &engine_label::cloud("groq", "openai/gpt-oss-20b"),
                )
            };
            let notice =
                cleanup_notice::notice(&engine).ok_or("the sample label gives no notice")?;
            (notice.title, notice.detail)
        }
        other => {
            return Err(format!("no notice called \"{other}\""));
        }
    };
    banner::show(
        app,
        banner::Words {
            headline,
            detail,
            opens: None,
        },
    );
    Ok(())
}

/// How correction watches ended, the most first, and the apps no longer watched.
pub fn correction_counts(learning: &Learning) -> CorrectionCounts {
    let (reasons, not_watched) = learning.tally();
    CorrectionCounts {
        reasons: reasons
            .into_iter()
            .map(|(reason, count)| ReasonCount {
                reason,
                count: count.max(0) as u64,
            })
            .collect(),
        not_watched,
    }
}

/// How many lines the debug window starts with.
const LOG_START_LINES: usize = 400;

/// The most bytes one `debug.log` reads, so a log that grew fast comes in parts.
const LOG_READ_MAX: u64 = 512 * 1024;

/// The app log's lines after byte `after`, or its last lines; a file shorter than `after` was
/// rotated, so it is read from its start.
pub fn log_tail(after: Option<u64>) -> Result<utter_common::protocol::LogTail, String> {
    use std::io::{Read, Seek, SeekFrom};
    let path = crate::app_log::file()?;
    let mut file = std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let length = file.metadata().map_err(|e| e.to_string())?.len();
    let start = match after {
        Some(after) if after <= length => after,
        Some(_) => 0,
        None => length.saturating_sub(LOG_READ_MAX),
    };
    let end = length.min(start + LOG_READ_MAX);
    file.seek(SeekFrom::Start(start))
        .map_err(|e| e.to_string())?;
    let mut bytes = vec![0; usize::try_from(end - start).unwrap_or(0)];
    file.read_exact(&mut bytes).map_err(|e| e.to_string())?;
    // Only whole lines: a line still being written is read next time.
    let whole = bytes
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |at| at + 1);
    let text = String::from_utf8_lossy(&bytes[..whole]);
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    if after.is_none() {
        // Read from the middle of the file: the first piece is likely a part of a line.
        if start > 0 && !lines.is_empty() {
            lines.remove(0);
        }
        let skip = lines.len().saturating_sub(LOG_START_LINES);
        lines.drain(..skip);
    }
    Ok(utter_common::protocol::LogTail {
        file: path.display().to_string(),
        lines,
        offset: start + whole as u64,
    })
}
