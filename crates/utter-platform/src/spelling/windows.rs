//! The Windows Spell Checking API, on one `utter-spell` thread in the multithreaded apartment
//! that keeps an English checker for the app's life.

use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::S_OK;
use windows::Win32::Globalization::{ISpellChecker, ISpellCheckerFactory, SpellCheckerFactory};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::core::HSTRING;

/// The English dictionaries tried, in order.
const LANGUAGES: [&str; 5] = ["en-US", "en-GB", "en-IN", "en-AU", "en-CA"];
/// How long a caller waits for the answer.
const WAIT: Duration = Duration::from_millis(500);

type Job = (Vec<String>, mpsc::Sender<Vec<bool>>);

static JOBS: OnceLock<Option<Mutex<Sender<Job>>>> = OnceLock::new();

/// COM for this thread, released when the thread ends.
struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: pairs the successful `CoInitializeEx` on this thread.
        unsafe { CoUninitialize() };
    }
}

pub(super) fn everyday(words: &[String]) -> Option<Vec<bool>> {
    let jobs = JOBS.get_or_init(start).as_ref()?;
    let (answer, answered) = mpsc::channel();
    jobs.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .send((words.to_vec(), answer))
        .ok()?;
    answered.recv_timeout(WAIT).ok()
}

fn start() -> Option<Mutex<Sender<Job>>> {
    let (sender, receiver) = mpsc::channel::<Job>();
    let (ready, started) = mpsc::channel::<bool>();
    let spawned = thread::Builder::new()
        .name("utter-spell".into())
        .spawn(move || {
            let Some((_apartment, checker)) = open() else {
                let _ = ready.send(false);
                return;
            };
            let _ = ready.send(true);
            while let Ok((words, answer)) = receiver.recv() {
                let _ = answer.send(words.iter().map(|w| spelt_right(&checker, w)).collect());
            }
        });
    if let Err(error) = spawned {
        tracing::error!(%error, "the spell-check thread could not start");
        return None;
    }
    started.recv().unwrap_or(false).then(|| Mutex::new(sender))
}

fn open() -> Option<(Apartment, ISpellChecker)> {
    // SAFETY: first COM call on this new thread.
    if let Err(error) = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok() {
        tracing::error!(%error, "COM did not start on the spell-check thread");
        return None;
    }
    let apartment = Apartment;
    // SAFETY: COM is initialized on this thread; SpellCheckerFactory is the API's class.
    let factory: ISpellCheckerFactory =
        match unsafe { CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER) } {
            Ok(factory) => factory,
            Err(error) => {
                tracing::warn!(%error, "the Windows spell checker is not available");
                return None;
            }
        };
    for language in LANGUAGES {
        let tag = HSTRING::from(language);
        // SAFETY: calls on a live factory with a live string.
        let supported = unsafe { factory.IsSupported(&tag) }.is_ok_and(|b| b.as_bool());
        if !supported {
            continue;
        }
        // SAFETY: as above.
        match unsafe { factory.CreateSpellChecker(&tag) } {
            Ok(checker) => {
                tracing::info!(language, "spell checker ready");
                return Some((apartment, checker));
            }
            Err(error) => tracing::warn!(%error, language, "spell checker not created"),
        }
    }
    tracing::warn!("no English spell checker on this computer");
    None
}

/// Whether `word` has no spelling error.
fn spelt_right(checker: &ISpellChecker, word: &str) -> bool {
    // SAFETY: a call on a live checker with a live string, on its own thread.
    let Ok(errors) = (unsafe { checker.Check(&HSTRING::from(word)) }) else {
        return false;
    };
    let mut error = None;
    // SAFETY: `Next` writes one error or none into `error`.
    let next = unsafe { errors.Next(&mut error) };
    next != S_OK || error.is_none()
}
