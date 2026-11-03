//! A keychain double for tests, which never touch the real one.

use std::cell::RefCell;
use std::collections::BTreeMap;

use super::{Keychain, KeychainError};

/// A keychain in memory, or one that cannot be reached.
#[derive(Default)]
pub(crate) struct FakeKeychain {
    keys: RefCell<BTreeMap<String, String>>,
    broken: bool,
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
        Ok(self.keys.borrow().get(account).cloned())
    }
}
