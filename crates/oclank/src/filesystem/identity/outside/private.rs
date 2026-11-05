//! Private namespace proofs retain every checked protection ancestor.

use std::ffi::OsStr;
use std::fs::File;
use std::sync::Arc;

use super::{OutsideDirectory, OutsideError};
use crate::filesystem::identity::protection::{InvocationUser, ProtectionError};

/// Why an outside namespace cannot supply its private protection proof.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PrivateError {
    #[error(transparent)]
    Outside(#[from] OutsideError),
    #[error(transparent)]
    Protection(#[from] ProtectionError),
}

/// A held outside namespace with a recheckable private-protection ancestor chain.
pub(crate) struct PrivateDirectory {
    outside: Arc<OutsideDirectory>,
    user: InvocationUser,
    parent: Option<Arc<Self>>,
}

impl PrivateDirectory {
    /// Opens one real namespace; its data-root ancestors need not be private.
    pub(crate) fn open(
        parent: &OutsideDirectory,
        name: &OsStr,
        user: InvocationUser,
    ) -> Result<Arc<Self>, PrivateError> {
        Self::checked(parent.open_child(name)?, user, None)
    }

    /// Creates or reuses one private namespace beneath a checked outside data root.
    pub(crate) fn create(
        parent: &OutsideDirectory,
        name: &OsStr,
        user: InvocationUser,
    ) -> Result<Arc<Self>, PrivateError> {
        Self::checked(parent.create_private_child(name)?, user, None)
    }

    /// Opens a real private child while retaining this namespace's protection.
    pub(crate) fn open_child(self: &Arc<Self>, name: &OsStr) -> Result<Arc<Self>, PrivateError> {
        self.recheck()?;
        Self::checked(
            self.outside.open_child(name)?,
            self.user,
            Some(Arc::clone(self)),
        )
    }

    /// Creates or reuses a child only after checking its private parent.
    pub(crate) fn create_private_child(
        self: &Arc<Self>,
        name: &OsStr,
    ) -> Result<Arc<Self>, PrivateError> {
        self.recheck()?;
        Self::checked(
            self.outside.create_private_child(name)?,
            self.user,
            Some(Arc::clone(self)),
        )
    }

    /// Returns the invocation principal captured for this namespace's private profile.
    pub(super) const fn principal(&self) -> InvocationUser {
        self.user
    }

    /// Borrows the retained outside selection without weakening its original bindings.
    pub(crate) const fn outside(&self) -> &Arc<OutsideDirectory> {
        &self.outside
    }

    /// Rechecks every original namespace and its private native protection.
    pub(crate) fn recheck(&self) -> Result<(), PrivateError> {
        let mut next = Some(self);
        while let Some(namespace) = next {
            namespace.outside.recheck()?;
            namespace.user.check_directory(&namespace.outside.native)?;
            namespace.outside.recheck()?;
            next = namespace.parent.as_deref();
        }
        Ok(())
    }

    /// Checks a held file's protection between checks of this private chain.
    ///
    /// The caller separately proves its no-follow child name and original bytes.
    pub(crate) fn check_file(&self, file: &File) -> Result<(), PrivateError> {
        self.recheck()?;
        self.user.check_file(file)?;
        self.recheck()
    }

    /// Synchronizes checked directory ancestors while preserving this private chain.
    pub(crate) fn sync_ancestors(&self) -> Result<(), PrivateError> {
        self.sync_with(OutsideDirectory::sync_ancestors)
    }

    fn sync_with(
        &self,
        synchronize: impl FnOnce(&OutsideDirectory) -> Result<(), OutsideError>,
    ) -> Result<(), PrivateError> {
        self.recheck()?;
        synchronize(&self.outside)?;
        self.recheck()
    }

    fn checked(
        outside: OutsideDirectory,
        user: InvocationUser,
        parent: Option<Arc<Self>>,
    ) -> Result<Arc<Self>, PrivateError> {
        let selected = Self {
            outside: Arc::new(outside),
            user,
            parent,
        };
        selected.recheck()?;
        Ok(Arc::new(selected))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
#[cfg(all(test, target_os = "macos"))]
mod unsupported;
