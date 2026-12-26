//! The app's log: to stderr and to `utter.log` in the app's log folder, which `utter debug log`
//! reads. Lines carry counts and names, never dictated text or a meeting's words.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, fmt};
use utter_common::log::RotatingFile;

/// The file the log goes to, or why there is none.
static FILE: OnceLock<Result<PathBuf, String>> = OnceLock::new();

/// Starts logging for the app with `identifier`: `RUST_LOG` picks the level, `info` without it.
pub fn start(identifier: &str) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let opened = utter_common::paths::log_dir(identifier)
        .ok_or_else(|| "the log folder is unknown on this computer".to_owned())
        .and_then(|dir| RotatingFile::open(&dir).map_err(|e| format!("{}: {e}", dir.display())));
    let (file, kept) = match opened {
        Ok(file) => {
            let path = file.path().to_owned();
            (Some(file), Ok(path))
        }
        Err(why) => (None, Err(why)),
    };
    let to_file = file.map(|file| fmt::layer().with_ansi(false).with_writer(Mutex::new(file)));
    tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer())
        .with(to_file)
        .init();
    if let Err(why) = &kept {
        tracing::warn!(why, "the log is not kept in a file");
    }
    let _ = FILE.set(kept);
    log_panics();
}

/// The log file, or why there is none, for `utter status` and `utter doctor`.
pub fn file() -> Result<PathBuf, String> {
    FILE.get()
        .cloned()
        .unwrap_or_else(|| Err("logging has not started".into()))
}

/// A panic is logged too, after the usual message to stderr, so the file says why the app
/// stopped.
fn log_panics() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default_hook(info);
        let thread = std::thread::current();
        tracing::error!(
            thread = thread.name().unwrap_or("unnamed"),
            at = info.location().map(ToString::to_string),
            why = info.payload_as_str(),
            "panicked"
        );
    }));
}
