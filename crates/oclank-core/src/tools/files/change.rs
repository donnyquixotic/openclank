//! What `edit` and `write` change: new content computed from the file as it
//! is now and checked against what this session last read, then saved
//! through a temporary file in the same directory renamed into place.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};

use super::FileTools;
use crate::hash::ContentHash;
use crate::permissions::Exclusions;
use crate::record::EditClass;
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
    before: Option<Vec<u8>>,
    after: Vec<u8>,
    changed_since_read: bool,
    display: String,
}

impl Change {
    /// The path the change writes, relative to the workspace, as results
    /// show it.
    #[must_use]
    pub fn path(&self) -> &str {
        self.location.shown()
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

    /// What the file holds after the change.
    #[must_use]
    pub fn after(&self) -> &[u8] {
        &self.after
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
        let display = describe(call, before.as_deref(), &after);
        Ok(Change {
            location: location.clone(),
            before,
            after,
            changed_since_read: changed,
            display,
        })
    }

    /// Saves `change`, keeping an existing file's permissions, and returns
    /// the result the model receives, preceded by any nested `AGENTS.md`
    /// above the file, not named by `exclusions`, that the conversation does
    /// not have yet.
    ///
    /// # Errors
    ///
    /// Returns the error of a directory, temporary file or rename that failed;
    /// the file is then unchanged.
    pub fn save(&self, change: &Change, exclusions: &Exclusions) -> io::Result<String> {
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
        let result = match (&change.before, change.changed_since_read) {
            (None, _) => format!("Created {path} ({size})."),
            (Some(_), false) => format!("Wrote {path} ({size})."),
            (Some(_), true) => format!("Wrote {path} ({size}).{CHANGED}"),
        };
        Ok(self.with_nested_guidance(&change.location, exclusions, result))
    }
}

impl FileTools {
    /// Writes `bytes` to `path` with `permissions` as a saved change is
    /// written, for `/undo` and for putting back a failed apply; `None`
    /// keeps the file's own. What the session has read stays as it was, so
    /// the model reads the file again before it edits it.
    ///
    /// # Errors
    ///
    /// As [`FileTools::save`].
    pub fn restore(
        path: &Path,
        bytes: &[u8],
        permissions: Option<fs::Permissions>,
    ) -> io::Result<()> {
        save_with(path, bytes, permissions)
    }
}

/// Writes `bytes` to a fresh file beside `target` and renames it into place,
/// creating missing directories first, keeping the target's permissions.
fn save(target: &Path, bytes: &[u8]) -> io::Result<()> {
    save_with(target, bytes, None)
}

/// As [`save`], with `permissions` in place of the target's own.
fn save_with(target: &Path, bytes: &[u8], permissions: Option<fs::Permissions>) -> io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    };
    fs::create_dir_all(dir)?;
    let permissions = match (permissions, fs::metadata(target)) {
        (Some(permissions), _) => Some(permissions),
        (None, Ok(metadata)) => Some(metadata.permissions()),
        (None, Err(error)) if error.kind() == io::ErrorKind::NotFound => None,
        (None, Err(error)) => return Err(error),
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
