//! A keychain double for tests, which never touch the real one.

use std::cell::RefCell;
use std::collections::BTreeMap;

use super::{Keychain, KeychainError};

/// A keychain in memory, or one that cannot be reached.
#[derive(Default)]
pub(crate) struct FakeKeychain {
    keys: RefCell<BTreeMap<String, String>>,
    broken: bool,
    /// Writes are accepted and not kept.
    discards: bool,
    /// What the next write stores in place of the key it was given.
    tamper: RefCell<Option<String>>,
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
        if self.broken {
            return Err(KeychainError::Unavailable("no session bus".to_owned()));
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
        if !self.discards {
            let kept = self.tamper.take().unwrap_or_else(|| key.to_owned());
            self.keys.borrow_mut().insert(account.to_owned(), kept);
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
