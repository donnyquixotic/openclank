//! Literal selectors are classified once by metadata, with no executable body reads or retained proof.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use oclank_core::permissions::{LiteralCommandSelector, LiteralProjection, SourceField};

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum LiteralError {
    #[error("literal metadata query failed: {0:?}")]
    Io(io::ErrorKind),
    #[error("literal target has the wrong kind")]
    WrongKind,
    #[error("literal allow resolves inside the worktree")]
    InsideWorktree,
    #[error("canonical literal cannot be represented")]
    Unrepresentable,
}

impl From<io::Error> for LiteralError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

/// Resolves one literal without reading its body or retaining its object.
pub(super) fn classify(
    selector: LiteralCommandSelector<'_>,
    field: SourceField,
    worktree: Option<&Path>,
) -> Result<LiteralProjection, LiteralError> {
    let path = Path::new(selector.as_str());
    let canonical = match fs::metadata(path) {
        Ok(metadata) => {
            if !metadata.is_file() {
                return Err(LiteralError::WrongKind);
            }
            super::native::execute_access(path)?;
            Some(fs::canonicalize(path)?)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let missing;
    let location = if let Some(path) = &canonical {
        path
    } else {
        missing = missing_location(path)?;
        &missing
    };
    if field == SourceField::Rule && worktree.is_some_and(|root| location.starts_with(root)) {
        return Err(LiteralError::InsideWorktree);
    }
    match canonical {
        Some(path) => Ok(LiteralProjection::Present(
            path.into_os_string()
                .into_string()
                .map_err(|_| LiteralError::Unrepresentable)?,
        )),
        None => Ok(LiteralProjection::Absent),
    }
}

fn missing_location(path: &Path) -> Result<PathBuf, LiteralError> {
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(_) => {
                // Canonicalization refuses a dangling ancestor instead of inventing absence.
                let parent = fs::canonicalize(ancestor)?;
                if !fs::metadata(&parent)?.is_dir() {
                    return Err(LiteralError::WrongKind);
                }
                let suffix = path
                    .strip_prefix(ancestor)
                    .map_err(|_| LiteralError::Unrepresentable)?;
                return Ok(parent.join(suffix));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(LiteralError::WrongKind)
}

#[cfg(all(test, unix))]
mod tests;
