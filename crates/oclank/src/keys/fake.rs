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
    /// What a read gives once a write was discarded.
    gives_back: Option<String>,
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

    /// A keychain that accepts a key and then gives `other` for it.
    pub(crate) fn stale(other: &str) -> Self {
        Self {
            discards: true,
            gives_back: Some(other.to_owned()),
            ..Self::default()
        }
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
            return Ok(self.gives_back.clone());
        }
        Ok(self.keys.borrow().get(account).cloned())
    }

    fn write(&self, account: &str, key: &str) -> Result<(), KeychainError> {
        if self.broken {
            return Err(KeychainError::Unavailable("no session bus".to_owned()));
        }
        if !self.discards {
            self.keys
                .borrow_mut()
                .insert(account.to_owned(), key.to_owned());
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
