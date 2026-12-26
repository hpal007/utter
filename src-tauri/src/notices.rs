//! The notice ledger, kept beside the settings as `notices.json`: how often and when each overlay
//! notice was last shown, so a repeated notice can be held back for a quiet period.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use utter_core::app::notice_ledger::{Familiarity, Ledger, Notice, Record};

/// Seconds after a cleanup notice during which the next is not shown.
pub const CLEANUP_QUIET_PERIOD: f64 = 300.0;

/// The file's shape: two maps keyed by the notice's name.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Stored {
    times_shown: BTreeMap<String, u32>,
    last_shown: BTreeMap<String, f64>,
}

struct Store {
    path: PathBuf,
    ledger: Ledger,
}

static STORE: OnceLock<Mutex<Store>> = OnceLock::new();

/// Reads `notices.json` in `dir`; a missing or unreadable file starts afresh.
pub fn init(dir: &Path) {
    let path = dir.join("notices.json");
    let stored: Stored = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let records = stored
        .times_shown
        .iter()
        .map(|(name, times)| {
            let record = Record {
                times_shown: *times,
                last_shown: stored.last_shown.get(name).copied(),
            };
            (name.clone(), record)
        })
        .collect();
    let _ = STORE.set(Mutex::new(Store {
        path,
        ledger: Ledger { records },
    }));
}

/// The notice's familiarity if it may show now, recording the showing; `None` if it may not.
pub fn claim(notice: Notice, quiet_period: f64) -> Option<Familiarity> {
    let Some(store) = STORE.get() else {
        return Some(Familiarity::First);
    };
    let mut store = store
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let now = crate::history::now_ms() as f64 / 1000.0;
    let familiarity = store.ledger.claim(notice, quiet_period, now)?;
    let stored = Stored {
        times_shown: store
            .ledger
            .records
            .iter()
            .map(|(name, record)| (name.clone(), record.times_shown))
            .collect(),
        last_shown: store
            .ledger
            .records
            .iter()
            .filter_map(|(name, record)| record.last_shown.map(|at| (name.clone(), at)))
            .collect(),
    };
    match serde_json::to_string_pretty(&stored) {
        Ok(text) => {
            // Through a temporary file, so a crash mid-write never leaves half a ledger.
            let temporary = store.path.with_extension("json.tmp");
            let saved = std::fs::write(&temporary, text)
                .and_then(|()| std::fs::rename(&temporary, &store.path));
            if let Err(error) = saved {
                tracing::warn!(%error, "notice ledger not saved");
            }
        }
        Err(error) => tracing::warn!(%error, "notice ledger not written"),
    }
    Some(familiarity)
}
