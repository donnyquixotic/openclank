//! The initial Linux profile requires ext-family POSIX access semantics on each object.

use std::fs::{File, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt as _;

use cap_std::fs::MetadataExt as _;
use rustix::fs::FsWord;

use super::ProtectionError;
use crate::filesystem::identity::native::NativeDirectory;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph::CheckedDirectories;

const EXT_FAMILY: FsWord = 0xef53;

#[derive(Clone, Copy)]
enum Kind {
    Directory,
    File,
}

/// The effective user captured for one invocation's native protection checks.
#[derive(Clone, Copy)]
pub(crate) struct InvocationUser {
    uid: u32,
}

impl InvocationUser {
    /// Captures the operating system's current effective user without storing it on disk.
    pub(crate) fn capture() -> Self {
        Self {
            uid: rustix::process::geteuid().as_raw(),
        }
    }

    /// Rechecks a held directory and its native ownership and private access.
    pub(crate) fn check_directory(
        self,
        directory: &NativeDirectory,
    ) -> Result<(), ProtectionError> {
        crate::filesystem::identity::native::graph::verify(directory, |checked| {
            self.check_directory_within(directory, &checked)
        })
    }

    /// Checks this principal's private profile only inside the exact original directory frame.
    pub(in crate::filesystem::identity) fn check_directory_within(
        self,
        directory: &NativeDirectory,
        checked: &CheckedDirectories<'_, '_>,
    ) -> Result<(), ProtectionError> {
        checked.require(directory)?;
        let kind = checked.query(|| {
            rustix::fs::fstatfs(&directory.directory().0)
                .map(|metadata| metadata.f_type)
                .map_err(io::Error::from)
                .map_err(ProtectionError::from)
        })?;
        require_filesystem(Ok(kind))?;
        let metadata = checked.query(|| {
            directory
                .directory()
                .0
                .dir_metadata()
                .map_err(ProtectionError::from)
        })?;
        if !metadata.is_dir() {
            return Err(ProtectionError::WrongKind);
        }
        require_access(self.uid, metadata.uid(), metadata.mode(), Kind::Directory)
    }

    /// Checks a held regular file's owner, private access and single link.
    ///
    /// The caller separately proves its no-follow name, outside parent and original bytes.
    pub(crate) fn check_file(self, file: &File) -> Result<(), ProtectionError> {
        self.check_file_controlled(file, VerificationControl::unbounded())
    }

    /// Checks each actual held-file profile query under the operation's original controls.
    pub(in crate::filesystem::identity) fn check_file_controlled(
        self,
        file: &File,
        control: VerificationControl<'_>,
    ) -> Result<(), ProtectionError> {
        if self.private_regular_file_controlled(file, control)?.nlink() != 1 {
            return Err(ProtectionError::MultipleLinks);
        }
        Ok(())
    }

    /// Checks a detached replacement target's owner, private access and zero links.
    ///
    /// The replacement caller separately proves its original bytes and private parent;
    /// this profile does not prove a final name or establish source authority.
    pub(crate) fn check_retired_file(self, file: &File) -> Result<(), ProtectionError> {
        self.check_retired_file_controlled(file, VerificationControl::unbounded())
    }

    /// Checks every retired-file profile query under the enclosing operation's original controls.
    pub(in crate::filesystem::identity) fn check_retired_file_controlled(
        self,
        file: &File,
        control: VerificationControl<'_>,
    ) -> Result<(), ProtectionError> {
        if self.private_regular_file_controlled(file, control)?.nlink() != 0 {
            return Err(ProtectionError::RetiredFileLinked);
        }
        Ok(())
    }

    fn private_regular_file_controlled(
        self,
        file: &File,
        control: VerificationControl<'_>,
    ) -> Result<Metadata, ProtectionError> {
        let kind = control.query_owner(|| {
            rustix::fs::fstatfs(file)
                .map(|metadata| metadata.f_type)
                .map_err(io::Error::from)
                .map_err(ProtectionError::from)
        })?;
        require_filesystem(Ok(kind))?;
        let metadata = control.query_owner(|| file.metadata().map_err(ProtectionError::from))?;
        if !metadata.is_file() {
            return Err(ProtectionError::WrongKind);
        }
        require_access(self.uid, metadata.uid(), metadata.mode(), Kind::File)?;
        Ok(metadata)
    }
}

fn require_filesystem(queried: io::Result<FsWord>) -> Result<(), ProtectionError> {
    if queried? != EXT_FAMILY {
        return Err(ProtectionError::UnsupportedProtection);
    }
    Ok(())
}

const fn require_access(
    expected: u32,
    owner: u32,
    mode: u32,
    kind: Kind,
) -> Result<(), ProtectionError> {
    if owner != expected {
        return Err(ProtectionError::WrongOwner);
    }
    let private = match kind {
        Kind::Directory => matches!(mode & 0o7777, 0o500 | 0o700),
        Kind::File => matches!(mode & 0o7777, 0o400 | 0o600),
    };
    if !private {
        return Err(ProtectionError::InsecureAccess);
    }
    Ok(())
}

#[cfg(test)]
mod retired_tests;
#[cfg(test)]
mod tests;
