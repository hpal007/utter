//! The notice that a new version is out: asks GitHub at launch and once a day while
//! `check_for_updates` is on. The tray's menu and Settings show it and open the release's page;
//! nothing is downloaded or installed.

use crate::settings::{Settings, SettingsStore};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};
use utter_common::protocol::NewVersion;
use utter_common::version::VERSION;
use utter_engines::release::{self, Version};

/// How long an answer stands, and how soon a failed ask (no network) is tried again.
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const RETRY: Duration = Duration::from_secs(60 * 60);
/// How often it is looked whether to ask: by the clock on the wall, since a sleeping computer
/// stops a long wait.
const LOOK: Duration = Duration::from_secs(60);

/// The newest version GitHub named, when it is newer than this one.
static NEWER: Mutex<Option<Version>> = Mutex::new(None);

/// Keeps asking on a thread of its own.
pub fn start(settings: Arc<SettingsStore>) {
    let started = std::thread::Builder::new()
        .name("utter-updates".into())
        .spawn(move || {
            let mut asked: Option<(SystemTime, Duration)> = None;
            loop {
                if settings.get().check_for_updates && due(asked, SystemTime::now()) {
                    let stands = match release::latest() {
                        Ok(latest) => {
                            keep(latest);
                            EVERY
                        }
                        Err(error) => {
                            tracing::info!(%error, "not known whether a new version is out");
                            RETRY
                        }
                    };
                    asked = Some((SystemTime::now(), stands));
                }
                std::thread::sleep(LOOK);
            }
        });
    if let Err(error) = started {
        tracing::warn!(%error, "new versions are not looked for");
    }
}

/// Whether to ask at `now`, by when it was last asked and how long that stands. A clock set back
/// asks again.
fn due(asked: Option<(SystemTime, Duration)>, now: SystemTime) -> bool {
    asked.is_none_or(|(at, stands)| now.duration_since(at).map_or(true, |since| since >= stands))
}

/// `latest` when it is newer than `current`.
fn newer(latest: Option<Version>, current: &str) -> Option<Version> {
    let current = Version::parse(current)?;
    latest.filter(|latest| *latest > current)
}

fn keep(latest: Option<Version>) {
    let found = newer(latest, VERSION);
    let before = std::mem::replace(
        &mut *NEWER.lock().unwrap_or_else(PoisonError::into_inner),
        found,
    );
    if before != found {
        if let Some(version) = found {
            tracing::info!(%version, "a new version is out");
        }
        crate::tray::nudge();
    }
}

/// The newer version that is out, while `settings` have it looked for.
fn found(settings: &Settings) -> Option<Version> {
    settings
        .check_for_updates
        .then(|| *NEWER.lock().unwrap_or_else(PoisonError::into_inner))
        .flatten()
}

/// The newer version's number, for the tray's menu.
pub fn available(settings: &Settings) -> Option<String> {
    found(settings).map(|version| version.to_string())
}

/// This version and the newer one, for Settings.
pub fn status(settings: &Settings) -> NewVersion {
    NewVersion {
        version: VERSION.to_owned(),
        available: available(settings),
    }
}

/// Opens the newer version's page in the browser.
pub fn open(settings: &Settings) -> Result<(), String> {
    let version = found(settings).ok_or("No new version is known of.")?;
    utter_platform::browser::open(&version.page())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_later_version_is_new() {
        let latest = Version::parse("0.2.9");
        assert_eq!(newer(latest, "0.2.8"), latest);
        assert_eq!(newer(latest, "0.2.9"), None);
        assert_eq!(newer(latest, "0.2.10"), None);
        assert_eq!(newer(None, "0.2.8"), None);
    }

    #[test]
    fn it_asks_at_launch_then_once_the_answer_is_old() {
        let at = SystemTime::UNIX_EPOCH + EVERY;
        assert!(due(None, at));
        assert!(!due(Some((at, EVERY)), at + EVERY / 2));
        assert!(due(Some((at, EVERY)), at + EVERY));
        assert!(due(Some((at, RETRY)), at + RETRY));
        assert!(due(Some((at, EVERY)), at - RETRY));
    }

    #[test]
    fn nothing_is_shown_while_the_check_is_off() {
        let off = Settings {
            check_for_updates: false,
            ..Settings::default()
        };
        assert_eq!(status(&off).available, None);
        assert!(open(&off).is_err());
    }
}
