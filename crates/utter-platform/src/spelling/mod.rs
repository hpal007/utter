//! Whether a word is in this computer's English dictionary: macOS's spell checker, or Windows's
//! Spell Checking API.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
use macos as os;
#[cfg(windows)]
use windows as os;

/// Other OSes have no spell checker here.
#[cfg(not(any(target_os = "macos", windows)))]
mod os {
    pub(super) fn everyday(_: &[String]) -> Option<Vec<bool>> {
        None
    }
}

/// For each word, whether it is spelt right in English and is not a word the person added to
/// the OS's dictionary; `None` when no English spell checker answered. Blocking, briefly.
pub fn everyday(words: &[String]) -> Option<Vec<bool>> {
    if words.is_empty() {
        return Some(Vec::new());
    }
    os::everyday(words)
}
