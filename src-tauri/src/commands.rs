//! Shared app state (History, models folder), and the data behind the words and stats
//! answers.

use crate::history::History;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use utter_core::history::insights;
use utter_core::history::item::Item;

/// History, or why it could not be opened.
#[derive(Debug)]
pub struct HistoryState(pub Result<Arc<History>, String>);

impl HistoryState {
    pub(crate) fn get(&self) -> Result<Arc<History>, String> {
        self.0
            .clone()
            .map_err(|error| format!("Your dictations are unavailable: {error}"))
    }
}

/// Where downloaded models live, whether one is downloading (`utter models pull`), and the
/// pulls running, which Settings' Stop can end.
#[derive(Debug)]
pub struct Models {
    pub dir: PathBuf,
    pub busy: AtomicBool,
    pulls: Mutex<Vec<Arc<Pull>>>,
}

impl Models {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            busy: AtomicBool::new(false),
            pulls: Mutex::new(Vec::new()),
        }
    }

    /// Notes a `models.pull` of `id` starting, so [`Models::stop_pull`] can end it.
    pub fn start_pull(&self, id: &str) -> Arc<Pull> {
        let pull = Arc::new(Pull {
            id: id.to_owned(),
            cancel: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
        });
        self.running_pulls().push(Arc::clone(&pull));
        pull
    }

    /// Notes `pull` over, whatever its end.
    pub fn end_pull(&self, pull: &Arc<Pull>) {
        self.running_pulls()
            .retain(|running| !Arc::ptr_eq(running, pull));
    }

    /// Stops the pulls of `id` running; answers whether there was one.
    pub fn stop_pull(&self, id: &str) -> bool {
        let pulls = self.running_pulls();
        let mut stopped = false;
        for pull in pulls.iter().filter(|pull| pull.id == id) {
            pull.stopped.store(true, Ordering::SeqCst);
            pull.cancel.store(true, Ordering::SeqCst);
            stopped = true;
        }
        stopped
    }

    fn running_pulls(&self) -> MutexGuard<'_, Vec<Arc<Pull>>> {
        self.pulls.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A `models.pull` running: its model, and the flags that end it.
#[derive(Debug)]
pub struct Pull {
    id: String,
    /// Set to end the download: by Stop, or by the asker going away.
    pub cancel: AtomicBool,
    /// Set by Stop alone: what was downloaded goes too.
    pub stopped: AtomicBool,
}

/// One way a word was heard before it was corrected to it.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct HeardFormInfo {
    pub form: String,
    pub count: u32,
}

/// One word on the Writing page.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct Word {
    pub id: String,
    /// What is heard.
    pub word: String,
    /// What a replacement writes; `None` for a word spelled as it is.
    pub write: Option<String>,
    pub learned: bool,
    pub use_count: u32,
    /// When it last changed or biased a dictation, in Unix milliseconds.
    pub last_used_ms: Option<f64>,
    /// The ways it was heard before it was corrected to it.
    pub heard_forms: Vec<HeardFormInfo>,
}

/// One snippet on the Writing page.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SnippetInfo {
    pub id: String,
    /// What is said.
    pub command: String,
    /// The text pasted in its place.
    pub payload: String,
}

/// The dictionary as the Writing page shows it, found by its search.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DictionaryInfo {
    /// Sorted by word, ignoring case.
    pub words: Vec<Word>,
    pub snippets: Vec<SnippetInfo>,
    /// How many there are, whatever the search.
    pub total_words: u32,
    pub total_boosts: u32,
    pub total_replacements: u32,
    pub total_snippets: u32,
    /// Words that never changed or biased a dictation, whatever the search.
    pub never_fired: u32,
    /// The search filters anything.
    pub searching: bool,
    /// What the last import or export did, when this answers one.
    pub notice: Option<String>,
    /// The file it wrote, for Debug mode.
    pub notice_path: Option<String>,
}

/// The Writing page's data: entries and snippets matching `query`, with totals over all of them.
pub(crate) fn dictionary_info(
    document: &utter_core::dictionary::export::Document,
    query: &str,
    notice: Option<String>,
) -> DictionaryInfo {
    use utter_core::dictionary::{Kind, words_search};
    let boosts = document
        .entries
        .iter()
        .filter(|e| e.kind == Kind::Boost)
        .count();
    DictionaryInfo {
        words: words_search::entries(&document.entries, query)
            .into_iter()
            .map(|e| Word {
                id: e.id.0.clone(),
                word: e.word.clone(),
                write: e.write.clone(),
                learned: e.source == utter_core::dictionary::Source::Learned,
                use_count: u32::try_from(e.use_count).unwrap_or(0),
                last_used_ms: e.last_used.map(|s| s as f64 * 1000.0),
                heard_forms: e
                    .heard_forms
                    .iter()
                    .map(|f| HeardFormInfo {
                        form: f.form.clone(),
                        count: u32::try_from(f.count).unwrap_or(0),
                    })
                    .collect(),
            })
            .collect(),
        snippets: words_search::snippets(&document.snippets, query)
            .into_iter()
            .map(|s| SnippetInfo {
                id: s.id.0.clone(),
                command: s.command.clone(),
                payload: s.payload.clone(),
            })
            .collect(),
        total_words: document.entries.len() as u32,
        total_boosts: boosts as u32,
        total_replacements: (document.entries.len() - boosts) as u32,
        total_snippets: document.snippets.len() as u32,
        never_fired: document.entries.iter().filter(|e| e.use_count == 0).count() as u32,
        searching: words_search::is_active(query),
        notice,
        notice_path: None,
    }
}

/// The languages Settings offers.
pub(crate) use utter_common::settings::allowed::LANGUAGES;

/// What an export wrote.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ExportSummary {
    pub dictations: u32,
    pub recordings: u32,
    /// The folder it made: its name, and where it is for Reveal and Debug mode.
    pub folder_name: String,
    pub folder_path: String,
}

/// Words and dictations over a period.
#[derive(Debug, Clone, Copy, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct PeriodInfo {
    pub words: u32,
    pub dictations: u32,
}

impl From<insights::PeriodCounts> for PeriodInfo {
    fn from(value: insights::PeriodCounts) -> Self {
        Self {
            words: value.words as u32,
            dictations: value.dictations as u32,
        }
    }
}

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AppShareInfo {
    pub name: String,
    /// The app's identifier, for its icon.
    pub bundle_id: Option<String>,
    pub dictations: u32,
    /// Of all dictations, rounded.
    pub percent: u32,
}

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct LatencyInfo {
    pub stage: String,
    /// Where it ran, for stages whose engine can vary.
    pub engine: Option<String>,
    pub p50_ms: u32,
    pub p90_ms: u32,
    pub p95_ms: u32,
    pub samples: u32,
}

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CleanupEffectInfo {
    pub engine: String,
    pub considered: u32,
    pub unchanged: u32,
}

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ActivityDayInfo {
    /// The local date, `2026-10-13`.
    pub date: String,
    pub count: u32,
    pub month_start: bool,
    /// 0 to 4.
    pub level: u32,
}

#[derive(Debug, Clone, Copy, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct EditRateInfo {
    pub observed: u32,
    pub edited: u32,
}

#[derive(Debug, Clone, Copy, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryInfo {
    pub pasted: u32,
    pub landed: u32,
    pub unverified: u32,
    pub mismatched: u32,
    pub offered: u32,
}

/// Everything `stats` answers (the Dictation page's stats line, the debug window), computed on
/// this computer's calendar.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct InsightsInfo {
    pub empty: bool,
    pub today: PeriodInfo,
    pub week: PeriodInfo,
    pub all_time: PeriodInfo,
    pub failed: u32,
    /// "12 min".
    pub time_saved: String,
    pub streak_days: u32,
    pub top_apps: Vec<AppShareInfo>,
    pub latency: Vec<LatencyInfo>,
    /// The end-to-end bar was met: total p50 and p90 within it.
    pub benchmark_met: Option<bool>,
    pub benchmark_p50_ms: u32,
    pub benchmark_p90_ms: u32,
    /// Transcribed on this computer, rounded.
    pub local_percent: u32,
    pub cleanup_effect: Vec<CleanupEffectInfo>,
    pub words_per_minute: Option<u32>,
    pub pace_dictations: u32,
    pub activity: Vec<ActivityDayInfo>,
    pub edit_rate: Option<EditRateInfo>,
    pub delivery: Option<DeliveryInfo>,
}

/// This computer's calendar: the time zone offset, cached per hour, and the region's first day
/// of the week.
#[derive(Debug)]
struct OsCalendar {
    first_weekday: u32,
    offsets: std::sync::Mutex<std::collections::HashMap<i64, i64>>,
}

impl utter_core::time::LocalCalendar for OsCalendar {
    fn offset_seconds(&self, ms: i64) -> i64 {
        let hour = ms.div_euclid(3_600_000);
        let mut offsets = self
            .offsets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *offsets
            .entry(hour)
            .or_insert_with(|| utter_platform::clock::offset_seconds(hour * 3_600_000))
    }
    fn first_weekday(&self) -> u32 {
        self.first_weekday
    }
}

/// The stats from all of History, worked out again only once it or the day has changed. Blocking.
pub fn insights(history: &History) -> Result<InsightsInfo, String> {
    let now_ms = crate::history::now_ms();
    let local = now_ms + utter_platform::clock::offset_seconds(now_ms) * 1000;
    history.figures(local.div_euclid(86_400_000), |items| {
        worked_out(items, now_ms)
    })
}

/// The stats from `items`, as they stand at `now_ms`.
pub(crate) fn worked_out(items: &[Item], now_ms: i64) -> InsightsInfo {
    let calendar = OsCalendar {
        first_weekday: utter_platform::clock::first_weekday(),
        offsets: std::sync::Mutex::new(std::collections::HashMap::new()),
    };
    let mut ids = std::collections::HashMap::new();
    for item in items {
        if let (Some(app), Some(id)) = (&item.app, &item.bundle_id) {
            ids.insert(app.clone(), id.clone());
        }
    }
    let summary = insights::compute(items, now_ms, &calendar);
    let percent = |share: f64| (share * 100.0).round() as u32;
    let total = summary
        .latency
        .iter()
        .find(|l| l.stage == insights::Stage::Total);
    InsightsInfo {
        empty: summary.is_empty,
        today: summary.today.into(),
        week: summary.week.into(),
        all_time: summary.all_time.into(),
        failed: summary.failed as u32,
        time_saved: insights::format_time_saved(summary.time_saved),
        streak_days: summary.streak_days as u32,
        top_apps: summary
            .top_apps
            .iter()
            .map(|a| AppShareInfo {
                bundle_id: ids.get(&a.name).cloned(),
                name: a.name.clone(),
                dictations: a.dictations as u32,
                percent: percent(a.share),
            })
            .collect(),
        latency: summary
            .latency
            .iter()
            .map(|l| LatencyInfo {
                stage: l.stage.title().to_owned(),
                engine: l.engine.map(|e| e.title().to_owned()),
                p50_ms: l.p50_ms as u32,
                p90_ms: l.p90_ms as u32,
                p95_ms: l.p95_ms as u32,
                samples: l.samples as u32,
            })
            .collect(),
        benchmark_met: total.map(|t| insights::benchmark_met(t.p50_ms, t.p90_ms)),
        benchmark_p50_ms: insights::BENCHMARK_P50_MS as u32,
        benchmark_p90_ms: insights::BENCHMARK_P90_MS as u32,
        local_percent: percent(summary.local_transcription_share),
        cleanup_effect: summary
            .cleanup_effect
            .iter()
            .map(|c| CleanupEffectInfo {
                engine: c.engine.title().to_owned(),
                considered: c.considered as u32,
                unchanged: c.unchanged as u32,
            })
            .collect(),
        words_per_minute: summary.speaking_pace.map(|p| p.words_per_minute as u32),
        pace_dictations: summary.speaking_pace.map_or(0, |p| p.dictations as u32),
        activity: summary
            .activity
            .iter()
            .map(|d| ActivityDayInfo {
                date: d.date.clone(),
                count: d.count as u32,
                month_start: d.month_start,
                level: d.level as u32,
            })
            .collect(),
        edit_rate: summary.edit_rate.map(|r| EditRateInfo {
            observed: r.observed as u32,
            edited: r.edited as u32,
        }),
        delivery: summary.delivery.map(|d| DeliveryInfo {
            pasted: d.pasted as u32,
            landed: d.landed as u32,
            unverified: d.unverified as u32,
            mismatched: d.mismatched as u32,
            offered: d.offered as u32,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_ends_only_the_pull_of_that_model_and_says_whether_one_ran() {
        let models = Models::new(PathBuf::from("/m"));
        let speech = models.start_pull("speech");
        let summary = models.start_pull("summary");
        assert!(models.stop_pull("speech"));
        assert!(speech.cancel.load(Ordering::SeqCst) && speech.stopped.load(Ordering::SeqCst));
        assert!(!summary.cancel.load(Ordering::SeqCst));
        models.end_pull(&speech);
        // Over, it can no longer be stopped; nor can a model never pulled.
        assert!(!models.stop_pull("speech"));
        assert!(!models.stop_pull("other"));
        models.end_pull(&summary);
        assert!(models.running_pulls().is_empty());
    }
}
