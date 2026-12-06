//! The OS keychain behind a small trait, so that tests never touch the real
//! one: Keychain Services on macOS, the Credential Manager on Windows, and
//! the Secret Service elsewhere.

/// The service every OpenClank entry is filed under; the account is the
/// endpoint's identifier.
const SERVICE: &str = "openclank";

/// The account a probe reads, which no endpoint identifier can be, since an
/// identifier has no `.`.
const PROBE: &str = "openclank.probe";

/// A store of keys by account, shared with the remote's connection, which
/// runs on another thread.
pub(crate) trait Keychain: Send + Sync {
    /// The key filed under `account`, or `None` when there is none.
    ///
    /// # Errors
    ///
    /// Returns [`KeychainError`] when the keychain cannot be reached or
    /// read.
    fn read(&self, account: &str) -> Result<Option<String>, KeychainError>;

    /// Files `key` under `account`, replacing any key there.
    ///
    /// # Errors
    ///
    /// Returns [`KeychainError`] when the keychain cannot be reached or
    /// written.
    fn write(&self, account: &str, key: &str) -> Result<(), KeychainError>;

    /// Removes the key filed under `account`, if there is one.
    ///
    /// # Errors
    ///
    /// Returns [`KeychainError`] when the keychain cannot be reached or
    /// changed.
    fn delete(&self, account: &str) -> Result<(), KeychainError>;

    /// Why the keychain cannot be used here; `None` when it can.
    fn unavailable(&self) -> Option<KeychainError> {
        self.read(PROBE).err()
    }
}

/// Why the keychain failed. No variant carries a key.
#[derive(Debug, thiserror::Error)]
pub(crate) enum KeychainError {
    #[error("no keychain can be reached: {0}")]
    Unavailable(String),
    #[error("the stored key is not text")]
    NotText,
    #[error("the key read back differs from the key written")]
    Lost,
    #[error("{0}")]
    Failed(String),
}

/// The variable that turns the keychain off, for a machine where it cannot
/// answer or should not be asked.
const OFF: &str = "OPENCLANK_NO_KEYCHAIN";

/// The platform's keychain, or none when [`OFF`] is set, to anything.
pub(crate) fn os_keychain() -> Box<dyn Keychain> {
    keychain_unless(std::env::var_os(OFF).is_some())
}

fn keychain_unless(off: bool) -> Box<dyn Keychain> {
    if off {
        Box::new(Off)
    } else {
        Box::new(OsKeychain)
    }
}

/// The keychain when the user turned it off.
struct Off;

impl Keychain for Off {
    fn read(&self, _account: &str) -> Result<Option<String>, KeychainError> {
        Err(KeychainError::Unavailable(format!("{OFF} is set")))
    }

    fn write(&self, account: &str, _key: &str) -> Result<(), KeychainError> {
        self.read(account).map(drop)
    }

    fn delete(&self, account: &str) -> Result<(), KeychainError> {
        self.read(account).map(drop)
    }
}

/// The platform's keychain.
struct OsKeychain;

impl OsKeychain {
    fn entry(account: &str) -> Result<keyring::Entry, KeychainError> {
        keyring::Entry::new(SERVICE, account).map_err(|error| classify(&error))
    }
}

impl Keychain for OsKeychain {
    fn read(&self, account: &str) -> Result<Option<String>, KeychainError> {
        match Self::entry(account)?.get_password() {
            Ok(key) => Ok(Some(key)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(classify(&error)),
        }
    }

    fn write(&self, account: &str, key: &str) -> Result<(), KeychainError> {
        Self::entry(account)?
            .set_password(key)
            .map_err(|error| classify(&error))
    }

    fn delete(&self, account: &str) -> Result<(), KeychainError> {
        match Self::entry(account)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(classify(&error)),
        }
    }
}

/// The keychain's error as ours. Only messages are kept: the variants that
/// hold data hold the stored bytes, which are a key.
fn classify(error: &keyring::Error) -> KeychainError {
    match error {
        keyring::Error::NoDefaultStore => KeychainError::Unavailable(
            keyring::Entry::store_status()
                .as_ref()
                .err()
                .map_or_else(|| error.to_string(), ToString::to_string),
        ),
        keyring::Error::NoStorageAccess(_) => KeychainError::Unavailable(error.to_string()),
        keyring::Error::BadEncoding(_) | keyring::Error::BadDataFormat(..) => {
            KeychainError::NotText
        }
        _ => KeychainError::Failed(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_keychain_turned_off_says_why_and_takes_nothing() {
        let keychain = keychain_unless(true);
        let reason = keychain.unavailable().map(|error| error.to_string());
        assert_eq!(
            reason.as_deref(),
            Some("no keychain can be reached: OPENCLANK_NO_KEYCHAIN is set")
        );
        assert!(keychain.read("gw").is_err());
    }
}
