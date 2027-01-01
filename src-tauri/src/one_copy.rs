//! One running copy for each user of the computer: a lock on a file in the user's own data folder,
//! held until the app ends. The single-instance plugin's socket on macOS is in `/tmp`, which every
//! user shares, so with two users signed in it cannot tell the second one's copies apart.

use std::fs::{File, TryLockError};
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a copy that is quitting is waited for before this one gives up.
const WAIT: Duration = Duration::from_secs(5);

/// The lock, held as long as this lives.
#[derive(Debug)]
pub struct OnlyCopy(#[allow(dead_code)] File);

/// Takes the lock in `data_dir`, waiting up to [`WAIT`] for a copy that is quitting; `Ok(None)`
/// when another copy keeps running.
pub fn take(data_dir: &Path) -> std::io::Result<Option<OnlyCopy>> {
    take_within(data_dir, WAIT)
}

fn take_within(data_dir: &Path, wait: Duration) -> std::io::Result<Option<OnlyCopy>> {
    std::fs::create_dir_all(data_dir)?;
    let file = File::create(data_dir.join("running.lock"))?;
    let until = Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(OnlyCopy(file))),
            Err(TryLockError::WouldBlock) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_copy_gets_no_lock_until_the_first_ends() {
        let dir = std::env::temp_dir().join(format!("utter-one-copy-{}", std::process::id()));
        let first = take_within(&dir, Duration::ZERO).expect("a lock file");
        assert!(first.is_some());
        let second = || take_within(&dir, Duration::ZERO).expect("a lock file");
        assert!(second().is_none());
        drop(first);
        assert!(second().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
