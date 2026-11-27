//! The phones you paired, in `phones.toml` in the configuration folder:
//! each one's name, public key and when it was paired, changed under the
//! configuration's lock.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use openclank_noise::PublicKey;
use serde::{Deserialize, Serialize};

use crate::config::{self, ConfigError};
use crate::filesystem;

/// The file, in the configuration folder.
const FILE: &str = "phones.toml";

/// A paired phone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Phone {
    /// What the phone called itself, which `forget` takes.
    pub(crate) name: String,
    /// Its public key, in base64.
    key: String,
    /// When it was paired, in RFC 3339.
    pub(crate) paired: String,
}

impl Phone {
    /// The phone named `name` with `key`, paired now.
    pub(crate) fn new(name: &str, key: &PublicKey) -> Self {
        Self {
            name: name.to_owned(),
            key: STANDARD_NO_PAD.encode(key),
            paired: openclank_core::record::timestamp(SystemTime::now()),
        }
    }

    /// Its public key, unless the file holds one that isn't.
    pub(crate) fn key(&self) -> Option<PublicKey> {
        STANDARD_NO_PAD.decode(&self.key).ok()?.try_into().ok()
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Listed {
    #[serde(default)]
    phones: Vec<Phone>,
}

/// Which phones `forget` forgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Forget<'a> {
    Named(&'a str),
    All,
}

/// Why the phones can't be read or changed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PhonesError {
    #[error("{}: {source}", .path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{}: {source}", .path.display())]
    Unreadable {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("{}: {source}", .path.display())]
    Unwritable {
        path: PathBuf,
        source: toml::ser::Error,
    },
    #[error("{}: {source}; putting the file back failed too: {restore}", .path.display())]
    Unrestored {
        path: PathBuf,
        source: io::Error,
        restore: io::Error,
    },
    #[error(transparent)]
    Config(#[from] ConfigError),
}

/// The phones paired with this computer, in `dir`.
///
/// # Errors
///
/// Returns [`PhonesError`] when the file can't be read.
pub(crate) fn read(dir: &Path) -> Result<Vec<Phone>, PhonesError> {
    let path = dir.join(FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(PhonesError::Io { path, source }),
    };
    toml::from_str::<Listed>(&text)
        .map(|listed| listed.phones)
        .map_err(|source| PhonesError::Unreadable { path, source })
}

/// Adds `phone` in `dir`, in place of one paired before with its key.
///
/// # Errors
///
/// Returns [`PhonesError`] when the file can't be read or written.
pub(crate) fn add(dir: &Path, phone: Phone) -> Result<(), PhonesError> {
    change(dir, |phones| {
        phones.retain(|paired| paired.key != phone.key);
        phones.push(phone);
    })
    .map(drop)
}

/// Forgets the phones `which` names in `dir`, and says which went.
///
/// # Errors
///
/// Returns [`PhonesError`] when the file can't be read or written.
pub(crate) fn forget(dir: &Path, which: Forget<'_>) -> Result<Vec<Phone>, PhonesError> {
    change(dir, |phones| {
        let (gone, kept) = phones
            .drain(..)
            .partition(|phone| which == Forget::All || Forget::Named(&phone.name) == which);
        *phones = kept;
        gone
    })
}

/// Applies `apply` to the phones in `dir` under the configuration's lock,
/// and writes them back whole. A write that fails puts back the file that
/// was there, so a phone whose saving failed is never left paired.
fn change<T>(dir: &Path, apply: impl FnOnce(&mut Vec<Phone>) -> T) -> Result<T, PhonesError> {
    let _lock = config::lock(dir)?;
    let path = dir.join(FILE);
    let before = match fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(source) => return Err(PhonesError::Io { path, source }),
    };
    let mut phones = read(dir)?;
    let applied = apply(&mut phones);
    let text = toml::to_string(&Listed { phones }).map_err(|source| PhonesError::Unwritable {
        path: path.clone(),
        source,
    })?;
    if let Err(source) = replace(dir, &path, &text) {
        // The write may have replaced the file before it failed.
        let restored = match &before {
            Some(text) => replace(dir, &path, text),
            None => fs::remove_file(&path).or_else(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    Ok(())
                } else {
                    Err(error)
                }
            }),
        };
        return Err(match restored {
            Ok(()) => PhonesError::Io { path, source },
            Err(restore) => PhonesError::Unrestored {
                path,
                source,
                restore,
            },
        });
    }
    Ok(applied)
}

/// Replaces the file at `path`, in `dir`, with `text`, whole.
fn replace(dir: &Path, path: &Path, text: &str) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    filesystem::replace_whole(path, text.as_bytes(), |staged| {
        OpenOptions::new().write(true).create_new(true).open(staged)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Scratch;

    #[test]
    fn a_save_that_fails_after_the_new_file_is_in_place_leaves_the_phones_as_they_were() {
        let dir = Scratch::created("phones-unsynced");
        let kept = openclank_noise::KeyPair::generate().unwrap();
        add(&dir, Phone::new("iPad", kept.public())).unwrap();
        let before = fs::read_to_string(dir.join(FILE)).unwrap();
        let unkept = openclank_noise::KeyPair::generate().unwrap();
        // The directory's sync after the rename fails.
        filesystem::faults::fail_sync_after(0);
        let failed = add(&dir, Phone::new("Pixel 9", unkept.public()));
        assert!(matches!(failed, Err(PhonesError::Io { .. })), "{failed:?}");
        assert_eq!(fs::read_to_string(dir.join(FILE)).unwrap(), before);
        let first = Scratch::created("phones-unsynced-first");
        filesystem::faults::fail_sync_after(0);
        assert!(add(&first, Phone::new("Pixel 9", unkept.public())).is_err());
        assert!(
            !first.join(FILE).exists(),
            "no file is left for the first phone"
        );
    }
}
