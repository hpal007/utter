//! API keys in the OS's own store: the macOS Keychain, the Windows Credential Manager.
//! One key per provider address; a key never leaves this module except into a request header.

/// The service name the keys are filed under.
const SERVICE: &str = "com.harishchandrapal.utterx";

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("the key store could not be used: {0}")]
    Store(String),
}

fn entry(account: &str) -> Result<keyring::Entry, SecretError> {
    keyring::Entry::new(SERVICE, account).map_err(|e| SecretError::Store(e.to_string()))
}

/// Saves `key` for `account` (a provider's address), replacing any key there.
pub fn save(account: &str, key: &str) -> Result<(), SecretError> {
    entry(account)?
        .set_password(key)
        .map_err(|e| SecretError::Store(e.to_string()))
}

/// The key saved for `account`; `None` when there is none.
pub fn load(account: &str) -> Result<Option<String>, SecretError> {
    match entry(account)?.get_password() {
        Ok(key) => Ok(Some(key)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(SecretError::Store(e.to_string())),
    }
}

/// Deletes the key saved for `account`; nothing to delete is not an error.
pub fn delete(account: &str) -> Result<(), SecretError> {
    match entry(account)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(SecretError::Store(e.to_string())),
    }
}

/// The most bytes kept in one entry by [`save_long`]: under Windows Credential Manager's
/// 2,560-byte limit for a secret (`CRED_MAX_CREDENTIAL_BLOB_SIZE`). A Microsoft refresh token's
/// length is not documented and passes the 1,280 characters a password (kept as UTF-16) holds.
const PART_BYTES: usize = 2_000;

/// Where a long secret's entries are kept: the OS's store, or a test's.
trait Entries {
    /// `account` itself, kept as a password (UTF-16 on Windows).
    fn save(&self, account: &str, text: &str) -> Result<(), SecretError>;
    fn load(&self, account: &str) -> Result<Option<String>, SecretError>;
    /// A part, kept as bytes.
    fn set(&self, account: &str, secret: &[u8]) -> Result<(), SecretError>;
    fn get(&self, account: &str) -> Result<Option<Vec<u8>>, SecretError>;
    fn delete(&self, account: &str) -> Result<(), SecretError>;
}

struct Os;

impl Entries for Os {
    fn save(&self, account: &str, text: &str) -> Result<(), SecretError> {
        save(account, text)
    }

    fn load(&self, account: &str) -> Result<Option<String>, SecretError> {
        load(account)
    }

    fn set(&self, account: &str, secret: &[u8]) -> Result<(), SecretError> {
        entry(account)?
            .set_secret(secret)
            .map_err(|e| SecretError::Store(e.to_string()))
    }

    fn get(&self, account: &str) -> Result<Option<Vec<u8>>, SecretError> {
        match entry(account)?.get_secret() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(SecretError::Store(e.to_string())),
        }
    }

    fn delete(&self, account: &str) -> Result<(), SecretError> {
        delete(account)
    }
}

/// Which entries hold a long secret: `account` holds this as text, "3" or "3b", and the parts are
/// `account#0`… or `account#b0`…. A new secret goes in the set the old one is not in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Parts {
    count: usize,
    second_set: bool,
}

impl Parts {
    fn parse(text: &str) -> Option<Self> {
        let count = text.strip_suffix('b');
        Some(Self {
            count: count.unwrap_or(text).parse().ok()?,
            second_set: count.is_some(),
        })
    }

    fn text(self) -> String {
        format!("{}{}", self.count, if self.second_set { "b" } else { "" })
    }

    fn accounts(self, account: &str) -> impl Iterator<Item = String> {
        let set = if self.second_set { "b" } else { "" };
        (0..self.count).map(move |index| format!("{account}#{set}{index}"))
    }

    fn delete(self, entries: &impl Entries, account: &str) -> Result<(), SecretError> {
        self.accounts(account)
            .try_for_each(|part| entries.delete(&part))
    }
}

/// Saves `text` (a sign-in's refresh token) for `account`, in as many entries as its length
/// needs. The one kept before is deleted only once the new one is saved whole, so a failed save
/// leaves it.
pub fn save_long(account: &str, text: &str) -> Result<(), SecretError> {
    save_parts(&Os, account, text)
}

fn save_parts(entries: &impl Entries, account: &str, text: &str) -> Result<(), SecretError> {
    // One that does not say where its parts are is replaced.
    let old = entries.load(account)?.and_then(|text| Parts::parse(&text));
    let parts = split(text, PART_BYTES);
    let new = Parts {
        count: parts.len(),
        second_set: old.is_some_and(|old| !old.second_set),
    };
    new.accounts(account)
        .zip(&parts)
        .try_for_each(|(name, part)| entries.set(&name, part.as_bytes()))
        .and_then(|()| entries.save(account, &new.text()))
        .inspect_err(|_| {
            let _ = new.delete(entries, account);
        })?;
    if let Some(old) = old
        && let Err(error) = old.delete(entries, account)
    {
        tracing::warn!(%error, "a replaced secret was not deleted");
    }
    Ok(())
}

/// The text [`save_long`] kept for `account`; `None` when there is none or a part is missing.
pub fn load_long(account: &str) -> Result<Option<String>, SecretError> {
    load_parts(&Os, account)
}

fn load_parts(entries: &impl Entries, account: &str) -> Result<Option<String>, SecretError> {
    let Some(named) = entries.load(account)? else {
        return Ok(None);
    };
    let parts = Parts::parse(&named)
        .ok_or_else(|| SecretError::Store(format!("{account} does not say how many parts")))?;
    let mut text = Vec::new();
    for part in parts.accounts(account) {
        match entries.get(&part)? {
            Some(bytes) => text.extend(bytes),
            None => return Ok(None),
        }
    }
    String::from_utf8(text)
        .map(Some)
        .map_err(|e| SecretError::Store(e.to_string()))
}

/// Deletes what [`save_long`] kept for `account`; nothing to delete is not an error.
pub fn delete_long(account: &str) -> Result<(), SecretError> {
    if let Some(parts) = load(account)?.and_then(|text| Parts::parse(&text)) {
        parts.delete(&Os, account)?;
    }
    delete(account)
}

/// `text` cut into pieces of at most `max` bytes, never inside a character.
fn split(text: &str, max: usize) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let mut end = rest.len().min(max);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        let (part, after) = rest.split_at(end);
        parts.push(part);
        rest = after;
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::{Entries, SecretError, load_parts, save_parts, split};
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    /// Entries in memory; `room` is how many more may be written before one is refused.
    struct Memory {
        entries: RefCell<BTreeMap<String, Vec<u8>>>,
        room: Cell<usize>,
    }

    impl Entries for Memory {
        fn save(&self, account: &str, text: &str) -> Result<(), SecretError> {
            self.set(account, text.as_bytes())
        }
        fn load(&self, account: &str) -> Result<Option<String>, SecretError> {
            Ok(self
                .get(account)?
                .map(|text| String::from_utf8(text).expect("text")))
        }
        fn set(&self, account: &str, secret: &[u8]) -> Result<(), SecretError> {
            let Some(room) = self.room.get().checked_sub(1) else {
                return Err(SecretError::Store("full".into()));
            };
            self.room.set(room);
            self.entries
                .borrow_mut()
                .insert(account.into(), secret.into());
            Ok(())
        }
        fn get(&self, account: &str) -> Result<Option<Vec<u8>>, SecretError> {
            Ok(self.entries.borrow().get(account).cloned())
        }
        fn delete(&self, account: &str) -> Result<(), SecretError> {
            self.entries.borrow_mut().remove(account);
            Ok(())
        }
    }

    /// Whichever write fails, the sign-in kept before is still whole; once one is saved, nothing
    /// of the old is left.
    #[test]
    fn a_sign_in_that_could_not_be_saved_leaves_the_old_one() {
        // As kept before there were two sets.
        let old = "a".repeat(4_500);
        let memory = Memory {
            entries: RefCell::default(),
            room: Cell::new(usize::MAX),
        };
        for (index, part) in split(&old, 2_000).iter().enumerate() {
            memory
                .set(&format!("it#{index}"), part.as_bytes())
                .expect("part");
        }
        memory.save("it", "3").expect("count");
        let kept = memory.entries.borrow().clone();

        let new = "b".repeat(2_500);
        for room in 0..3 {
            memory.room.set(room);
            assert!(save_parts(&memory, "it", &new).is_err());
            assert_eq!(load_parts(&memory, "it").expect("read"), Some(old.clone()));
            assert_eq!(*memory.entries.borrow(), kept);
        }
        memory.room.set(usize::MAX);
        for text in [&new, &old, &new] {
            save_parts(&memory, "it", text).expect("saved");
            assert_eq!(
                load_parts(&memory, "it").expect("read").as_ref(),
                Some(text)
            );
            assert_eq!(memory.entries.borrow().len(), 1 + split(text, 2_000).len());
        }
    }

    #[test]
    fn a_long_token_is_cut_into_parts_that_join_back() {
        let token = "0.AXoA".repeat(700);
        let parts = split(&token, 2_000);
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|part| part.len() <= 2_000));
        assert_eq!(parts.concat(), token);
        assert_eq!(split("héllo", 2), ["h", "é", "ll", "o"]);
        assert!(split("", 2_000).is_empty());
    }
}
