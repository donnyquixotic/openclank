//! Git-directory representation and continuity are checked without accessing paths.

use serde::{Deserialize, Deserializer, Serialize, de};

use super::{Layout, OpenError, Record, RecordBody};

/// Maximum UTF-8 bytes in each newly bound identity path.
pub const MAX_IDENTITY_PATH_BYTES: usize = 4096;

/// An identity path is empty, over-bound, or contains NUL, CR or LF.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("identity path must have 1 through 4096 UTF-8 bytes and no NUL, CR or LF")]
pub struct IdentityPathError;

/// Recorded Git directories; representation validation does not grant access.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GitDirectories {
    git_dir: String,
    common_dir: String,
}

impl GitDirectories {
    /// Checks path representation without filesystem or credential access.
    ///
    /// # Errors
    ///
    /// Returns [`IdentityPathError`] if either path is empty, exceeds 4 KiB,
    /// or contains NUL, CR or LF.
    pub fn new(git_dir: String, common_dir: String) -> Result<Self, IdentityPathError> {
        validate_path(&git_dir)?;
        validate_path(&common_dir)?;
        Ok(Self {
            git_dir,
            common_dir,
        })
    }

    /// Borrows the worktree's private Git-directory identity.
    #[must_use]
    pub fn git_dir(&self) -> &str {
        &self.git_dir
    }

    /// Borrows the common Git directory shared by linked worktrees.
    #[must_use]
    pub fn common_dir(&self) -> &str {
        &self.common_dir
    }
}

#[derive(Deserialize)]
struct Fields {
    git_dir: String,
    common_dir: String,
}

impl<'de> Deserialize<'de> for GitDirectories {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Fields {
            git_dir,
            common_dir,
        } = super::decode::object(deserializer)?;
        Self::new(git_dir, common_dir).map_err(de::Error::custom)
    }
}

pub(super) fn validate_path(text: &str) -> Result<(), IdentityPathError> {
    if text.is_empty() || text.len() > MAX_IDENTITY_PATH_BYTES || text.contains(['\0', '\r', '\n'])
    {
        Err(IdentityPathError)
    } else {
        Ok(())
    }
}

pub(super) fn validate_chain(records: &[Record]) -> Result<(), OpenError> {
    let first = records
        .first()
        .and_then(|record| match &record.body {
            RecordBody::Header(header) => Some(header),
            _ => None,
        })
        .ok_or(OpenError::NoSession)?;
    let mut git = None;
    let mut changed_roots = false;
    let mut segment = first.segment;
    for record in records {
        let header = match &record.body {
            RecordBody::Header(header) => {
                segment = header.segment;
                Some(header)
            }
            RecordBody::SegmentClosed(closed) => match &closed.next_header.body {
                RecordBody::Header(header) => Some(header),
                _ => None,
            },
            _ => None,
        };
        let Some(header) = header else { continue };
        changed_roots |= header.repository != first.repository || header.worktree != first.worktree;
        let inconsistent = match (&header.git, git) {
            (Some(current), previous) => {
                changed_roots || previous.is_some_and(|previous| previous != current)
            }
            (None, Some(_)) => true,
            (None, None) => false,
        };
        if inconsistent {
            return Err(OpenError::Corrupt {
                file: Layout::segment_name(segment),
                line: None,
                reason: "inconsistent header identity".to_owned(),
            });
        }
        if let Some(current) = &header.git {
            git = Some(current);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
