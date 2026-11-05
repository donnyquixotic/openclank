//! Complete mount-table queries retain one tuple without trusting the input's origin.

use super::mount_path::{MountPathDecoder, MountPathError};
use super::name_profile::MountIdentity;

mod row;
use row::Row;

/// Why a complete table cannot establish the selected mount's unique full-device root.
#[derive(Debug, thiserror::Error)]
pub(crate) enum MountTableError {
    #[error("kernel mount table contains a malformed or truncated field")]
    Malformed,
    #[error("kernel mount table number is out of range")]
    Number,
    #[error("kernel mount table has no selected mount")]
    Missing,
    #[error("kernel mount table has an ambiguous mount identity or device")]
    Ambiguous,
    #[error("selected kernel mount does not expose the complete filesystem root")]
    Subtree,
    #[error("kernel mount table query was invalidated")]
    Invalidated,
    #[error(transparent)]
    Path(#[from] MountPathError),
}

/// Selected full-root tuple; kernel origin and actual mount-point identity remain unproved.
/// The decoded filesystem root is exactly `/` for every successful entry.
#[derive(Eq, PartialEq)]
pub(crate) struct MountEntry {
    pub(crate) mount: MountIdentity,
    pub(crate) parent_id: u64,
    pub(crate) mount_point: Vec<u8>,
}

/// Incrementally checks the entire table, retaining no unselected field bodies.
pub(crate) struct MountTableQuery {
    wanted: MountIdentity,
    row: Row,
    selected: Option<MountEntry>,
    failed: bool,
}

impl MountTableQuery {
    /// Starts a data query for facts obtained independently from the held worktree.
    pub(crate) fn new(wanted: MountIdentity) -> Self {
        Self {
            wanted,
            row: Row::new(),
            selected: None,
            failed: false,
        }
    }

    /// Consumes a complete chunk; any observed error permanently invalidates the query.
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Result<(), MountTableError> {
        if self.failed {
            return Err(MountTableError::Invalidated);
        }
        for byte in chunk {
            if let Err(error) = self.push_byte(*byte) {
                self.failed = true;
                return Err(error);
            }
        }
        Ok(())
    }

    /// Requires complete newline-terminated input and exactly one selected tuple.
    /// Call only after the selecting reader has positively established end of stream.
    pub(crate) fn finish(self) -> Result<MountEntry, MountTableError> {
        if self.failed {
            return Err(MountTableError::Invalidated);
        }
        if self.row.started() {
            return Err(MountTableError::Malformed);
        }
        self.selected.ok_or(MountTableError::Missing)
    }

    fn push_byte(&mut self, byte: u8) -> Result<(), MountTableError> {
        if byte != b' ' && byte != b'\n' {
            return self.row.push(byte);
        }
        self.row
            .end_field(self.wanted, self.selected.is_some(), byte == b'\n')?;
        if byte == b'\n' {
            let row = std::mem::replace(&mut self.row, Row::new());
            if let Some(entry) = row.into_entry(self.wanted)? {
                self.selected = Some(entry);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
