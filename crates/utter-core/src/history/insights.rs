//! The stats' numbers, computed from History's rows: days and weeks follow the caller's
//! local calendar, and where each stage ran is read from the stored engine labels.

use super::edit_vector::EditVector;
use super::item::Item;
use crate::dictation::delivery_target::DeliveryOutcome;
use crate::dictionary::DictionaryEntry;
use crate::models::engine_label;
use crate::time::{DAY_MS, LocalCalendar, civil_from_days};
use crate::unicode_text::{is_letter, lowercased, split_on_whitespace, trim_punctuation};
use std::collections::{BTreeMap, HashSet};
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

/// Words and dictations over a period.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PeriodCounts {
    pub words: usize,
    pub dictations: usize,
}

/// One of the apps dictated into most.
#[derive(Debug, Clone, PartialEq)]
pub struct AppShare {
    pub name: String,
    pub dictations: usize,
    /// Of all dictations that did not fail, 0 to 1.
    pub share: f64,
}

/// A stage of a dictation, timed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Context,
    Transcription,
    Cleanup,
    Delivery,
    Total,
}

impl Stage {
    /// The stage's display name.
    pub fn title(self) -> &'static str {
        match self {
            Self::Context => "Context",
            Self::Transcription => "Transcription",
            Self::Cleanup => "Cleanup",
            Self::Delivery => "Delivery",
            Self::Total => "Total",
        }
    }
}

/// Where a stage ran: on this computer or in the cloud.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Engine {
    ThisComputer,
    Cloud,
}

impl Engine {
    /// The name that orders a tie: `cloud` before `onDevice`.
    fn sort_name(self) -> &'static str {
        match self {
            Self::ThisComputer => "onDevice",
            Self::Cloud => "cloud",
        }
    }

    /// The engine's display name.
    pub fn title(self) -> &'static str {
        match self {
            Self::ThisComputer => "On this computer",
            Self::Cloud => "Cloud",
        }
    }

    /// Where a stage ran, read from its stored label; `None` when nothing ran. An unlabelled row
    /// counts as cloud.
    pub fn of(label: Option<&str>) -> Option<Self> {
        let Some(label) = label.filter(|l| !l.is_empty()) else {
            return Some(Self::Cloud);
        };
        let ran = producer(label);
        if ran == engine_label::NONE {
            return None;
        }
        if ran == engine_label::LOCAL || ran.starts_with("local:") {
            return Some(Self::ThisComputer);
        }
        Some(Self::Cloud)
    }
}

/// What ran, without a fallback marker: `<what ran> (after <what failed> failed)`.
fn producer(label: &str) -> &str {
    label
        .strip_suffix(" failed)")
        .and_then(|rest| rest.rfind(" (after ").map(|at| &label[..at]))
        .unwrap_or(label)
}

/// How often an engine handed back a dictation with filler in it unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CleanupEffect {
    pub engine: Engine,
    /// Dictations it cleaned that had filler.
    pub considered: usize,
    /// How many of those came back unchanged.
    pub unchanged: usize,
}

impl CleanupEffect {
    /// Unchanged dictations per considered one, 0 to 1.
    pub fn unchanged_share(&self) -> f64 {
        if self.considered == 0 {
            0.0
        } else {
            self.unchanged as f64 / self.considered as f64
        }
    }
}

/// Latency percentiles for one stage, split by engine where it can vary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StageLatency {
    pub stage: Stage,
    pub engine: Option<Engine>,
    pub p50_ms: i64,
    pub p90_ms: i64,
    pub p95_ms: i64,
    pub samples: usize,
}

/// The end-to-end latency target at p50, end of speech to text delivered.
pub const BENCHMARK_P50_MS: i64 = 659;
/// The same target at p90.
pub const BENCHMARK_P90_MS: i64 = 1020;

/// Whether both percentiles are within the bar.
pub fn benchmark_met(p50_ms: i64, p90_ms: i64) -> bool {
    p50_ms <= BENCHMARK_P50_MS && p90_ms <= BENCHMARK_P90_MS
}

/// Words per minute of speech, pooled over the recent dictations that carry a duration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpeakingPace {
    pub words_per_minute: i64,
    pub dictations: usize,
}

/// Days back a dictation still counts towards the pace.
pub const PACE_WINDOW_DAYS: i64 = 30;
/// Fewest words a dictation needs to count towards the pace.
pub const PACE_MINIMUM_WORDS: usize = 5;
/// Days in the activity strip.
pub const STRIP_DAYS: i64 = 60;
/// Distinct fills for a day with dictations; zero has its own.
pub const HEATMAP_LEVELS: usize = 4;

/// One day's box in the activity strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityDay {
    /// The local date, `2026-10-13`.
    pub date: String,
    pub count: usize,
    /// The first of a month, which the strip marks.
    pub month_start: bool,
    /// 0 for none, else 1 to `HEATMAP_LEVELS` by share of the busiest day.
    pub level: usize,
}

/// How many watched dictations were changed after delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditRate {
    /// Dictations whose field was read again.
    pub observed: usize,
    pub edited: usize,
}

/// How the pastes ended, over the rows that recorded an outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeliveryShare {
    /// Landed, unverified and mismatched together.
    pub pasted: usize,
    pub landed: usize,
    pub unverified: usize,
    pub mismatched: usize,
    /// Kept on the clipboard instead.
    pub offered: usize,
}

/// Everything the page shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub today: PeriodCounts,
    pub week: PeriodCounts,
    pub all_time: PeriodCounts,
    pub failed: usize,
    /// Seconds saved against typing.
    pub time_saved: f64,
    pub streak_days: usize,
    /// At most five, by dictations; rows without an app are "Unknown".
    pub top_apps: Vec<AppShare>,
    /// Only stages with a sample, in `Stage` order, by engine.
    pub latency: Vec<StageLatency>,
    /// Of the dictations that did not fail, those transcribed on this computer, 0 to 1.
    pub local_transcription_share: f64,
    /// Worst first.
    pub cleanup_effect: Vec<CleanupEffect>,
    pub speaking_pace: Option<SpeakingPace>,
    /// The last two months, oldest first, ending today.
    pub activity: Vec<ActivityDay>,
    pub edit_rate: Option<EditRate>,
    pub delivery: Option<DeliveryShare>,
    /// No dictation that did not fail.
    pub is_empty: bool,
}

/// Typing speed assumed for time saved.
pub const TYPING_WORDS_PER_MINUTE: f64 = 40.0;
/// Speaking speed assumed for time saved when a dictation has no duration.
pub const SPEAKING_WORDS_PER_MINUTE: f64 = 150.0;
/// The name for rows with no app.
pub const UNKNOWN_APP: &str = "Unknown";

/// Single filler words `had_filler_to_remove` looks for.
const FILLER_WORDS: [&str; 3] = ["um", "uh", "erm"];
/// Two-word fillers `had_filler_to_remove` looks for.
const FILLER_PHRASES: [&str; 4] = ["you know", "i mean", "kind of", "sort of"];

/// Whether the transcript had a filler word, or a two-word filler with no punctuation between.
pub fn had_filler_to_remove(raw: &str) -> bool {
    let lowered = lowercased(raw);
    let tokens: Vec<&str> = split_on_whitespace(&lowered)
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    let words: Vec<&str> = tokens.iter().map(|t| trim_punctuation(t)).collect();
    if words.iter().any(|w| FILLER_WORDS.contains(w)) {
        return true;
    }
    (0..words.len().saturating_sub(1)).any(|i| {
        tokens[i].graphemes(true).next_back().is_some_and(is_letter)
            && FILLER_PHRASES.contains(&format!("{} {}", words[i], words[i + 1]).as_str())
    })
}

/// Whether cleanup left the text as it was, spacing aside.
pub fn is_unchanged(raw: &str, cleaned: &str) -> bool {
    DictionaryEntry::clean(raw) == DictionaryEntry::clean(cleaned)
}

/// Nearest-rank percentile of an ascending list; zero when empty.
pub fn percentile(sorted: &[i64], p: u32) -> i64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (f64::from(p) / 100.0 * sorted.len() as f64).ceil() as usize;
    sorted[rank.max(1).min(sorted.len()) - 1]
}

/// Seconds saved against typing, over `items`.
pub fn time_saved(items: &[&Item]) -> f64 {
    items
        .iter()
        .map(|item| {
            let words = item.word_count() as f64;
            if words == 0.0 {
                return 0.0;
            }
            let typing = words / TYPING_WORDS_PER_MINUTE * 60.0;
            let actual = item
                .duration_ms
                .map_or(words / SPEAKING_WORDS_PER_MINUTE * 60.0, |ms| {
                    ms as f64 / 1000.0
                });
            (typing - actual).max(0.0)
        })
        .sum()
}

/// "45 sec", "12 min", "1.4 hr": whichever unit keeps the number readable.
pub fn format_time_saved(seconds: f64) -> String {
    if seconds < 60.0 {
        format!("{} sec", seconds.round() as i64)
    } else if seconds < 3600.0 {
        format!("{} min", (seconds / 60.0).round() as i64)
    } else {
        format!("{:.1} hr", seconds / 3600.0)
    }
}

/// 0 for none, else 1 to `HEATMAP_LEVELS` by share of the busiest day.
pub fn level(count: usize, max_count: usize) -> usize {
    if count == 0 || max_count == 0 {
        return 0;
    }
    ((count as f64 / max_count as f64 * HEATMAP_LEVELS as f64).ceil() as usize).max(1)
}

/// The summary of `items` at `now_ms`.
pub fn compute(items: &[Item], now_ms: i64, calendar: &dyn LocalCalendar) -> Summary {
    let failed = items.iter().filter(|i| i.failed()).count();
    let kept: Vec<&Item> = items.iter().filter(|i| !i.failed()).collect();
    if kept.is_empty() {
        return Summary {
            today: PeriodCounts::default(),
            week: PeriodCounts::default(),
            all_time: PeriodCounts::default(),
            failed,
            time_saved: 0.0,
            streak_days: 0,
            top_apps: Vec::new(),
            latency: Vec::new(),
            local_transcription_share: 0.0,
            cleanup_effect: Vec::new(),
            speaking_pace: None,
            activity: Vec::new(),
            edit_rate: None,
            delivery: None,
            is_empty: true,
        };
    }
    let today = calendar.day(now_ms);
    let this_week = calendar.week_start(today);
    let (mut today_counts, mut week_counts, mut all) = (
        PeriodCounts::default(),
        PeriodCounts::default(),
        PeriodCounts::default(),
    );
    // Keyed by NFC, so canonically equal names are one app; the first spelling is kept as the name.
    let mut apps: BTreeMap<String, (String, usize)> = BTreeMap::new();
    let mut days = HashSet::new();
    let mut local_transcriptions = 0;
    let mut latency_samples: BTreeMap<(usize, Option<Engine>), Vec<i64>> = BTreeMap::new();
    // Per cleanup engine: (dictations with filler, of those left unchanged).
    let mut filler_counts: BTreeMap<Engine, (usize, usize)> = BTreeMap::new();
    let stage_index = |stage: Stage| stage as usize;

    for item in &kept {
        let words = item.word_count();
        let day = calendar.day(item.recorded_ms);
        all.words += words;
        all.dictations += 1;
        if day == today {
            today_counts.words += words;
            today_counts.dictations += 1;
        }
        if calendar.week_start(day) == this_week {
            week_counts.words += words;
            week_counts.dictations += 1;
        }
        let app = item
            .app
            .clone()
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| UNKNOWN_APP.to_owned());
        apps.entry(app.nfc().collect()).or_insert((app, 0)).1 += 1;
        days.insert(day);

        let transcription = Engine::of(item.transcription_engine.as_deref());
        if transcription == Some(Engine::ThisComputer) {
            local_transcriptions += 1;
        }
        let mut sample = |stage: Stage, engine: Option<Engine>, ms: i64| {
            latency_samples
                .entry((stage_index(stage), engine))
                .or_default()
                .push(ms);
        };
        if let Some(ms) = item.context_ms {
            sample(Stage::Context, None, ms);
        }
        if let (Some(ms), Some(engine)) = (item.transcription_ms, transcription) {
            sample(Stage::Transcription, Some(engine), ms);
        }
        let cleanup = Engine::of(item.cleanup_engine.as_deref());
        if let (Some(ms), Some(engine)) = (item.cleanup_ms, cleanup) {
            sample(Stage::Cleanup, Some(engine), ms);
        }
        if let Some(ms) = item.delivery_ms {
            sample(Stage::Delivery, None, ms);
        }
        if let Some(ms) = item.total_ms() {
            sample(Stage::Total, None, ms);
        }
        if let Some(engine) = cleanup
            && had_filler_to_remove(&item.raw_transcript)
        {
            let counts = filler_counts.entry(engine).or_default();
            counts.0 += 1;
            if is_unchanged(&item.raw_transcript, &item.cleaned_text) {
                counts.1 += 1;
            }
        }
    }

    // A tie is ordered by name as NFC scalars: the keys' byte order.
    let mut ranked: Vec<(String, (String, usize))> = apps.into_iter().collect();
    ranked.sort_by(|a, b| b.1.1.cmp(&a.1.1).then_with(|| a.0.cmp(&b.0)));
    let top_apps = ranked
        .into_iter()
        .take(5)
        .map(|(_, (name, dictations))| AppShare {
            name,
            dictations,
            share: dictations as f64 / kept.len() as f64,
        })
        .collect();

    let stages = [
        Stage::Context,
        Stage::Transcription,
        Stage::Cleanup,
        Stage::Delivery,
        Stage::Total,
    ];
    let latency = latency_samples
        .into_iter()
        .map(|((index, engine), mut samples)| {
            samples.sort_unstable();
            StageLatency {
                stage: stages[index],
                engine,
                p50_ms: percentile(&samples, 50),
                p90_ms: percentile(&samples, 90),
                p95_ms: percentile(&samples, 95),
                samples: samples.len(),
            }
        })
        .collect();

    let mut cleanup_effect: Vec<CleanupEffect> = filler_counts
        .into_iter()
        .map(|(engine, (considered, unchanged))| CleanupEffect {
            engine,
            considered,
            unchanged,
        })
        .collect();
    cleanup_effect.sort_by(|a, b| {
        b.unchanged_share()
            .total_cmp(&a.unchanged_share())
            .then_with(|| a.engine.sort_name().cmp(b.engine.sort_name()))
    });

    Summary {
        today: today_counts,
        week: week_counts,
        all_time: all,
        failed,
        time_saved: time_saved(&kept),
        streak_days: streak(&days, today),
        top_apps,
        latency,
        local_transcription_share: local_transcriptions as f64 / kept.len() as f64,
        cleanup_effect,
        speaking_pace: speaking_pace(&kept, now_ms, calendar),
        activity: activity(&kept, today, calendar),
        edit_rate: edit_rate(&kept),
        delivery: delivery(&kept),
        is_empty: false,
    }
}

/// Consecutive days with a dictation ending today, or ending yesterday when today has none yet.
pub fn streak(days: &HashSet<i64>, today: i64) -> usize {
    let mut day = if days.contains(&today) {
        today
    } else if days.contains(&(today - 1)) {
        today - 1
    } else {
        return 0;
    };
    let mut count = 0;
    while days.contains(&day) {
        count += 1;
        day -= 1;
    }
    count
}

/// `None` until a recent dictation has both a duration and enough words. Recent means since the
/// same local clock time `PACE_WINDOW_DAYS` days back, so a clock change in between moves the
/// start by the hour.
pub fn speaking_pace(
    items: &[&Item],
    now_ms: i64,
    calendar: &dyn LocalCalendar,
) -> Option<SpeakingPace> {
    let wall = now_ms + calendar.offset_seconds(now_ms) * 1000 - PACE_WINDOW_DAYS * DAY_MS;
    let guess = wall - calendar.offset_seconds(now_ms) * 1000;
    let since = wall - calendar.offset_seconds(guess) * 1000;
    let (mut words, mut seconds, mut count) = (0usize, 0.0, 0usize);
    for item in items.iter().filter(|i| i.recorded_ms >= since) {
        let Some(ms) = item.duration_ms.filter(|ms| *ms > 0) else {
            continue;
        };
        let item_words = item.word_count();
        if item_words < PACE_MINIMUM_WORDS {
            continue;
        }
        words += item_words;
        seconds += ms as f64 / 1000.0;
        count += 1;
    }
    (count > 0 && seconds > 0.0).then(|| SpeakingPace {
        words_per_minute: (words as f64 / (seconds / 60.0)).round() as i64,
        dictations: count,
    })
}

/// One box a day for the last two months, oldest first, ending `today`.
pub fn activity(items: &[&Item], today: i64, calendar: &dyn LocalCalendar) -> Vec<ActivityDay> {
    let start = today - (STRIP_DAYS - 1);
    let mut counts: BTreeMap<i64, usize> = BTreeMap::new();
    for item in items {
        let day = calendar.day(item.recorded_ms);
        if (start..=today).contains(&day) {
            *counts.entry(day).or_default() += 1;
        }
    }
    let max = counts.values().copied().max().unwrap_or(0);
    (start..=today)
        .map(|day| {
            let (year, month, date) = civil_from_days(day);
            let count = counts.get(&day).copied().unwrap_or(0);
            ActivityDay {
                date: format!("{year:04}-{month:02}-{date:02}"),
                count,
                month_start: date == 1,
                level: level(count, max),
            }
        })
        .collect()
}

/// `None` until a dictation's field was read again.
pub fn edit_rate(items: &[&Item]) -> Option<EditRate> {
    let vectors: Vec<EditVector> = items
        .iter()
        .filter_map(|i| i.edit_vector.as_deref().and_then(EditVector::parse))
        .collect();
    (!vectors.is_empty()).then(|| EditRate {
        observed: vectors.len(),
        edited: vectors.iter().filter(|v| !v.is_untouched()).count(),
    })
}

/// `None` until a row recorded how its paste ended.
pub fn delivery(items: &[&Item]) -> Option<DeliveryShare> {
    let (mut landed, mut unverified, mut mismatched, mut offered) = (0, 0, 0, 0);
    for item in items {
        match item
            .delivery_outcome
            .as_deref()
            .and_then(DeliveryOutcome::from_serialized)
        {
            Some(DeliveryOutcome::Landed | DeliveryOutcome::Streamed) => landed += 1,
            Some(DeliveryOutcome::Unverified) => unverified += 1,
            Some(DeliveryOutcome::Mismatched) => mismatched += 1,
            Some(DeliveryOutcome::Offered(_)) => offered += 1,
            None => {}
        }
    }
    let pasted = landed + unverified + mismatched;
    (pasted + offered > 0).then_some(DeliveryShare {
        pasted,
        landed,
        unverified,
        mismatched,
        offered,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::FixedCalendar;

    /// Wednesday 2026-08-19 12:00 UTC, weeks from Monday.
    const NOW: i64 = 1_787_140_800_000;
    const UTC_MONDAY: FixedCalendar = FixedCalendar {
        offset_seconds: 0,
        first_weekday: 2,
    };
    const HOUR: i64 = 3_600_000;

    fn days_ago(days: i64, hour: i64) -> i64 {
        (NOW / DAY_MS - days) * DAY_MS + hour * HOUR
    }

    fn item(words: usize, at: i64) -> Item {
        let text = vec!["word"; words].join(" ");
        Item {
            id: format!("{at}-{words}"),
            recorded_ms: at,
            raw_transcript: text.clone(),
            cleaned_text: text,
            app: Some("Notes".into()),
            ..Item::default()
        }
    }

    fn failed(mut item: Item) -> Item {
        item.failure_reason = Some("Error".into());
        item
    }

    fn timed(mut item: Item, stages: [i64; 4], transcription: &str, cleanup: &str) -> Item {
        item.context_ms = Some(stages[0]);
        item.transcription_ms = Some(stages[1]);
        item.cleanup_ms = Some(stages[2]);
        item.delivery_ms = Some(stages[3]);
        item.transcription_engine = Some(transcription.into());
        item.cleanup_engine = Some(cleanup.into());
        item
    }

    fn compute_now(items: &[Item]) -> Summary {
        compute(items, NOW, &UTC_MONDAY)
    }

    #[test]
    fn empty_and_only_failed() {
        assert!(compute_now(&[]).is_empty);
        let only_failed = compute_now(&[failed(item(3, NOW))]);
        assert!(only_failed.is_empty);
        assert_eq!(only_failed.failed, 1);
    }

    #[test]
    fn periods_and_the_week_boundary() {
        let summary = compute_now(&[
            item(10, NOW),
            item(5, days_ago(0, 1)),
            item(7, days_ago(1, 12)),
            item(100, days_ago(10, 12)),
        ]);
        assert_eq!(
            summary.today,
            PeriodCounts {
                words: 15,
                dictations: 2
            }
        );
        assert_eq!(
            summary.week,
            PeriodCounts {
                words: 22,
                dictations: 3
            }
        );
        assert_eq!(
            summary.all_time,
            PeriodCounts {
                words: 122,
                dictations: 4
            }
        );
        // Monday (2 days ago) is in the week, Sunday (3) is not.
        let boundary = compute_now(&[item(1, days_ago(2, 12)), item(1, days_ago(3, 12))]);
        assert_eq!(boundary.week.dictations, 1);
    }

    #[test]
    fn a_local_offset_moves_the_day() {
        // 23:30 UTC yesterday is today in India.
        let india = FixedCalendar {
            offset_seconds: 19_800,
            first_weekday: 2,
        };
        let late = days_ago(1, 23) + 30 * 60_000;
        assert_eq!(compute(&[item(1, late)], NOW, &india).today.dictations, 1);
        assert_eq!(compute_now(&[item(1, late)]).today.dictations, 0);
    }

    #[test]
    fn streaks() {
        let today = compute_now(&[
            item(1, NOW),
            item(1, days_ago(1, 12)),
            item(1, days_ago(1, 3)),
            item(1, days_ago(3, 12)),
        ]);
        assert_eq!(today.streak_days, 2);
        let yesterday = compute_now(&[item(1, days_ago(1, 12)), item(1, days_ago(2, 12))]);
        assert_eq!(yesterday.streak_days, 2);
        assert_eq!(compute_now(&[item(1, days_ago(2, 12))]).streak_days, 0);
        let failed_today = compute_now(&[failed(item(1, NOW)), item(1, days_ago(2, 12))]);
        assert_eq!(failed_today.streak_days, 0);
    }

    #[test]
    fn percentiles() {
        let sorted: Vec<i64> = (1..=10).collect();
        assert_eq!(percentile(&sorted, 50), 5);
        assert_eq!(percentile(&sorted, 95), 10);
        assert_eq!(percentile(&[7], 50), 7);
        assert_eq!(percentile(&[1, 2, 3, 4, 5], 50), 3);
    }

    #[test]
    fn latency_by_stage_and_engine() {
        let local = "local:nemotron-3.5-1120ms";
        let cloud = "groq:openai/gpt-oss-20b";
        let summary = compute_now(&[
            timed(item(1, NOW), [10, 300, 700, 20], local, cloud),
            timed(item(1, NOW), [10, 400, 900, 20], local, cloud),
            timed(
                item(1, NOW),
                [10, 250, 100, 20],
                local,
                "local:file:cleanup.gguf",
            ),
            timed(
                item(1, NOW),
                [10, 250, 0, 20],
                local,
                "none (after cloud failed)",
            ),
        ]);
        let ids: Vec<(Stage, Option<Engine>, usize)> = summary
            .latency
            .iter()
            .map(|l| (l.stage, l.engine, l.samples))
            .collect();
        assert_eq!(
            ids,
            [
                (Stage::Context, None, 4),
                (Stage::Transcription, Some(Engine::ThisComputer), 4),
                (Stage::Cleanup, Some(Engine::ThisComputer), 1),
                (Stage::Cleanup, Some(Engine::Cloud), 2),
                (Stage::Delivery, None, 4),
                (Stage::Total, None, 4),
            ]
        );
        assert_eq!(summary.local_transcription_share, 1.0);
        assert_eq!(Engine::of(None), Some(Engine::Cloud));
        assert!(compute_now(&[item(1, NOW)]).latency.is_empty());
    }

    #[test]
    fn top_apps() {
        let mut items = Vec::new();
        for (app, count) in [("A", 4), ("B", 3), ("C", 2), ("D", 2), ("E", 1), ("F", 1)] {
            for _ in 0..count {
                let mut row = item(1, NOW);
                row.app = Some(app.into());
                items.push(row);
            }
        }
        for app in [None, Some(String::new())] {
            let mut row = item(1, NOW);
            row.app = app;
            items.push(row);
        }
        let summary = compute_now(&items);
        let names: Vec<&str> = summary.top_apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["A", "B", "C", "D", "Unknown"]);
        assert!((summary.top_apps[0].share - 4.0 / 15.0).abs() < 1e-9);
    }

    /// A tie is broken by the engine's sort name ("cloud" before "onDevice") and by the app name
    /// as NFC scalars; canonically equal names are one app.
    #[test]
    fn ties_order_by_engine_then_app_name() {
        let cleaned = |engine: &str| {
            let mut row = item(1, NOW);
            row.raw_transcript = "so um send it".into();
            row.cleaned_text = "Send it.".into();
            row.cleanup_engine = Some(engine.into());
            row
        };
        let engines: Vec<Engine> = compute_now(&[cleaned("local:file:a.gguf"), cleaned("groq:x")])
            .cleanup_effect
            .iter()
            .map(|e| e.engine)
            .collect();
        assert_eq!(engines, [Engine::Cloud, Engine::ThisComputer]);

        let mut items = Vec::new();
        for app in ["Zed", "Café", "Cafe\u{301}", "Zed"] {
            let mut row = item(1, NOW);
            row.app = Some(app.into());
            items.push(row);
        }
        let apps: Vec<(String, usize)> = compute_now(&items)
            .top_apps
            .into_iter()
            .map(|a| (a.name, a.dictations))
            .collect();
        assert_eq!(apps, [("Café".into(), 2), ("Zed".into(), 2)]);
    }

    /// A zone that moved its clocks forward an hour 10 days before `NOW`.
    struct Shifted;

    impl LocalCalendar for Shifted {
        fn offset_seconds(&self, ms: i64) -> i64 {
            if ms >= NOW - 10 * DAY_MS { 3600 } else { 0 }
        }
        fn first_weekday(&self) -> u32 {
            1
        }
    }

    /// The pace window starts at the same local time 30 days back, across a clock change.
    #[test]
    fn the_pace_window_counts_local_days() {
        let mut row = item(10, NOW - 30 * DAY_MS + HOUR / 2);
        row.duration_ms = Some(60_000);
        let kept = [&row];
        assert!(speaking_pace(&kept, NOW, &UTC_MONDAY).is_some());
        // 30 local days back is an hour later in UTC, after the row.
        assert_eq!(speaking_pace(&kept, NOW, &Shifted), None);
    }

    #[test]
    fn the_benchmark_needs_both_percentiles() {
        assert!(benchmark_met(BENCHMARK_P50_MS, BENCHMARK_P90_MS));
        assert!(!benchmark_met(400, 1_500));
        assert!(!benchmark_met(900, 1_000));
    }

    #[test]
    fn fillers_and_the_no_op_rate() {
        for raw in [
            "Um, send it.",
            "uh yes",
            "Erm.",
            "It's, you know, fine.",
            "I mean it works",
        ] {
            assert!(had_filler_to_remove(raw), "{raw}");
        }
        for raw in [
            "I sent the report.",
            "You, know-how and kindness.",
            "Umbrella, uhuru.",
        ] {
            assert!(!had_filler_to_remove(raw), "{raw}");
        }
        let cleaned = |raw: &str, out: &str, engine: &str| {
            let mut row = item(1, NOW);
            row.raw_transcript = raw.into();
            row.cleaned_text = out.into();
            row.cleanup_engine = Some(engine.into());
            row
        };
        let summary = compute_now(&[
            cleaned(
                "so um send it friday",
                "Send it Friday.",
                "local:file:a.gguf",
            ),
            cleaned("um i think so", "um i think so", "local:file:a.gguf"),
            cleaned("Send it Friday.", "Send it Friday.", "local:file:a.gguf"),
            cleaned("so um the deck", "The deck.", "groq:x"),
            cleaned("so um nothing ran", "so um nothing ran", "none"),
        ]);
        assert_eq!(
            summary.cleanup_effect,
            [
                CleanupEffect {
                    engine: Engine::ThisComputer,
                    considered: 2,
                    unchanged: 1
                },
                CleanupEffect {
                    engine: Engine::Cloud,
                    considered: 1,
                    unchanged: 0
                },
            ]
        );
    }

    #[test]
    fn speaking_pace_and_time_saved() {
        let with = |mut row: Item, ms: Option<i64>| {
            row.duration_ms = ms;
            row
        };
        let rows = [
            with(item(100, days_ago(1, 12)), Some(60_000)),
            with(item(50, days_ago(2, 12)), Some(30_000)),
            with(item(300, days_ago(31, 12)), Some(10_000)),
            with(item(200, days_ago(3, 12)), None),
            with(item(3, days_ago(3, 12)), Some(200)),
        ];
        let kept: Vec<&Item> = rows.iter().collect();
        assert_eq!(
            speaking_pace(&kept, NOW, &UTC_MONDAY),
            Some(SpeakingPace {
                words_per_minute: 100,
                dictations: 2
            })
        );
        // 40 words typed take 60 s; spoken in 10 s, 50 s are saved; never negative.
        let saved = with(item(40, NOW), Some(10_000));
        let slow = with(item(40, NOW), Some(120_000));
        assert_eq!(time_saved(&[&saved, &slow]), 50.0);
        // Without a duration, speech is taken at 150 words a minute.
        assert_eq!(time_saved(&[&item(150, NOW)]), 225.0 - 60.0);
        assert_eq!(format_time_saved(44.6), "45 sec");
        assert_eq!(format_time_saved(720.0), "12 min");
        assert_eq!(format_time_saved(5040.0), "1.4 hr");
    }

    #[test]
    fn activity_by_local_day() {
        let rows = [
            item(1, days_ago(1, 23)),
            item(1, days_ago(0, 0)),
            item(1, days_ago(0, 11)),
            item(1, days_ago(59, 12)),
            item(1, days_ago(60, 12)),
        ];
        let kept: Vec<&Item> = rows.iter().collect();
        let today = UTC_MONDAY.day(NOW);
        let strip = activity(&kept, today, &UTC_MONDAY);
        assert_eq!(strip.len(), 60);
        let last = strip.last().expect("today");
        assert_eq!(
            (last.date.as_str(), last.count, last.level),
            ("2026-08-19", 2, 4)
        );
        assert_eq!(strip[58].count, 1);
        assert_eq!(strip[58].level, 2);
        assert_eq!((strip[0].date.as_str(), strip[0].count), ("2026-06-21", 1));
        let months: Vec<&str> = strip
            .iter()
            .filter(|d| d.month_start)
            .map(|d| d.date.as_str())
            .collect();
        assert_eq!(months, ["2026-07-01", "2026-08-01"]);
        assert_eq!(level(1, 100), 1);
    }

    #[test]
    fn edit_rate_and_delivery() {
        let with = |vector: Option<&str>, outcome: Option<&str>| {
            let mut row = item(3, NOW);
            row.edit_vector = vector.map(Into::into);
            row.delivery_outcome = outcome.map(Into::into);
            row
        };
        let rows = [
            with(Some("m3 s0 d0 i0"), Some("landed")),
            with(Some("m2 s1 d0 i0"), Some("landed")),
            with(Some("m3 s0 d0 i2"), Some("unverified")),
            with(None, Some("mismatched")),
            with(None, Some("offered:noTarget")),
            with(None, None),
        ];
        let kept: Vec<&Item> = rows.iter().collect();
        assert_eq!(
            edit_rate(&kept),
            Some(EditRate {
                observed: 3,
                edited: 2
            })
        );
        assert_eq!(
            delivery(&kept),
            Some(DeliveryShare {
                pasted: 4,
                landed: 2,
                unverified: 1,
                mismatched: 1,
                offered: 1
            })
        );
        assert_eq!(edit_rate(&[&rows[5]]), None);
        assert_eq!(delivery(&[&rows[5]]), None);
    }
}
