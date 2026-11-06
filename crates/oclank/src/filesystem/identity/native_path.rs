//! Native traversal steps retain dot and terminal-directory requirements before alias resolution.

use std::collections::TryReserveError;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;

use oclank_core::record::MAX_IDENTITY_PATH_BYTES;

pub(crate) mod remainders;

/// Fixed failures never retain native input text or an allocation error chain.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum NativePathError {
    #[error("native traversal path is empty or contains NUL")]
    Invalid,
    #[error("native traversal path exceeds its byte bound")]
    TooLong,
    #[error("native traversal path storage is unavailable")]
    Storage,
}

impl From<TryReserveError> for NativePathError {
    fn from(_: TryReserveError) -> Self {
        Self::Storage
    }
}

/// Uncollapsed native steps; a terminal slash is a final `Current` directory requirement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NativeComponent<'path> {
    Root,
    Current,
    Parent,
    Name(&'path OsStr),
}

#[derive(Clone, Copy)]
enum Position {
    Start,
    Component(usize),
    Finished,
}

/// An owned native spelling and cursor, without filesystem, normalization or selector authority.
pub(crate) struct NativePath {
    spelling: OsString,
    position: Position,
}

impl NativePath {
    /// Retains one bounded native input or link target without expansion or UTF-8 conversion.
    pub(crate) fn new(path: &OsStr) -> Result<Self, NativePathError> {
        let bytes = path.as_bytes();
        if bytes.is_empty() || bytes.contains(&0) {
            return Err(NativePathError::Invalid);
        }
        if bytes.len() > MAX_IDENTITY_PATH_BYTES {
            return Err(NativePathError::TooLong);
        }
        let mut spelling = OsString::new();
        spelling.try_reserve_exact(bytes.len())?;
        spelling.push(path);
        Ok(Self {
            spelling,
            position: Position::Start,
        })
    }

    /// Borrows the unchanged native input, not a normalized or resolved name.
    pub(crate) fn spelling(&self) -> &OsStr {
        &self.spelling
    }

    /// Includes a terminal slash's directory requirement when reporting remaining work.
    pub(crate) fn has_more(&self) -> bool {
        match self.position {
            Position::Start => true,
            Position::Component(offset) => offset < self.spelling.len(),
            Position::Finished => false,
        }
    }

    /// Lends the next exact step; the normal name must be consumed before advancing again.
    pub(crate) fn next_component(&mut self) -> Option<NativeComponent<'_>> {
        let bytes = self.spelling.as_bytes();
        let offset = match self.position {
            Position::Start => {
                if bytes.starts_with(b"/") {
                    self.position =
                        Position::Component(bytes.iter().take_while(|&&byte| byte == b'/').count());
                    return Some(NativeComponent::Root);
                }
                0
            }
            Position::Component(offset) => offset,
            Position::Finished => return None,
        };
        let skipped = bytes[offset..]
            .iter()
            .take_while(|&&byte| byte == b'/')
            .count();
        let start = offset + skipped;
        if start == bytes.len() {
            self.position = Position::Finished;
            return (skipped != 0).then_some(NativeComponent::Current);
        }
        let length = bytes[start..]
            .iter()
            .position(|&byte| byte == b'/')
            .unwrap_or(bytes.len() - start);
        let end = start + length;
        self.position = Position::Component(end);
        Some(match &bytes[start..end] {
            b"." => NativeComponent::Current,
            b".." => NativeComponent::Parent,
            name => NativeComponent::Name(OsStr::from_bytes(name)),
        })
    }
}

#[cfg(test)]
mod tests;
