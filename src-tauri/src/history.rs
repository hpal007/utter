//! History store: each dictation's words, timings, engines and recording, in SQLite in the app's
//! data folder. Rows are kept as long as the retention setting says, searched across scripts and
//! spellings, and exported in the training dataset format.

use crate::commands::InsightsInfo;
use crate::dataset;
use rusqlite::{Connection, OptionalExtension, named_params};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};
use utter_core::export::dataset_record::{self, Recording};
use utter_core::history::item::{Intent, Item, Row, failure_status};
use utter_core::history::retention::{self, Retention};
use utter_core::history::search::{self, SpellingIndex};

/// The store's file in the data folder.
const DATABASE_FILE: &str = "history.sqlite";
/// The recordings' folder in the data folder, one `<id>.wav` per dictation.
const AUDIO_DIR: &str = "history-audio";
/// A damaged store is moved aside as this, the time in Unix milliseconds, then the suffix.
const ASIDE_PREFIX: &str = "history-unreadable-";
const ASIDE_SUFFIX: &str = ".sqlite";
/// The table layout this build writes (`PRAGMA user_version`).
const SCHEMA_VERSION: i64 = 5;

/// The current table, created on a new file.
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS dictations (
    id TEXT PRIMARY KEY NOT NULL,
    recorded_ms INTEGER NOT NULL,
    raw_transcript TEXT NOT NULL,
    cleaned_text TEXT NOT NULL,
    delivered_text TEXT,
    failure_reason TEXT,
    transcription_ms INTEGER,
    transcription_engine TEXT,
    cleanup_ms INTEGER,
    cleanup_engine TEXT,
    delivery_ms INTEGER,
    language TEXT,
    language_source TEXT,
    audio_file TEXT,
    app TEXT,
    bundle_id TEXT,
    context_ms INTEGER,
    delivery_outcome TEXT,
    intent TEXT,
    transform_name TEXT,
    selected_text TEXT,
    duration_ms INTEGER,
    edit_vector TEXT,
    final_text_is_raw INTEGER NOT NULL DEFAULT 0,
    corrected_text TEXT,
    context_summary TEXT
);
CREATE INDEX IF NOT EXISTS dictations_by_time ON dictations (recorded_ms);
";

/// Schema 1 to 2: the app, its bundle id, the context read's time and the delivery outcome.
const MIGRATE_TO_2: &str = "
ALTER TABLE dictations ADD COLUMN app TEXT;
ALTER TABLE dictations ADD COLUMN bundle_id TEXT;
ALTER TABLE dictations ADD COLUMN context_ms INTEGER;
ALTER TABLE dictations ADD COLUMN delivery_outcome TEXT;
";

/// Schema 2 to 3: the intent, the transform and its selected text, the speech's length and the
/// edit vector.
const MIGRATE_TO_3: &str = "
ALTER TABLE dictations ADD COLUMN intent TEXT;
ALTER TABLE dictations ADD COLUMN transform_name TEXT;
ALTER TABLE dictations ADD COLUMN selected_text TEXT;
ALTER TABLE dictations ADD COLUMN duration_ms INTEGER;
ALTER TABLE dictations ADD COLUMN edit_vector TEXT;
";

/// Schema 3 to 4: Undo AI Edit and the person's correction.
const MIGRATE_TO_4: &str = "
ALTER TABLE dictations ADD COLUMN final_text_is_raw INTEGER NOT NULL DEFAULT 0;
ALTER TABLE dictations ADD COLUMN corrected_text TEXT;
";

/// Schema 4 to 5: the Cursor Context summary, which Clean Again and Retry send again.
const MIGRATE_TO_5: &str = "
ALTER TABLE dictations ADD COLUMN context_summary TEXT;
";

/// Every column, in the order `items_where` reads them.
const COLUMNS: &str = "id, recorded_ms, raw_transcript, cleaned_text, delivered_text, \
    failure_reason, transcription_ms, transcription_engine, cleanup_ms, cleanup_engine, \
    delivery_ms, language, language_source, audio_file, app, bundle_id, context_ms, \
    delivery_outcome, intent, transform_name, selected_text, duration_ms, edit_vector, \
    final_text_is_raw, corrected_text, context_summary";

/// The new cleanup a Clean Again or Retry produced for a stored dictation.
#[derive(Debug, Clone, Default)]
pub struct Recleaned {
    pub text: String,
    pub cleanup_engine: String,
    pub cleanup_ms: Option<i64>,
    /// Why it still did not finish, such as a Rewrite that did not run again.
    pub failure: Option<String>,
}

/// A Retry's new transcription of a recording: the words, the model, its time and the language.
#[derive(Debug)]
pub struct Retranscribed<'a> {
    pub raw: &'a str,
    pub engine: &'a str,
    pub ms: i64,
    pub language: Option<&'a str>,
    pub language_source: Option<&'a str>,
}

/// The History store: the database, the recordings folder and the search caches.
#[derive(Debug)]
pub struct History {
    connection: Mutex<Connection>,
    audio_dir: PathBuf,
    /// When the last damaged store was moved aside (Unix milliseconds): recordings from before
    /// then may be named by its rows, so having no row here does not make them abandoned.
    damaged_ms: Option<i64>,
    /// Every row, newest first, with its search text; `None` after a change.
    rows: Mutex<Option<Vec<Row>>>,
    /// Counts the changes, so figures worked out from every row are known to be still right.
    changes: AtomicU64,
    /// The figures last worked out, after how many changes and on which day.
    figures: Mutex<Option<(u64, i64, InsightsInfo)>>,
    index: Mutex<SpellingIndex>,
    /// The row the last Clean Again changed, as it was before, for its Undo. Kept in memory only.
    before_clean_again: Mutex<Option<(String, BeforeCleanAgain)>>,
}

/// The columns Clean Again writes, as they were before it.
#[derive(Debug, Clone)]
struct BeforeCleanAgain {
    cleaned_text: Option<String>,
    cleanup_engine: Option<String>,
    cleanup_ms: Option<i64>,
    delivered_text: Option<String>,
    delivery_outcome: Option<String>,
    final_text_is_raw: i64,
    failure_reason: Option<String>,
}

impl History {
    /// Opens `history.sqlite` in `data_dir`, creating it. A file SQLite reports as corrupt or not a
    /// database is renamed, with its `-wal` and `-shm`, to `history-unreadable-<ms>.sqlite…` and
    /// History starts afresh, keeping the recordings from before then ([`Self::sweep`]). Any
    /// other failure leaves History unavailable and the file untouched.
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        let audio_dir = data_dir.join(AUDIO_DIR);
        std::fs::create_dir_all(&audio_dir).map_err(|e| e.to_string())?;
        let path = data_dir.join(DATABASE_FILE);
        // SQLite may drop the `-wal` of a file it rejects, so it is copied first.
        let wal = data_dir.join(format!("{DATABASE_FILE}-wal"));
        let wal_copy = data_dir.join(format!("{DATABASE_FILE}-wal.kept"));
        let has_copy = wal.exists() && std::fs::copy(&wal, &wal_copy).is_ok();
        let connection = match connect(&path) {
            Ok(connection) => {
                let _ = std::fs::remove_file(&wal_copy);
                connection
            }
            Err(Unreadable::Newer(version)) => {
                return Err(format!(
                    "History was written by a newer Utter (layout {version})"
                ));
            }
            Err(Unreadable::Sqlite(error)) if is_damaged(&error) => {
                tracing::error!(%error, "history unreadable; moving it aside");
                let aside = format!("{ASIDE_PREFIX}{}{ASIDE_SUFFIX}", now_ms());
                let shm = data_dir.join(format!("{DATABASE_FILE}-shm"));
                if shm.exists() {
                    std::fs::rename(&shm, data_dir.join(format!("{aside}-shm")))
                        .map_err(|e| e.to_string())?;
                }
                if has_copy {
                    std::fs::rename(&wal_copy, data_dir.join(format!("{aside}-wal")))
                        .map_err(|e| e.to_string())?;
                    let _ = std::fs::remove_file(&wal);
                } else if wal.exists() {
                    std::fs::rename(&wal, data_dir.join(format!("{aside}-wal")))
                        .map_err(|e| e.to_string())?;
                }
                std::fs::rename(&path, data_dir.join(&aside)).map_err(|e| e.to_string())?;
                connect(&path).map_err(|e| e.to_string())?
            }
            Err(Unreadable::Sqlite(error)) => return Err(error.to_string()),
        };
        Ok(Self {
            connection: Mutex::new(connection),
            audio_dir,
            damaged_ms: last_damaged_ms(data_dir)?,
            rows: Mutex::new(None),
            changes: AtomicU64::new(0),
            figures: Mutex::new(None),
            index: Mutex::new(SpellingIndex::default()),
            before_clean_again: Mutex::new(None),
        })
    }

    /// Stores `item`, with `samples` (16 kHz mono) as its recording when given. A recording
    /// that cannot be written leaves the row without one rather than losing it.
    pub fn record(&self, mut item: Item, samples: Option<&[f32]>) -> Result<(), String> {
        let wav = match samples {
            Some(samples) => {
                let name = format!("{}.wav", item.id);
                let path = self.audio_dir.join(&name);
                match write_wav(&path, samples) {
                    Ok(()) => {
                        item.audio_file = Some(name);
                        Some(path)
                    }
                    Err(error) => {
                        tracing::warn!(%error, "recording not written; the dictation is kept without it");
                        if path.is_file() {
                            remove_recording(&path);
                        }
                        None
                    }
                }
            }
            None => None,
        };
        let inserted = lock(&self.connection).execute(
            &format!(
                "INSERT INTO dictations ({COLUMNS}) VALUES (:id, :recorded_ms, :raw, :cleaned, \
                 :delivered, :failure, :transcription_ms, :transcription_engine, :cleanup_ms, \
                 :cleanup_engine, :delivery_ms, :language, :language_source, :audio_file, :app, \
                 :bundle_id, :context_ms, :delivery_outcome, :intent, :transform_name, :selected_text, \
                 :duration_ms, :edit_vector, :final_text_is_raw, :corrected_text, :context_summary)"
            ),
            named_params! {
                ":id": item.id,
                ":recorded_ms": item.recorded_ms,
                ":raw": item.raw_transcript,
                ":cleaned": item.cleaned_text,
                ":delivered": item.delivered_text,
                ":failure": item.failure_reason.as_deref().map(failure_status),
                ":transcription_ms": item.transcription_ms,
                ":transcription_engine": item.transcription_engine,
                ":cleanup_ms": item.cleanup_ms,
                ":cleanup_engine": item.cleanup_engine,
                ":delivery_ms": item.delivery_ms,
                ":language": item.language,
                ":language_source": item.language_source,
                ":audio_file": item.audio_file,
                ":app": item.app,
                ":bundle_id": item.bundle_id,
                ":context_ms": item.context_ms,
                ":delivery_outcome": item.delivery_outcome,
                ":intent": item.intent.as_str(),
                ":transform_name": item.transform_name,
                ":selected_text": item.selected_text,
                ":duration_ms": item.duration_ms,
                ":edit_vector": item.edit_vector,
                ":final_text_is_raw": item.final_text_is_raw,
                ":corrected_text": item.corrected_text,
                ":context_summary": item.context_summary,
            },
        );
        if let Err(error) = inserted {
            if let Some(path) = wav {
                let _ = std::fs::remove_file(path);
            }
            return Err(error.to_string());
        }
        self.changed();
        Ok(())
    }

    /// Records how the delivery of dictation `id` ended.
    pub fn set_delivery_outcome(&self, id: &str, outcome: &str) -> Result<(), String> {
        lock(&self.connection)
            .execute(
                "UPDATE dictations SET delivery_outcome = :outcome WHERE id = :id",
                named_params! { ":outcome": outcome, ":id": id },
            )
            .map_err(|e| e.to_string())?;
        self.changed();
        Ok(())
    }

    /// Records how much dictation `id` was edited after delivery.
    pub fn set_edit_vector(&self, id: &str, vector: &str) -> Result<(), String> {
        lock(&self.connection)
            .execute(
                "UPDATE dictations SET edit_vector = :vector WHERE id = :id",
                named_params! { ":vector": vector, ":id": id },
            )
            .map_err(|e| e.to_string())?;
        self.changed();
        Ok(())
    }

    /// Stores Clean Again's result for dictation `id`. The new text is not delivered, so the
    /// delivered text, outcome and Undo AI Edit are cleared.
    /// What the row was before is kept for [`Self::undo_clean_again`].
    pub fn record_cleaned_again(&self, id: &str, again: &Recleaned) -> Result<(), String> {
        let connection = lock(&self.connection);
        let before = connection
            .query_row(
                "SELECT cleaned_text, cleanup_engine, cleanup_ms, delivered_text, \
                 delivery_outcome, final_text_is_raw, failure_reason FROM dictations WHERE id = :id",
                named_params! { ":id": id },
                |row| {
                    Ok(BeforeCleanAgain {
                        cleaned_text: row.get(0)?,
                        cleanup_engine: row.get(1)?,
                        cleanup_ms: row.get(2)?,
                        delivered_text: row.get(3)?,
                        delivery_outcome: row.get(4)?,
                        final_text_is_raw: row.get(5)?,
                        failure_reason: row.get(6)?,
                    })
                },
            )
            .optional()
            .map_err(|e| e.to_string())?;
        connection
            .execute(
                "UPDATE dictations SET cleaned_text = :cleaned, cleanup_engine = :engine, \
                 cleanup_ms = COALESCE(:ms, cleanup_ms), delivered_text = NULL, \
                 delivery_outcome = NULL, final_text_is_raw = 0, failure_reason = :failure \
                 WHERE id = :id",
                named_params! {
                    ":cleaned": again.text,
                    ":engine": again.cleanup_engine,
                    ":ms": again.cleanup_ms,
                    ":failure": again.failure.as_deref().map(failure_status),
                    ":id": id,
                },
            )
            .map_err(|e| e.to_string())?;
        drop(connection);
        *lock(&self.before_clean_again) = before.map(|before| (id.to_owned(), before));
        self.changed();
        Ok(())
    }

    /// Puts dictation `id` back as it was before the last Clean Again, once. Errs when the last
    /// Clean Again was of another row, or there is none to undo since Utter started.
    pub fn undo_clean_again(&self, id: &str) -> Result<(), String> {
        let mut kept = lock(&self.before_clean_again);
        let Some((_, before)) = kept.as_ref().filter(|(kept_id, _)| kept_id == id) else {
            return Err("There is no Clean Again to undo for this dictation.".into());
        };
        lock(&self.connection)
            .execute(
                "UPDATE dictations SET cleaned_text = :cleaned, cleanup_engine = :engine, \
                 cleanup_ms = :ms, delivered_text = :delivered, delivery_outcome = :outcome, \
                 final_text_is_raw = :raw, failure_reason = :failure WHERE id = :id",
                named_params! {
                    ":cleaned": before.cleaned_text,
                    ":engine": before.cleanup_engine,
                    ":ms": before.cleanup_ms,
                    ":delivered": before.delivered_text,
                    ":outcome": before.delivery_outcome,
                    ":raw": before.final_text_is_raw,
                    ":failure": before.failure_reason,
                    ":id": id,
                },
            )
            .map_err(|e| e.to_string())?;
        *kept = None;
        self.changed();
        Ok(())
    }

    /// Stores a Retry's result for dictation `id`: new transcript, cleaned text, engines, times
    /// and language. The row is no longer failed and is shown cleaned.
    pub fn record_retried(
        &self,
        id: &str,
        heard: &Retranscribed<'_>,
        again: &Recleaned,
    ) -> Result<(), String> {
        lock(&self.connection)
            .execute(
                "UPDATE dictations SET raw_transcript = :raw, cleaned_text = :cleaned, \
                 transcription_engine = :transcription, transcription_ms = :transcription_ms, \
                 cleanup_engine = :engine, cleanup_ms = COALESCE(:ms, cleanup_ms), \
                 language = :language, language_source = :language_source, \
                 final_text_is_raw = 0, failure_reason = :failure WHERE id = :id",
                named_params! {
                    ":raw": heard.raw,
                    ":cleaned": again.text,
                    ":transcription": heard.engine,
                    ":transcription_ms": heard.ms,
                    ":engine": again.cleanup_engine,
                    ":ms": again.cleanup_ms,
                    ":language": heard.language,
                    ":language_source": heard.language_source,
                    ":failure": again.failure.as_deref().map(failure_status),
                    ":id": id,
                },
            )
            .map_err(|e| e.to_string())?;
        // What Clean Again replaced was cleaned from the transcript this Retry replaced.
        self.forget_undo(id);
        self.changed();
        Ok(())
    }

    /// Drops what [`Self::undo_clean_again`] would put back in dictation `id`.
    fn forget_undo(&self, id: &str) {
        lock(&self.before_clean_again).take_if(|(kept, _)| kept == id);
    }

    /// Records why a Retry failed; nothing else in the row changes.
    pub fn record_retry_failed(&self, id: &str, reason: &str) -> Result<(), String> {
        self.update(
            "UPDATE dictations SET failure_reason = :value WHERE id = :id",
            id,
            &failure_status(reason),
        )
    }

    /// Runs `sql` with `:value` and `:id` bound, then drops the search cache.
    fn update(&self, sql: &str, id: &str, value: &dyn rusqlite::ToSql) -> Result<(), String> {
        lock(&self.connection)
            .execute(sql, named_params! { ":value": value, ":id": id })
            .map_err(|e| e.to_string())?;
        self.changed();
        Ok(())
    }

    /// One row by id.
    pub fn get(&self, id: &str) -> Result<Option<Item>, String> {
        let mut found = self.items_where("WHERE id = :id", id)?;
        Ok(found.pop())
    }

    /// The recording of dictation `id`, when one is on disk.
    pub fn recording(&self, id: &str) -> Result<Option<PathBuf>, String> {
        Ok(self
            .get(id)?
            .and_then(|item| item.audio_file)
            .map(|name| self.audio_dir.join(name))
            .filter(|path| path.is_file()))
    }

    /// A row changed: the rows kept in memory are read again when next asked for. Never called
    /// with `connection` locked, since `search` locks it while holding `rows`.
    fn changed(&self) {
        *lock(&self.rows) = None;
        self.changes.fetch_add(1, Ordering::SeqCst);
    }

    /// The figures `work_out` makes from every row, kept until a row changes or `day` does.
    pub fn figures(
        &self,
        day: i64,
        work_out: impl FnOnce(&[Item]) -> InsightsInfo,
    ) -> Result<InsightsInfo, String> {
        // Read before the rows: a change meanwhile has them worked out again next time.
        let changes = self.changes.load(Ordering::SeqCst);
        if let Some((after, on, figures)) = lock(&self.figures).as_ref()
            && (*after, *on) == (changes, day)
        {
            return Ok(figures.clone());
        }
        let figures = work_out(&self.all()?);
        *lock(&self.figures) = Some((changes, day, figures.clone()));
        Ok(figures)
    }

    /// Deletes dictation `id` and its recording; false when there was none.
    pub fn delete(&self, id: &str) -> Result<bool, String> {
        let recording = self.recording(id)?;
        let removed = {
            let connection = lock(&self.connection);
            let removed = connection
                .execute(
                    "DELETE FROM dictations WHERE id = :id",
                    named_params! { ":id": id },
                )
                .map_err(|e| e.to_string())?;
            wipe_deleted(&connection);
            removed
        };
        if let Some(path) = recording {
            remove_recording(&path);
        }
        self.forget_undo(id);
        self.changed();
        Ok(removed > 0)
    }

    /// Deletes every dictation and recording, those of a damaged store moved aside too; returns
    /// how many dictations went.
    pub fn clear(&self) -> Result<usize, String> {
        let removed = {
            let connection = lock(&self.connection);
            let removed = connection
                .execute("DELETE FROM dictations", [])
                .map_err(|e| e.to_string())?;
            wipe_deleted(&connection);
            removed
        };
        if let Some(Ok(entries)) = self.audio_dir.parent().map(std::fs::read_dir) {
            for entry in entries.filter_map(Result::ok) {
                if entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(ASIDE_PREFIX)
                    && let Err(error) = std::fs::remove_file(entry.path())
                {
                    tracing::warn!(%error, "a damaged History set aside was not deleted");
                }
            }
        }
        if let Ok(entries) = std::fs::read_dir(&self.audio_dir) {
            for entry in entries.filter_map(Result::ok) {
                remove_recording(&entry.path());
            }
        }
        *lock(&self.before_clean_again) = None;
        self.changed();
        Ok(removed)
    }

    /// The folder recordings are kept in.
    pub fn audio_dir(&self) -> &Path {
        &self.audio_dir
    }

    /// The newest row that has words to show; a dictation that failed with none is passed over.
    pub fn newest_with_words(&self) -> Result<Option<Item>, String> {
        let items = self.search("")?;
        Ok(items
            .into_iter()
            .find(|item| !item.final_text().trim().is_empty()))
    }

    /// Every row, oldest first, for Insights.
    pub fn all(&self) -> Result<Vec<Item>, String> {
        self.items("ORDER BY recorded_ms ASC")
    }

    /// The rows `query` finds, newest first; every row for an empty query.
    pub fn search(&self, query: &str) -> Result<Vec<Item>, String> {
        let mut rows = lock(&self.rows);
        if rows.is_none() {
            let items = self.items("ORDER BY recorded_ms DESC")?;
            *rows = Some(items.into_iter().map(Row::new).collect());
        }
        let rows = rows.as_deref().unwrap_or_default();
        let found = search::filter(rows, query, &mut lock(&self.index));
        Ok(found.into_iter().map(|row| row.item.clone()).collect())
    }

    /// Deletes dictations older than `retention` allows, with their recordings, and recordings no
    /// row names (after an hour's grace, or, from before a damaged store was moved aside, once
    /// `retention` allows); returns how many dictations went.
    pub fn sweep(&self, retention: Retention, now_ms: i64) -> Result<usize, String> {
        let mut removed = 0;
        if let Some(cutoff) = retention.cutoff_ms(now_ms) {
            let files: Vec<Option<String>>;
            {
                let mut connection = lock(&self.connection);
                let transaction = connection.transaction().map_err(|e| e.to_string())?;
                files = {
                    let mut statement = transaction
                        .prepare("SELECT audio_file FROM dictations WHERE recorded_ms < :cutoff")
                        .map_err(|e| e.to_string())?;
                    statement
                        .query_map(named_params! { ":cutoff": cutoff }, |row| row.get(0))
                        .and_then(Iterator::collect)
                        .map_err(|e| e.to_string())?
                };
                removed = transaction
                    .execute(
                        "DELETE FROM dictations WHERE recorded_ms < :cutoff",
                        named_params! { ":cutoff": cutoff },
                    )
                    .map_err(|e| e.to_string())?;
                transaction.commit().map_err(|e| e.to_string())?;
                if removed > 0 {
                    wipe_deleted(&connection);
                }
            }
            if removed > 0 {
                self.changed();
            }
            for name in files.into_iter().flatten() {
                remove_recording(&self.audio_dir.join(name));
            }
        }
        self.sweep_orphans(retention, now_ms)?;
        Ok(removed)
    }

    /// Deletes the recordings of dictations recorded before `cutoff_ms`, keeping their rows and
    /// words; returns how many recordings went. Their rows still name them, which is how History
    /// tells their audio was deleted.
    pub fn delete_audio_before(&self, cutoff_ms: i64) -> Result<usize, String> {
        let names: Vec<String> = {
            let connection = lock(&self.connection);
            let mut statement = connection
                .prepare(
                    "SELECT audio_file FROM dictations \
                     WHERE recorded_ms < :cutoff AND audio_file IS NOT NULL",
                )
                .map_err(|e| e.to_string())?;
            statement
                .query_map(named_params! { ":cutoff": cutoff_ms }, |row| row.get(0))
                .and_then(Iterator::collect)
                .map_err(|e| e.to_string())?
        };
        let mut removed = 0;
        for name in names {
            let path = self.audio_dir.join(name);
            if path.is_file() {
                remove_recording(&path);
                removed += usize::from(!path.exists());
            }
        }
        Ok(removed)
    }

    /// Deletes recordings on disk that no row names, once past the grace period; one a damaged
    /// store may name only when it is older than `retention` allows.
    fn sweep_orphans(&self, retention: Retention, now_ms: i64) -> Result<(), String> {
        let named: Vec<String> = {
            let connection = lock(&self.connection);
            let mut statement = connection
                .prepare("SELECT audio_file FROM dictations WHERE audio_file IS NOT NULL")
                .map_err(|e| e.to_string())?;
            statement
                .query_map([], |row| row.get(0))
                .and_then(Iterator::collect)
                .map_err(|e| e.to_string())?
        };
        let referenced: HashSet<&str> = named.iter().map(String::as_str).collect();
        let cutoff = retention.cutoff_ms(now_ms);
        let kept = |modified: i64| {
            self.damaged_ms.is_some_and(|damaged| modified <= damaged)
                && cutoff.is_none_or(|cutoff| modified >= cutoff)
        };
        let on_disk: Vec<(String, i64)> = std::fs::read_dir(&self.audio_dir)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let modified = entry.metadata().ok()?.modified().ok()?;
                let ms = modified.duration_since(UNIX_EPOCH).ok()?.as_millis() as i64;
                Some((entry.file_name().into_string().ok()?, ms))
            })
            .filter(|(_, modified)| !kept(*modified))
            .collect();
        for name in retention::abandoned(&on_disk, &referenced, now_ms) {
            remove_recording(&self.audio_dir.join(name));
        }
        Ok(())
    }

    /// Writes every dictation History holds, oldest first, as a dataset folder in `destination`.
    pub fn export(&self, destination: &Path, now_ms: i64) -> Result<dataset::Summary, String> {
        let items = self.items("ORDER BY recorded_ms ASC")?;
        let rows: Vec<_> = items
            .iter()
            .map(|item| {
                let source = item.audio_file.as_ref().map(|f| self.audio_dir.join(f));
                let recording = match &source {
                    None => Recording::NotSaved,
                    Some(path) if path.is_file() => Recording::Present {
                        seconds: wav_seconds(path),
                    },
                    Some(_) => Recording::Deleted,
                };
                (dataset_record::record_for(item, recording), source)
            })
            .collect();
        dataset::write(
            &rows,
            destination,
            &dataset_record::dataset_folder_name(now_ms),
        )
        .map_err(|e| e.to_string())
    }

    /// The rows an `ORDER BY` / `LIMIT` clause selects.
    fn items(&self, order: &str) -> Result<Vec<Item>, String> {
        self.items_where(order, "")
    }

    /// The rows a clause selects; `:id` in it is bound to `id`.
    fn items_where(&self, clause: &str, id: &str) -> Result<Vec<Item>, String> {
        let connection = lock(&self.connection);
        let mut statement = connection
            .prepare(&format!("SELECT {COLUMNS} FROM dictations {clause}"))
            .map_err(|e| e.to_string())?;
        let params: &[(&str, &dyn rusqlite::ToSql)] = if clause.contains(":id") {
            &[(":id", &id)]
        } else {
            &[]
        };
        statement
            .query_map(params, |row| {
                Ok(Item {
                    id: row.get(0)?,
                    recorded_ms: row.get(1)?,
                    raw_transcript: row.get(2)?,
                    cleaned_text: row.get(3)?,
                    delivered_text: row.get(4)?,
                    failure_reason: row.get(5)?,
                    transcription_ms: row.get(6)?,
                    transcription_engine: row.get(7)?,
                    cleanup_ms: row.get(8)?,
                    cleanup_engine: row.get(9)?,
                    delivery_ms: row.get(10)?,
                    language: row.get(11)?,
                    language_source: row.get(12)?,
                    audio_file: row.get(13)?,
                    app: row.get(14)?,
                    bundle_id: row.get(15)?,
                    context_ms: row.get(16)?,
                    delivery_outcome: row.get(17)?,
                    intent: Intent::from_name(
                        row.get::<_, Option<String>>(18)?.as_deref().unwrap_or(""),
                    ),
                    transform_name: row.get(19)?,
                    selected_text: row.get(20)?,
                    duration_ms: row.get(21)?,
                    edit_vector: row.get(22)?,
                    final_text_is_raw: row.get(23)?,
                    corrected_text: row.get(24)?,
                    context_summary: row.get(25)?,
                })
            })
            .and_then(Iterator::collect)
            .map_err(|e| e.to_string())
    }
}

/// Empties the write-ahead log into the database, where a deleted row is overwritten: until then
/// the log still holds its words.
fn wipe_deleted(connection: &Connection) {
    let busy = connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
        row.get::<_, i64>(0)
    });
    match busy {
        Ok(0) => {}
        Ok(_) => tracing::warn!("deleted words stay in History's log until it is next emptied"),
        Err(error) => tracing::warn!(%error, "History's log was not emptied after a delete"),
    }
}

/// Why the store could not be used.
enum Unreadable {
    Sqlite(rusqlite::Error),
    Newer(i64),
}

impl From<rusqlite::Error> for Unreadable {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

/// Opens the file with WAL and secure delete (so deleted speech is overwritten), migrates an
/// older schema and creates the table on a new file.
fn connect(path: &Path) -> Result<Connection, Unreadable> {
    let connection = Connection::open(path)?;
    connection.execute_batch("PRAGMA journal_mode = WAL; PRAGMA secure_delete = ON;")?;
    let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(Unreadable::Newer(version));
    }
    let migrations = [
        (2, MIGRATE_TO_2),
        (3, MIGRATE_TO_3),
        (4, MIGRATE_TO_4),
        (5, MIGRATE_TO_5),
    ];
    for (target, migration) in migrations {
        if version != 0 && version < target {
            connection.execute_batch(&format!(
                "BEGIN; {migration} PRAGMA user_version = {target}; COMMIT;"
            ))?;
        }
    }
    connection.execute_batch(&format!(
        "BEGIN; {SCHEMA} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
    ))?;
    // Reading a row proves the file is a database, not only that it opened.
    connection
        .query_row("SELECT id FROM dictations LIMIT 1", [], |row| {
            row.get::<_, String>(0)
        })
        .optional()?;
    Ok(connection)
}

/// When the newest damaged store in `data_dir` was moved aside, from its name.
fn last_damaged_ms(data_dir: &Path) -> Result<Option<i64>, String> {
    Ok(std::fs::read_dir(data_dir)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let ms = name
                .strip_prefix(ASIDE_PREFIX)?
                .strip_suffix(ASIDE_SUFFIX)?;
            ms.parse().ok()
        })
        .max())
}

/// Whether SQLite found the file damaged or not a database, the errors that move it aside.
fn is_damaged(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
    )
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sqlite(error) => error.fmt(f),
            Self::Newer(version) => write!(f, "layout {version} is newer than this build's"),
        }
    }
}

/// Writes `samples` as 16 kHz mono 16-bit PCM, History's recording format.
fn write_wav(path: &Path, samples: &[f32]) -> Result<(), hound::Error> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: utter_platform::audio::SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec)?;
    for &sample in samples {
        writer.write_sample((sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16)?;
    }
    writer.finalize()
}

/// The 16 kHz mono samples of a recording History keeps, as floats.
pub fn read_wav(path: &Path) -> Result<Vec<f32>, String> {
    let mut reader = hound::WavReader::open(path).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    if spec.channels != 1 || spec.sample_rate != utter_platform::audio::SAMPLE_RATE {
        return Err("the recording is not 16 kHz mono".into());
    }
    match spec.sample_format {
        hound::SampleFormat::Int => {
            let scale = (1i64 << (spec.bits_per_sample.saturating_sub(1))) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|s| s as f32 / scale))
                .collect::<Result<_, _>>()
                .map_err(|e| e.to_string())
        }
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string()),
    }
}

/// The recording's length in seconds; `None` when it cannot be read.
fn wav_seconds(path: &Path) -> Option<f64> {
    let reader = hound::WavReader::open(path).ok()?;
    let rate = reader.spec().sample_rate;
    (rate > 0).then(|| f64::from(reader.duration()) / f64::from(rate))
}

/// Deletes a recording, logging any failure other than it being gone already.
fn remove_recording(path: &Path) {
    if let Err(error) = std::fs::remove_file(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%error, path = %path.display(), "recording not deleted");
    }
}

/// Now, in Unix milliseconds.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

/// Locks `mutex`, ignoring poisoning: the guarded data stays usable after a panic.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use crate::schema_check;

    const DAY_MS: i64 = 86_400_000;

    struct Temporary(PathBuf);

    impl Temporary {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("utter-history-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }
    }

    impl Drop for Temporary {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn item(id: &str, recorded_ms: i64, raw: &str, cleaned: &str) -> Item {
        Item {
            id: id.into(),
            recorded_ms,
            raw_transcript: raw.into(),
            cleaned_text: cleaned.into(),
            delivered_text: Some(cleaned.into()),
            failure_reason: None,
            transcription_ms: Some(250),
            transcription_engine: Some("local:nemotron-3.5-1120ms".into()),
            cleanup_ms: None,
            cleanup_engine: Some("none".into()),
            delivery_ms: Some(30),
            language: Some("en".into()),
            language_source: Some("detected".into()),
            audio_file: None,
            app: Some("Notepad".into()),
            bundle_id: Some("notepad.exe".into()),
            context_ms: Some(4),
            delivery_outcome: None,
            ..Item::default()
        }
    }

    /// Whether `phrase` is in any of the store's files in `dir`.
    fn on_disk(dir: &Path, phrase: &str) -> bool {
        std::fs::read_dir(dir)
            .expect("dir")
            .filter_map(Result::ok)
            .filter(|e| {
                e.path().is_file() && e.file_name().to_string_lossy().starts_with("history")
            })
            .any(|e| {
                let bytes = std::fs::read(e.path()).expect("read");
                bytes
                    .windows(phrase.len())
                    .any(|part| part == phrase.as_bytes())
            })
    }

    #[test]
    fn deleted_words_are_gone_from_the_disk() {
        let t = Temporary::new("wiped");
        let history = History::open(&t.0).expect("open");
        let now = now_ms();
        let phrase = "marigold lanterns by the quay";
        let put = |recorded_ms| {
            let item = Item {
                id: crate::new_uuid(),
                recorded_ms,
                raw_transcript: phrase.into(),
                ..Item::default()
            };
            history.record(item.clone(), None).expect("record");
            assert!(on_disk(&t.0, phrase));
            item.id
        };
        let id = put(now);
        assert!(history.delete(&id).expect("delete"));
        assert!(!on_disk(&t.0, phrase), "after a delete");
        put(now - 40 * 86_400_000);
        assert_eq!(history.sweep(Retention::ThirtyDays, now).expect("sweep"), 1);
        assert!(!on_disk(&t.0, phrase), "after a sweep");
        put(now);
        std::fs::write(t.0.join("history-unreadable-1.sqlite"), phrase).expect("aside");
        assert_eq!(history.clear().expect("clear"), 1);
        assert!(!on_disk(&t.0, phrase), "after a clear");
    }

    #[test]
    fn figures_are_worked_out_again_only_after_a_change_or_a_new_day() {
        let t = Temporary::new("figures");
        let history = History::open(&t.0).expect("open");
        let mut reads = 0;
        let mut ask = |day| {
            history
                .figures(day, |items| {
                    reads += 1;
                    assert!(items.len() < 2);
                    crate::commands::worked_out(items, now_ms())
                })
                .expect("figures");
            reads
        };
        assert_eq!([ask(1), ask(1), ask(2)], [1, 1, 2]);
        let item = Item {
            id: crate::new_uuid(),
            recorded_ms: now_ms(),
            raw_transcript: "one".into(),
            ..Item::default()
        };
        history.record(item, None).expect("record");
        assert_eq!([ask(2), ask(2)], [3, 3]);
    }

    /// A sweep that deletes and a search that reads the rows again, at the same time.
    #[test]
    fn a_sweep_and_a_search_never_wait_for_each_other() {
        let t = Temporary::new("locks");
        let history = std::sync::Arc::new(History::open(&t.0).expect("open"));
        let now = now_ms();
        let (done, finished) = std::sync::mpsc::channel();
        for sweeps in [true, false] {
            let history = std::sync::Arc::clone(&history);
            let done = done.clone();
            std::thread::spawn(move || {
                for _ in 0..400 {
                    if sweeps {
                        let item = Item {
                            id: crate::new_uuid(),
                            recorded_ms: now - 40 * 86_400_000,
                            raw_transcript: "old".into(),
                            ..Item::default()
                        };
                        history.record(item, None).expect("record");
                        history.sweep(Retention::ThirtyDays, now).expect("sweep");
                    } else {
                        history.changed();
                        history.search("").expect("search");
                    }
                }
                done.send(()).expect("told");
            });
        }
        for _ in 0..2 {
            finished
                .recv_timeout(std::time::Duration::from_secs(60))
                .expect("neither waits forever");
        }
    }

    #[test]
    fn the_newest_row_with_words_passes_over_empty_ones() {
        let t = Temporary::new("newest-with-words");
        let history = History::open(&t.0).expect("open");
        let newest = |history: &History| {
            history
                .newest_with_words()
                .expect("read")
                .map(|item| item.cleaned_text)
        };
        assert_eq!(newest(&history), None);
        for (id, at, words) in [
            ("00000001-0000-4000-8000-000000000000", 1, "First."),
            ("00000002-0000-4000-8000-000000000000", 2, "Second."),
            ("00000003-0000-4000-8000-000000000000", 3, " "),
        ] {
            history
                .record(item(id, at, words, words), None)
                .expect("record");
        }
        assert_eq!(newest(&history).as_deref(), Some("Second."));
    }

    #[test]
    fn records_search_sweep_and_export() {
        let t = Temporary::new("round-trip");
        let history = History::open(&t.0).expect("open");
        let now = 1_788_000_000_000;
        let samples = vec![0.25_f32; 16_000];
        history
            .record(
                item(
                    "00000001-0000-4000-8000-000000000000",
                    now - 40 * DAY_MS,
                    "call Velmora",
                    "Call Velmora.",
                ),
                Some(&samples),
            )
            .expect("old");
        history
            .record(
                item(
                    "00000002-0000-4000-8000-000000000000",
                    now - DAY_MS,
                    "मुझे कल आना है",
                    "मुझे कल आना है।",
                ),
                Some(&samples),
            )
            .expect("recent");
        history
            .record(
                item(
                    "00000003-0000-4000-8000-000000000000",
                    now,
                    "send it to Priya",
                    "Send it to Priya.",
                ),
                None,
            )
            .expect("newest");

        let ids = |items: Vec<Item>| items.into_iter().map(|i| i.id).collect::<Vec<_>>();
        assert_eq!(history.search("").expect("all").len(), 3);
        assert_eq!(
            ids(history.search("mujhe").expect("roman finds devanagari")),
            ["00000002-0000-4000-8000-000000000000"]
        );
        assert_eq!(
            ids(history.search("vilmora").expect("sounds like")),
            ["00000001-0000-4000-8000-000000000000"]
        );

        // Reopening reads the same rows.
        drop(history);
        let history = History::open(&t.0).expect("reopen");
        assert_eq!(
            ids(history.search("").expect("all")),
            [
                "00000003-0000-4000-8000-000000000000",
                "00000002-0000-4000-8000-000000000000",
                "00000001-0000-4000-8000-000000000000"
            ]
        );

        assert_eq!(history.sweep(Retention::ThirtyDays, now).expect("sweep"), 1);
        assert_eq!(history.search("").expect("all").len(), 2);
        assert!(
            !t.0.join(AUDIO_DIR)
                .join("00000001-0000-4000-8000-000000000000.wav")
                .exists()
        );
        assert!(
            t.0.join(AUDIO_DIR)
                .join("00000002-0000-4000-8000-000000000000.wav")
                .is_file()
        );

        let out = t.0.join("out");
        std::fs::create_dir_all(&out).expect("out");
        let summary = history.export(&out, now).expect("export");
        assert_eq!((summary.dictations, summary.recordings), (2, 1));
        let schema = schema_check::load("dataset-record.schema.json");
        let manifest =
            std::fs::read_to_string(summary.folder.join("manifest.jsonl")).expect("manifest");
        let rows: Vec<serde_json::Value> = manifest
            .lines()
            .map(|l| serde_json::from_str(l).expect("a row"))
            .collect();
        assert_eq!(rows.len(), 2);
        for row in &rows {
            assert_eq!(
                schema_check::problems(row, &schema),
                Vec::<String>::new(),
                "{row}"
            );
        }
        assert_eq!(rows[0]["audio"], "audio/20260828-104000-00000002.wav");
        assert_eq!(rows[0]["audio_seconds"], 1.0);
        assert_eq!(rows[1]["audio"], "");
        assert_eq!(rows[1]["audio_missing_reason"], "no recording saved");
        assert_eq!(rows[1]["total_ms"], 284);
        assert_eq!(rows[1]["bundle_id"], "notepad.exe");
        assert_eq!(rows[1]["app"], "Notepad");
        assert!(
            summary
                .folder
                .join("audio/20260828-104000-00000002.wav")
                .is_file()
        );
    }

    #[test]
    fn a_layout_1_file_gains_the_new_columns_and_keeps_its_rows() {
        let t = Temporary::new("layout-1");
        {
            let old = Connection::open(t.0.join(DATABASE_FILE)).expect("open");
            old.execute_batch(
                "CREATE TABLE dictations (id TEXT PRIMARY KEY NOT NULL, \
                 recorded_ms INTEGER NOT NULL, raw_transcript TEXT NOT NULL, \
                 cleaned_text TEXT NOT NULL, delivered_text TEXT, failure_reason TEXT, \
                 transcription_ms INTEGER, transcription_engine TEXT, cleanup_ms INTEGER, \
                 cleanup_engine TEXT, delivery_ms INTEGER, language TEXT, \
                 language_source TEXT, audio_file TEXT); \
                 INSERT INTO dictations (id, recorded_ms, raw_transcript, cleaned_text) \
                 VALUES ('a', 1, 'hello', 'Hello.'); PRAGMA user_version = 1;",
            )
            .expect("layout 1");
        }
        let history = History::open(&t.0).expect("open");
        let rows = history.search("").expect("rows");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].bundle_id, None);
        history
            .set_delivery_outcome("a", "landed")
            .expect("outcome");
        assert_eq!(
            history.search("").expect("rows")[0]
                .delivery_outcome
                .as_deref(),
            Some("landed")
        );
        drop(history);
        let reopened = Connection::open(t.0.join(DATABASE_FILE)).expect("reopen");
        let version: i64 = reopened
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("version");
        assert_eq!(version, SCHEMA_VERSION);
    }

    /// Undo puts a row back as it was before Clean Again, once, and only for that row.
    #[test]
    fn clean_again_is_undone() {
        let t = Temporary::new("undo-again");
        let history = History::open(&t.0).expect("open");
        let id = "0000000a-0000-4000-8000-000000000000";
        let mut row = item(id, 1, "so um call sam", "So, call Sam.");
        row.delivery_outcome = Some("landed".into());
        history.record(row, None).expect("record");
        let again = Recleaned {
            text: "Call Sam.".into(),
            cleanup_engine: "groq:openai/gpt-oss-20b".into(),
            cleanup_ms: Some(400),
            failure: None,
        };
        history
            .record_cleaned_again(id, &again)
            .expect("clean again");
        assert!(
            history
                .undo_clean_again("0000000b-0000-4000-8000-000000000000")
                .is_err()
        );
        history.undo_clean_again(id).expect("undo");
        let row = history.get(id).expect("get").expect("row");
        assert_eq!(row.cleaned_text, "So, call Sam.");
        assert_eq!(row.delivery_outcome.as_deref(), Some("landed"));
        assert!(history.undo_clean_again(id).is_err());
    }

    /// Clean Again and Retry update a row, and the recording reads back as the samples written.
    #[test]
    fn rows_are_cleaned_again_and_retried() {
        let t = Temporary::new("again");
        let history = History::open(&t.0).expect("open");
        let id = "00000009-0000-4000-8000-000000000000";
        let mut row = item(id, 1, "so um call sam", "So, call Sam.");
        row.failure_reason = Some("The text could not be pasted".into());
        row.delivery_outcome = Some("landed".into());
        row.final_text_is_raw = true;
        row.context_summary = Some("The user is writing to Sam.".into());
        let samples: Vec<f32> = (0..1600).map(|i| (i as f32 / 1600.0) - 0.5).collect();
        history.record(row, Some(&samples)).expect("record");
        let read = read_wav(&history.recording(id).expect("path").expect("kept")).expect("read");
        assert_eq!(read.len(), samples.len());
        assert!(read.iter().zip(&samples).all(|(a, b)| (a - b).abs() < 1e-3));

        let again = Recleaned {
            text: "Call Sam.".into(),
            cleanup_engine: "groq:openai/gpt-oss-20b".into(),
            cleanup_ms: Some(400),
            failure: None,
        };
        history
            .record_cleaned_again(id, &again)
            .expect("clean again");
        let row = history.get(id).expect("get").expect("row");
        assert_eq!(row.cleaned_text, "Call Sam.");
        assert_eq!(
            row.cleanup_engine.as_deref(),
            Some("groq:openai/gpt-oss-20b")
        );
        assert_eq!(row.cleanup_ms, Some(400));
        assert_eq!((&row.delivered_text, &row.delivery_outcome), (&None, &None));
        assert!(!row.final_text_is_raw && !row.failed());
        assert_eq!(row.raw_transcript, "so um call sam");
        assert_eq!(
            row.context_summary.as_deref(),
            Some("The user is writing to Sam.")
        );

        history
            .record_retry_failed(id, "The speech model is not downloaded.")
            .expect("failed");
        let row = history.get(id).expect("get").expect("row");
        assert_eq!(
            row.failure_reason.as_deref(),
            Some("Error: The speech model is not downloaded.")
        );
        assert_eq!(row.cleaned_text, "Call Sam.");

        // A row kept from Undo AI Edit shows the cleaned text after a Retry.
        history
            .update(
                "UPDATE dictations SET final_text_is_raw = :value WHERE id = :id",
                id,
                &true,
            )
            .expect("raw");
        let heard = Retranscribed {
            raw: "call sam now",
            engine: "local:nemotron-3.5-1120ms",
            ms: 900,
            language: Some("en"),
            language_source: Some("setting"),
        };
        history.record_retried(id, &heard, &again).expect("retried");
        let row = history.get(id).expect("get").expect("row");
        assert_eq!(row.raw_transcript, "call sam now");
        assert_eq!(
            row.transcription_engine.as_deref(),
            Some("local:nemotron-3.5-1120ms")
        );
        assert_eq!(row.transcription_ms, Some(900));
        assert_eq!(row.cleanup_ms, Some(400));
        assert_eq!(row.language.as_deref(), Some("en"));
        assert_eq!(row.language_source.as_deref(), Some("setting"));
        assert!(!row.final_text_is_raw);
        assert!(!row.failed());
        // The Clean Again before it was of the transcript this Retry replaced.
        assert!(history.undo_clean_again(id).is_err());
    }

    /// A recording that cannot be written leaves the row, without a recording.
    #[test]
    fn a_recording_not_written_keeps_the_row() {
        let t = Temporary::new("unwritable");
        let history = History::open(&t.0).expect("open");
        let id = "00000009-0000-4000-8000-000000000000";
        // A folder where the recording would go makes the write fail.
        std::fs::create_dir_all(t.0.join(AUDIO_DIR).join(format!("{id}.wav"))).expect("in the way");
        history
            .record(
                item(id, 1_000, "hello there", "Hello there."),
                Some(&[0.1; 1600]),
            )
            .expect("recorded");
        let row = history.get(id).expect("get").expect("row");
        assert_eq!(row.cleaned_text, "Hello there.");
        assert_eq!(row.audio_file, None);
    }

    /// Old dictations lose their recordings and keep their rows and words.
    #[test]
    fn old_audio_goes_and_the_words_stay() {
        let t = Temporary::new("old-audio");
        let history = History::open(&t.0).expect("open");
        let old = "0000000A-0000-4000-8000-000000000000";
        let new = "0000000B-0000-4000-8000-000000000000";
        history
            .record(
                item(old, 1_000, "call sam", "Call Sam."),
                Some(&[0.1; 1600]),
            )
            .expect("record");
        history
            .record(
                item(new, 5_000, "call asha", "Call Asha."),
                Some(&[0.1; 1600]),
            )
            .expect("record");
        assert_eq!(history.delete_audio_before(2_000).expect("deleted"), 1);
        assert!(history.recording(old).expect("recording").is_none());
        assert!(history.recording(new).expect("recording").is_some());
        let row = history.get(old).expect("get").expect("row kept");
        assert_eq!(row.cleaned_text, "Call Sam.");
        assert!(
            row.audio_file.is_some(),
            "the row still names it, so it reads as deleted"
        );
        assert_eq!(history.delete_audio_before(2_000).expect("again"), 0);
    }

    /// A row kept from Undo AI Edit and Correct reads back as transcribed, with its correction.
    #[test]
    fn undo_correction_and_delete() {
        let t = Temporary::new("actions");
        let history = History::open(&t.0).expect("open");
        let id = "00000004-0000-4000-8000-000000000000";
        let mut row = item(id, 1_000, "send it to pria", "Send it to Priya.");
        row.final_text_is_raw = true;
        row.corrected_text = Some("Send it to Priya now.".into());
        history.record(row, Some(&[0.1; 1600])).expect("record");
        let row = history.get(id).expect("get").expect("row");
        assert!(row.final_text_is_raw);
        assert_eq!(row.final_text(), "send it to pria");
        assert_eq!(row.corrected_text.as_deref(), Some("Send it to Priya now."));
        assert!(history.recording(id).expect("recording").is_some());

        let other = "00000005-0000-4000-8000-000000000000";
        history
            .record(item(other, 2_000, "hello", "Hello."), None)
            .expect("record");
        assert_eq!(history.all().expect("all").len(), 2);

        assert!(history.delete(id).expect("delete"));
        assert!(!t.0.join(AUDIO_DIR).join(format!("{id}.wav")).exists());
        assert_eq!(history.clear().expect("clear"), 1);
        assert_eq!(history.all().expect("all").len(), 0);
        assert!(
            std::fs::read_dir(t.0.join(AUDIO_DIR))
                .expect("dir")
                .next()
                .is_none()
        );
    }

    /// A damaged store goes aside with its WAL, and the recordings its rows named stay.
    #[test]
    fn an_unreadable_file_is_moved_aside() {
        let t = Temporary::new("unreadable");
        std::fs::write(t.0.join(DATABASE_FILE), "not a database").expect("junk");
        std::fs::write(t.0.join(format!("{DATABASE_FILE}-wal")), "rows").expect("wal");
        std::fs::create_dir_all(t.0.join(AUDIO_DIR)).expect("audio");
        let recording = t.0.join(AUDIO_DIR).join("kept.wav");
        std::fs::write(&recording, "riff").expect("recording");
        let history = History::open(&t.0).expect("open afresh");
        assert!(history.search("").expect("empty").is_empty());
        let names: Vec<String> = std::fs::read_dir(&t.0)
            .expect("dir")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names
                .iter()
                .any(|n| n.starts_with("history-unreadable-") && n.ends_with(".sqlite"))
        );
        assert!(
            names
                .iter()
                .any(|n| n.starts_with("history-unreadable-") && n.ends_with("-wal"))
        );
        history
            .sweep(
                Retention::Forever,
                now_ms() + 2 * retention::ORPHAN_GRACE_MS,
            )
            .expect("sweep");
        assert!(recording.exists());
    }

    /// The recordings a damaged store named outlast the next launches too, until they are older
    /// than the retention allows; one abandoned since the damage still goes.
    #[test]
    fn recordings_from_before_the_damage_stay_after_a_restart() {
        let t = Temporary::new("damaged-restart");
        let history = History::open(&t.0).expect("open");
        let now = now_ms();
        history
            .record(item("old", now, "words", "Words."), Some(&[0.0; 160]))
            .expect("record");
        drop(history);
        let audio = t.0.join(AUDIO_DIR);
        let at = |name: &str, ms: i64| {
            std::fs::File::options()
                .write(true)
                .open(audio.join(name))
                .and_then(|f| f.set_modified(UNIX_EPOCH + Duration::from_millis(ms as u64)))
                .expect("time set");
        };
        at("old.wav", now - DAY_MS);
        for ending in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(t.0.join(format!("{DATABASE_FILE}{ending}")));
        }
        std::fs::write(t.0.join(DATABASE_FILE), "not a database").expect("junk");
        drop(History::open(&t.0).expect("open afresh"));

        let history = History::open(&t.0).expect("the next launch");
        std::fs::write(audio.join("since.wav"), "riff").expect("recording");
        at("since.wav", now + DAY_MS);
        let later = now + 2 * DAY_MS;
        history.sweep(Retention::ThirtyDays, later).expect("sweep");
        assert!(audio.join("old.wav").exists(), "named by the damaged store");
        assert!(!audio.join("since.wav").exists(), "abandoned since");
        let past = now + 30 * DAY_MS;
        history.sweep(Retention::Forever, past).expect("sweep");
        assert!(audio.join("old.wav").exists(), "kept forever");
        history.sweep(Retention::ThirtyDays, past).expect("sweep");
        assert!(!audio.join("old.wav").exists(), "past the retention");
    }

    #[test]
    fn a_recording_no_row_names_goes_after_an_hour() {
        let t = Temporary::new("orphans");
        let history = History::open(&t.0).expect("open");
        let orphan = t.0.join(AUDIO_DIR).join("orphan.wav");
        std::fs::write(&orphan, "riff").expect("orphan");
        history.sweep(Retention::Forever, now_ms()).expect("sweep");
        assert!(orphan.exists(), "inside the grace");
        history
            .sweep(
                Retention::Forever,
                now_ms() + 2 * retention::ORPHAN_GRACE_MS,
            )
            .expect("sweep");
        assert!(!orphan.exists());
    }
}
