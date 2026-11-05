//! Incremental kernel mount-path decoding retains only selected bounded native bytes.

use std::collections::TryReserveError;

use oclank_core::record::MAX_IDENTITY_PATH_BYTES;

/// Why a mount path cannot provide complete decoded data; diagnostics omit input bytes.
#[derive(Debug, thiserror::Error)]
pub(crate) enum MountPathError {
    #[error("kernel mount path is empty or not absolute")]
    Absolute,
    #[error("kernel mount path has an invalid or incomplete escape")]
    Escape,
    #[error("kernel mount path contains an unescaped delimiter or NUL")]
    Delimiter,
    #[error("selected kernel mount path exceeds the native path bound")]
    TooLong,
    #[error("kernel mount path decoder was invalidated")]
    Invalidated,
    #[error("kernel mount path storage is unavailable")]
    Storage(#[from] TryReserveError),
}

#[derive(Clone, Copy)]
enum PathKind {
    Root,
    Other,
}

#[derive(Clone, Copy)]
enum FieldKind {
    AbsolutePath,
    FilesystemRoot,
}

enum Capture {
    Discard,
    Retain(Vec<u8>),
}

#[derive(Clone, Copy)]
enum Escape {
    Plain,
    Slash,
    One(u8),
    Two(u8, u8),
    Failed,
}

/// Complete decoded field data; filesystem origin and actual object binding remain separate.
pub(crate) struct DecodedMountPath {
    kind: PathKind,
    capture: Capture,
}

impl DecodedMountPath {
    /// Tests exact decoded `/`, without normalization of repeated slashes or dot components.
    pub(crate) const fn is_root(&self) -> bool {
        matches!(self.kind, PathKind::Root)
    }

    /// Takes selected native bytes; discarded paths retain no body.
    pub(crate) fn into_bytes(self) -> Option<Vec<u8>> {
        match self.capture {
            Capture::Discard => None,
            Capture::Retain(bytes) => Some(bytes),
        }
    }
}

/// Decodes one complete space-delimited kernel field without interpreting display text.
pub(crate) struct MountPathDecoder {
    field: FieldKind,
    kind: Option<PathKind>,
    capture: Capture,
    escape: Escape,
}

impl MountPathDecoder {
    /// Validates an unselected path with constant storage, regardless of its length.
    pub(crate) const fn discarding() -> Self {
        Self {
            field: FieldKind::AbsolutePath,
            kind: None,
            capture: Capture::Discard,
            escape: Escape::Plain,
        }
    }

    /// Retains at most the existing native identity-path bound in decoded bytes.
    pub(crate) const fn retaining() -> Self {
        Self {
            field: FieldKind::AbsolutePath,
            kind: None,
            capture: Capture::Retain(Vec::new()),
            escape: Escape::Plain,
        }
    }

    /// Validates an opaque filesystem root word for table classification, retaining no bytes.
    /// Named paths must use the absolute-path constructors instead.
    pub(super) const fn filesystem_root() -> Self {
        Self {
            field: FieldKind::FilesystemRoot,
            kind: None,
            capture: Capture::Discard,
            escape: Escape::Plain,
        }
    }

    /// Feeds one field byte; `\040`, `\011`, `\012`, and `\134` decode exactly once.
    /// An error poisons the decoder so a previously valid prefix cannot be returned.
    pub(crate) fn push(&mut self, byte: u8) -> Result<(), MountPathError> {
        let result = self
            .decode(byte)
            .and_then(|decoded| decoded.map_or(Ok(()), |byte| self.emit(byte)));
        if result.is_err() {
            self.escape = Escape::Failed;
        }
        result
    }

    /// Finishes after the caller has consumed the entire field.
    pub(crate) fn finish(self) -> Result<DecodedMountPath, MountPathError> {
        match self.escape {
            Escape::Plain => {}
            Escape::Failed => return Err(MountPathError::Invalidated),
            Escape::Slash | Escape::One(_) | Escape::Two(_, _) => {
                return Err(MountPathError::Escape);
            }
        }
        Ok(DecodedMountPath {
            kind: self.kind.ok_or(MountPathError::Absolute)?,
            capture: self.capture,
        })
    }

    const fn decode(&mut self, byte: u8) -> Result<Option<u8>, MountPathError> {
        match self.escape {
            Escape::Plain => match byte {
                b'\\' => {
                    self.escape = Escape::Slash;
                    Ok(None)
                }
                0 | b' ' | b'\t' | b'\n' => Err(MountPathError::Delimiter),
                _ => Ok(Some(byte)),
            },
            Escape::Slash if matches!(byte, b'0'..=b'7') => {
                self.escape = Escape::One(byte);
                Ok(None)
            }
            Escape::One(first) if matches!(byte, b'0'..=b'7') => {
                self.escape = Escape::Two(first, byte);
                Ok(None)
            }
            Escape::Two(first, second) => {
                let decoded = match [first, second, byte] {
                    [b'0', b'4', b'0'] => b' ',
                    [b'0', b'1', b'1'] => b'\t',
                    [b'0', b'1', b'2'] => b'\n',
                    [b'1', b'3', b'4'] => b'\\',
                    _ => return Err(MountPathError::Escape),
                };
                self.escape = Escape::Plain;
                Ok(Some(decoded))
            }
            Escape::Slash | Escape::One(_) => Err(MountPathError::Escape),
            Escape::Failed => Err(MountPathError::Invalidated),
        }
    }

    fn emit(&mut self, byte: u8) -> Result<(), MountPathError> {
        self.kind = Some(match self.kind {
            None if byte == b'/' => PathKind::Root,
            None if matches!(self.field, FieldKind::FilesystemRoot) => PathKind::Other,
            None => return Err(MountPathError::Absolute),
            Some(PathKind::Root | PathKind::Other) => PathKind::Other,
        });
        if let Capture::Retain(bytes) = &mut self.capture {
            if bytes.len() >= MAX_IDENTITY_PATH_BYTES {
                return Err(MountPathError::TooLong);
            }
            bytes.try_reserve(1)?;
            bytes.push(byte);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
