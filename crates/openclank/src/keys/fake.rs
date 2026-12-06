//! A keychain double for tests, which never touch the real one.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{Keychain, KeychainError};

/// A keychain in memory, or one that cannot be reached.
#[derive(Default)]
pub(crate) struct FakeKeychain {
    keys: Mutex<BTreeMap<String, String>>,
    broken: bool,
    /// Reached, but refuses every read and write, as a locked one does.
    locked: AtomicBool,
    /// Writes are accepted and not kept.
    discards: bool,
    /// What the next write stores in place of the key it was given.
    tamper: Mutex<Option<String>>,
    /// The next write stores its key and then reports a failure.
    fail_after_write: AtomicBool,
    /// While its sender lives, a read waits, as one waiting for the
    /// keychain to be unlocked does.
    waits: Mutex<Option<Receiver<()>>>,
}

impl FakeKeychain {
    pub(crate) fn with(account: &str, key: &str) -> Self {
        let keychain = Self::default();
        keychain.keys().insert(account.to_owned(), key.to_owned());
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
        *lock(&keychain.tamper) = Some(other.to_owned());
        keychain
    }

    /// The key filed under `account`.
    pub(crate) fn held(&self, account: &str) -> Option<String> {
        self.keys().get(account).cloned()
    }

    /// A keychain holding `previous` for `account`, whose next write takes
    /// effect and then fails.
    pub(crate) fn failing_after_write(account: &str, previous: Option<&str>) -> Self {
        let keychain =
            previous.map_or_else(Self::default, |previous| Self::with(account, previous));
        keychain.fail_after_write.store(true, Ordering::Relaxed);
        keychain
    }

    /// A keychain that is there but refuses to be read or written.
    pub(crate) fn locked() -> Self {
        let keychain = Self::default();
        keychain.set_locked(true);
        keychain
    }

    /// Locks the keychain, or unlocks it.
    pub(crate) fn set_locked(&self, locked: bool) {
        self.locked.store(locked, Ordering::Relaxed);
    }

    /// A keychain whose reads wait until the sender it comes with is
    /// dropped.
    pub(crate) fn waiting() -> (Self, Sender<()>) {
        let (release, waits) = mpsc::channel();
        let keychain = Self {
            waits: Mutex::new(Some(waits)),
            ..Self::default()
        };
        (keychain, release)
    }

    /// A keychain that cannot be reached.
    pub(crate) fn unreachable() -> Self {
        Self {
            broken: true,
            ..Self::default()
        }
    }

    fn keys(&self) -> MutexGuard<'_, BTreeMap<String, String>> {
        lock(&self.keys)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Keychain for FakeKeychain {
    fn read(&self, account: &str) -> Result<Option<String>, KeychainError> {
        if let Some(waits) = lock(&self.waits).as_ref() {
            // Nothing is ever sent: it returns once the sender is dropped.
            let _ = waits.recv();
        }
        if self.broken {
            return Err(KeychainError::Unavailable("no session bus".to_owned()));
        }
        if self.locked.load(Ordering::Relaxed) {
            return Err(KeychainError::Failed("the keychain is locked".to_owned()));
        }
        if self.discards {
            return Ok(None);
        }
        Ok(self.keys().get(account).cloned())
    }

    fn write(&self, account: &str, key: &str) -> Result<(), KeychainError> {
        if self.broken {
            return Err(KeychainError::Unavailable("no session bus".to_owned()));
        }
        if self.locked.load(Ordering::Relaxed) {
            return Err(KeychainError::Failed("the keychain is locked".to_owned()));
        }
        if !self.discards {
            let kept = lock(&self.tamper).take().unwrap_or_else(|| key.to_owned());
            self.keys().insert(account.to_owned(), kept);
        }
        if self.fail_after_write.swap(false, Ordering::Relaxed) {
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
        if self.locked.load(Ordering::Relaxed) {
            return Err(KeychainError::Failed("the keychain is locked".to_owned()));
        }
        self.keys().remove(account);
        Ok(())
    }
}
