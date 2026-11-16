//! What `edit` and `write` change: new content computed from the file as it
//! is now and checked against what this session last read, then saved
//! through a temporary file in the same directory renamed into place.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};

use super::FileTools;
use crate::record::{AfterImage, ContentHash, EditClass, PathRef, Preimage};
use crate::tools::{
    MAX_EDIT_BYTES, WriteCall, WriteFailure, apply_edit, changed_since_read, describe, not_read,
    too_large_to_edit,
};
use crate::workspace::Location;

/// What an edit's result adds when the file had changed since its last read.
const CHANGED: &str = " The file had other changes since it was last read; the edit applied because old_string still matched once.";

/// A computed change to one file, ready to save.
#[derive(Clone, Debug)]
pub struct Change {
    location: Location,
    recorded: String,
    before: Option<Vec<u8>>,
    after: Vec<u8>,
    changed_since_read: bool,
    display: String,
}

impl Change {
    /// The path the change writes, relative to the workspace, as results
    /// show it; records use [`Change::recorded`].
    #[must_use]
    pub fn path(&self) -> &str {
        self.location.shown()
    }

    /// The path the change writes, as the records name it.
    #[must_use]
    pub fn recorded(&self) -> &str {
        &self.recorded
    }

    /// Where the change writes.
    #[must_use]
    pub const fn location(&self) -> &Location {
        &self.location
    }

    /// The file's content before the change; `None` for a new file.
    #[must_use]
    pub fn before(&self) -> Option<&[u8]> {
        self.before.as_deref()
    }

    /// What the file holds before the change, as its intent records it.
    #[must_use]
    pub fn preimage(&self) -> Option<Preimage> {
        self.before.as_deref().map(|before| Preimage {
            path: self.recorded.clone(),
            hash: ContentHash::of(before),
            mode: None,
        })
    }

    /// What the file holds after the change.
    #[must_use]
    pub fn after(&self) -> AfterImage {
        AfterImage {
            hash: ContentHash::of(&self.after),
            mode: None,
        }
    }

    /// The paths the change creates.
    #[must_use]
    pub fn observed_absent(&self) -> Vec<PathRef> {
        match self.before {
            Some(_) => Vec::new(),
            None => vec![self.recorded.clone()],
        }
    }

    /// The header and diff shown before the change is saved.
    #[must_use]
    pub fn display(&self) -> &str {
        &self.display
    }
}

impl FileTools {
    /// Computes `call`'s change to the file at `location`. An edit needs a
    /// read of the file in this session, and still applies after other
    /// changes when its old text matches exactly once. Replacing a whole file
    /// needs a read of its current content.
    ///
    /// # Errors
    ///
    /// Returns a classified [`WriteFailure`] when the change cannot apply.
    pub fn prepare(&self, call: &WriteCall, location: &Location) -> Result<Change, WriteFailure> {
        let path = location.shown();
        let before = match fs::metadata(location.path()) {
            Ok(metadata) if metadata.is_dir() => {
                return Err(WriteFailure::Refused(format!("{path} is a directory.")));
            }
            Ok(metadata) if !metadata.is_file() => {
                return Err(WriteFailure::Refused(format!(
                    "{path} is not a regular file."
                )));
            }
            Ok(metadata) if metadata.len() > MAX_EDIT_BYTES => return Err(too_large_to_edit()),
            Ok(_) => Some(fs::read(location.path())?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let seen = self.seen().files.get(location.path()).cloned();
        let changed = match (&seen, &before) {
            (Some(seen), Some(before)) => *seen != ContentHash::of(before),
            _ => false,
        };
        let after = match (call, &before) {
            (WriteCall::Edit(_), None) => {
                return Err(WriteFailure::Refused(format!(
                    "{path} does not exist; use write to create it."
                )));
            }
            (_, Some(_)) if seen.is_none() => return Err(not_read(path)),
            (WriteCall::Edit(args), Some(before)) => match apply_edit(args, before) {
                Err(WriteFailure::Edit {
                    class: EditClass::NoMatch | EditClass::Ambiguous,
                    ..
                }) if changed => return Err(changed_since_read(path)),
                result => result?,
            },
            (WriteCall::Write(_), Some(_)) if changed => return Err(changed_since_read(path)),
            (WriteCall::Write(args), _) => args.content().as_bytes().to_vec(),
        };
        let display = describe(call, before.as_deref(), &after).display;
        Ok(Change {
            location: location.clone(),
            recorded: self.workspace.recorded(location),
            before,
            after,
            changed_since_read: changed,
            display,
        })
    }

    /// Saves `change`, keeping an existing file's permissions, and returns
    /// the result the model receives.
    ///
    /// # Errors
    ///
    /// Returns the error of a directory, temporary file or rename that failed;
    /// the file is then unchanged.
    pub fn save(&self, change: &Change) -> io::Result<String> {
        let target = change.location.path();
        save(target, &change.after)?;
        self.seen()
            .files
            .insert(target.to_owned(), ContentHash::of(&change.after));
        let size = match change.after.len() {
            1 => "1 byte".to_owned(),
            bytes => format!("{bytes} bytes"),
        };
        let path = change.path();
        Ok(match (&change.before, change.changed_since_read) {
            (None, _) => format!("Created {path} ({size})."),
            (Some(_), false) => format!("Wrote {path} ({size})."),
            (Some(_), true) => format!("Wrote {path} ({size}).{CHANGED}"),
        })
    }
}

/// Writes `bytes` to a fresh file beside `target` and renames it into place,
/// creating missing directories first.
fn save(target: &Path, bytes: &[u8]) -> io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    };
    fs::create_dir_all(dir)?;
    let permissions = match fs::metadata(target) {
        Ok(metadata) => Some(metadata.permissions()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
    let temporary = dir.join(format!(
        ".{}.oclank-{}-{unique}",
        name.to_string_lossy(),
        process::id()
    ));
    let written =
        write_new(&temporary, bytes, permissions).and_then(|()| fs::rename(&temporary, target));
    if written.is_err() {
        // A leftover temporary file is harmless but untidy; its removal
        // failing too changes nothing the caller can act on.
        fs::remove_file(&temporary).ok();
    }
    written
}

/// Creates `path`, which must not exist, holding `bytes` with `permissions`.
fn write_new(path: &Path, bytes: &[u8], permissions: Option<fs::Permissions>) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes)?;
    match permissions {
        Some(permissions) => file.set_permissions(permissions),
        None => Ok(()),
    }
}
