//! Held regular metadata files and bounded locator bytes are rechecked together.

use std::fs::File;
use std::io::{self, Read, Seek};
use std::path::Path;
use std::sync::Arc;

#[cfg(not(target_os = "linux"))]
use super::same_file;
use super::{DirectoryIdentity, IdentityError};

mod locator;
pub(crate) mod target;

pub(crate) use locator::LocatorError;

const MAX_LOCATOR_BYTES: usize = 8192;

/// Why selected metadata cannot provide its original proof.
#[derive(Debug, thiserror::Error)]
pub(crate) enum MetadataError {
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("metadata identity or locator contents changed")]
    Changed,
    #[error("locator exceeds its byte limit")]
    TooLarge,
}

/// Layout markers whose bodies bootstrap must not evaluate.
#[derive(Clone, Copy)]
pub(crate) enum MetadataKind {
    Head,
    Config,
}

impl MetadataKind {
    const fn name(self) -> &'static str {
        match self {
            Self::Head => "HEAD",
            Self::Config => "config",
        }
    }
}

/// The only metadata slots whose bounded bodies bootstrap can inspect.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LocatorKind {
    Worktree,
    CommonDirectory,
    Backlink,
}

impl LocatorKind {
    const fn name(self) -> &'static str {
        match self {
            Self::Worktree => ".git",
            Self::CommonDirectory => "commondir",
            Self::Backlink => "gitdir",
        }
    }
}

/// A retained read-only regular file selected through its held parent.
pub(crate) struct MetadataFile {
    file: File,
    parent: Arc<DirectoryIdentity>,
    name: &'static str,
}

impl MetadataFile {
    /// Selects a layout marker without reading its body.
    pub(crate) fn open(
        parent: &Arc<DirectoryIdentity>,
        kind: MetadataKind,
    ) -> Result<Self, MetadataError> {
        Self::open_named(parent, kind.name())
    }

    fn open_named(
        parent: &Arc<DirectoryIdentity>,
        name: &'static str,
    ) -> Result<Self, MetadataError> {
        let file = parent.directory().open_regular(Path::new(name))?;
        let selected = Self {
            file,
            parent: Arc::clone(parent),
            name,
        };
        selected.recheck()?;
        Ok(selected)
    }

    /// Requires the exact original namespace and opaque marker slot selected by the layout owner.
    #[cfg(target_os = "linux")]
    pub(in crate::filesystem::identity) fn require_marker(
        &self,
        parent: &DirectoryIdentity,
        kind: MetadataKind,
    ) -> Result<(), MetadataError> {
        self.require_slot(parent, kind.name())
    }

    #[cfg(target_os = "linux")]
    fn require_slot(
        &self,
        parent: &DirectoryIdentity,
        name: &'static str,
    ) -> Result<(), MetadataError> {
        if !std::ptr::eq(self.parent.as_ref(), parent) || self.name != name {
            return Err(MetadataError::Changed);
        }
        Ok(())
    }

    /// Verifies the same regular object and the parent's original selection.
    pub(crate) fn recheck(&self) -> Result<(), MetadataError> {
        #[cfg(target_os = "linux")]
        {
            self.recheck_controlled(super::native::control::VerificationControl::unbounded())
        }
        #[cfg(not(target_os = "linux"))]
        self.recheck_cold()
    }

    #[cfg(not(target_os = "linux"))]
    fn recheck_cold(&self) -> Result<(), MetadataError> {
        let selected = self.parent.directory().open_regular(Path::new(self.name))?;
        if !same_file(&self.file, &selected)? {
            return Err(MetadataError::Changed);
        }
        self.parent.recheck()?;
        Ok(())
    }
}

/// Original locator bytes tied to a retained regular-file identity.
pub(crate) struct LocatorFile {
    metadata: MetadataFile,
    kind: LocatorKind,
    bytes: Vec<u8>,
}

impl LocatorFile {
    /// Requires the exact original locator namespace, native slot and decoding role.
    #[cfg(target_os = "linux")]
    pub(in crate::filesystem::identity) fn require_locator(
        &self,
        parent: &DirectoryIdentity,
        kind: LocatorKind,
    ) -> Result<(), MetadataError> {
        if self.kind != kind {
            return Err(MetadataError::Changed);
        }
        self.metadata.require_slot(parent, kind.name())
    }

    /// Reads at most the fixed locator limit, refusing final symlinks.
    pub(crate) fn open(
        parent: &Arc<DirectoryIdentity>,
        kind: LocatorKind,
    ) -> Result<Self, MetadataError> {
        let mut metadata = MetadataFile::open_named(parent, kind.name())?;
        let bytes = read_locator(&mut metadata.file)?;
        metadata.recheck()?;
        Ok(Self {
            metadata,
            kind,
            bytes,
        })
    }

    /// Borrows the original bytes; parsing does not change their identity.
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Decodes the original locator spelling without expansion or normalization.
    pub(crate) fn target(&self) -> Result<&Path, LocatorError> {
        locator::target(self.kind, &self.bytes)
    }

    /// Rechecks object selection and rereads the bounded original file.
    pub(crate) fn recheck(&mut self) -> Result<(), MetadataError> {
        #[cfg(target_os = "linux")]
        {
            self.recheck_controlled(super::native::control::VerificationControl::unbounded())
        }
        #[cfg(not(target_os = "linux"))]
        self.recheck_cold()
    }

    #[cfg(not(target_os = "linux"))]
    fn recheck_cold(&mut self) -> Result<(), MetadataError> {
        self.metadata.recheck()?;
        if read_locator(&mut self.metadata.file)? != self.bytes {
            return Err(MetadataError::Changed);
        }
        self.metadata.recheck()
    }
}

fn read_locator(file: &mut File) -> Result<Vec<u8>, MetadataError> {
    file.rewind()?;
    let mut bytes = Vec::new();
    file.take(MAX_LOCATOR_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_LOCATOR_BYTES {
        return Err(MetadataError::TooLarge);
    }
    Ok(bytes)
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;

#[cfg(target_os = "linux")]
mod frame;

#[cfg(target_os = "linux")]
mod locator_frame;
