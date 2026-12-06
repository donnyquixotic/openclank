//! A keychain double for tests, which never touch the real one.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use super::{Keychain, KeychainError};

/// A keychain in memory, or one that cannot be reached.
#[derive(Default)]
pub(crate) struct FakeKeychain {
    keys: RefCell<BTreeMap<String, String>>,
    broken: bool,
    /// Reached, but refuses every read and write, as a locked one does.
    locked: bool,
    /// Writes are accepted and not kept.
    discards: bool,
    /// What the next write stores in place of the key it was given.
    tamper: RefCell<Option<String>>,
    /// The next write stores its key and then reports a failure.
    fail_after_write: Cell<bool>,
    /// The account it refuses to read, as a locked one does.
    refused: Option<String>,
    /// How many reads it has been asked for.
    reads: Cell<usize>,
}

impl FakeKeychain {
    pub(crate) fn with(account: &str, key: &str) -> Self {
        let keychain = Self::default();
        keychain
            .keys
            .borrow_mut()
            .insert(account.to_owned(), key.to_owned());
        keychain
    }

    /// A keychain that accepts a key and then does not have it.
    pub(crate) fn forgetful() -> Self {
        Self {
            discards: true,
            ..Self::default()
        }
    }

    /// A keychain holding `previous` for `account`, whose next write keeps
    /// `other` in place of the key it is given, and whose later writes are
    /// kept as given.
    pub(crate) fn tampering(account: &str, previous: Option<&str>, other: &str) -> Self {
        let keychain =
            previous.map_or_else(Self::default, |previous| Self::with(account, previous));
        keychain.tamper.replace(Some(other.to_owned()));
        keychain
    }

    /// The key filed under `account`.
    pub(crate) fn held(&self, account: &str) -> Option<String> {
        self.keys.borrow().get(account).cloned()
    }

    /// A keychain holding `previous` for `account`, whose next write takes
    /// effect and then fails.
    pub(crate) fn failing_after_write(account: &str, previous: Option<&str>) -> Self {
        let keychain =
            previous.map_or_else(Self::default, |previous| Self::with(account, previous));
        keychain.fail_after_write.set(true);
        keychain
    }

    /// A keychain that is there but refuses to be read or written.
    pub(crate) fn locked() -> Self {
        Self {
            locked: true,
            ..Self::default()
        }
    }

    /// This keychain, refusing to read `account`.
    pub(crate) fn refusing(self, account: &str) -> Self {
        Self {
            refused: Some(account.to_owned()),
            ..self
        }
    }

    /// How many reads it has been asked for.
    pub(crate) fn reads(&self) -> usize {
        self.reads.get()
    }

    /// A keychain that cannot be reached.
    pub(crate) fn unreachable() -> Self {
        Self {
            broken: true,
            ..Self::default()
        }
    }
}

impl Keychain for FakeKeychain {
    fn read(&self, account: &str) -> Result<Option<String>, KeychainError> {
        self.reads.set(self.reads.get() + 1);
        if self.broken {
            return Err(KeychainError::Unavailable("no session bus".to_owned()));
        }
        if self.locked || self.refused.as_deref() == Some(account) {
            return Err(KeychainError::Failed("the keychain is locked".to_owned()));
        }
        if self.discards {
            return Ok(None);
        }
        Ok(self.keys.borrow().get(account).cloned())
    }

    fn write(&self, account: &str, key: &str) -> Result<(), KeychainError> {
        if self.broken {
            return Err(KeychainError::Unavailable("no session bus".to_owned()));
        }
        if self.locked {
            return Err(KeychainError::Failed("the keychain is locked".to_owned()));
        }
        if !self.discards {
            let kept = self.tamper.take().unwrap_or_else(|| key.to_owned());
            self.keys.borrow_mut().insert(account.to_owned(), kept);
        }
        if self.fail_after_write.replace(false) {
            return Err(KeychainError::Failed(
                "the write did not report back".to_owned(),
            ));
        }
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<(), KeychainError> {
        if self.broken {
            return Err(KeychainError::Unavailable("no session bus".to_owned()));
        }
        self.keys.borrow_mut().remove(account);
        Ok(())
    }
}
