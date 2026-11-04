//! Locator grammar preserves native path spellings without evaluating configuration.

use std::path::Path;

use super::{LocatorKind, MAX_LOCATOR_BYTES};

/// Why bounded locator bytes do not describe a supported native target.
#[derive(Debug, thiserror::Error)]
pub(crate) enum LocatorError {
    #[error("locator exceeds its byte limit")]
    TooLarge,
    #[error("locator path is invalid")]
    Invalid,
    #[error("locator backlink is not absolute")]
    RelativeBacklink,
}

pub(super) fn target(kind: LocatorKind, bytes: &[u8]) -> Result<&Path, LocatorError> {
    if bytes.len() as u64 > MAX_LOCATOR_BYTES {
        return Err(LocatorError::TooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| LocatorError::Invalid)?;
    let text = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    let path = match kind {
        LocatorKind::Worktree => text.strip_prefix("gitdir: ").ok_or(LocatorError::Invalid)?,
        LocatorKind::CommonDirectory | LocatorKind::Backlink => text,
    };
    if path.is_empty() || path.contains(['\0', '\r', '\n']) {
        return Err(LocatorError::Invalid);
    }
    let path = Path::new(path);
    match kind {
        LocatorKind::Backlink if !path.is_absolute() => Err(LocatorError::RelativeBacklink),
        LocatorKind::Worktree | LocatorKind::CommonDirectory | LocatorKind::Backlink => Ok(path),
    }
}

#[cfg(test)]
mod tests;
