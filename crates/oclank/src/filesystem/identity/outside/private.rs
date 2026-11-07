//! Private namespace proofs retain every checked protection ancestor.

use std::ffi::OsStr;
use std::fs::File;
use std::sync::Arc;

use super::{OutsideDirectory, OutsideError};
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph;
use crate::filesystem::identity::protection::{InvocationUser, ProtectionError};
use crate::filesystem::identity::{IdentityError, VerificationError};
pub(super) use checked::CheckedPrivateDirectory;

/// Why an outside namespace cannot supply its private protection proof.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PrivateError {
    #[error(transparent)]
    Outside(#[from] OutsideError),
    #[error(transparent)]
    Protection(#[from] ProtectionError),
}

impl From<IdentityError> for PrivateError {
    fn from(error: IdentityError) -> Self {
        Self::Outside(error.into())
    }
}

enum FrameError<E> {
    Directory(PrivateError),
    Local(E),
}

impl<E> From<IdentityError> for FrameError<E> {
    fn from(error: IdentityError) -> Self {
        Self::Directory(error.into())
    }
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
        self.recheck_controlled(VerificationControl::unbounded())
    }

    /// Rechecks the complete original private owner with the operation's actual controls.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), PrivateError> {
        self.verify(control, |checked| checked.require(self))
    }

    fn verify<E: From<PrivateError>>(
        &self,
        control: VerificationControl<'_>,
        local: impl for<'frame, 'observations> FnOnce(
            &CheckedPrivateDirectory<'frame, 'observations>,
        ) -> Result<(), E>,
    ) -> Result<(), E> {
        self.verify_with(&[], control, local)
    }

    fn verify_with<E: From<PrivateError>>(
        &self,
        additional: &[&OutsideDirectory],
        control: VerificationControl<'_>,
        local: impl for<'frame, 'observations> FnOnce(
            &CheckedPrivateDirectory<'frame, 'observations>,
        ) -> Result<(), E>,
    ) -> Result<(), E> {
        self.verify_native(additional, std::iter::empty(), control, local)
    }

    fn verify_native<'owner, E: From<PrivateError>>(
        &'owner self,
        additional: &[&'owner OutsideDirectory],
        native: impl Iterator<Item = &'owner super::NativeDirectory>,
        control: VerificationControl<'owner>,
        local: impl for<'frame, 'observations> FnOnce(
            &CheckedPrivateDirectory<'frame, 'observations>,
        ) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut namespaces = Vec::new();
        let mut next = Some(self);
        while let Some(namespace) = next {
            namespaces.try_reserve(1).map_err(|_| {
                E::from(PrivateError::from(IdentityError::from(
                    VerificationError::Storage,
                )))
            })?;
            namespaces.push(namespace);
            next = namespace.parent.as_deref();
        }
        graph::verify_roots_controlled(
            namespaces
                .iter()
                .flat_map(|namespace| namespace.outside.dependencies())
                .chain(additional.iter().flat_map(|outside| outside.dependencies()))
                .chain(native),
            control,
            |checked| {
                for outside in additional {
                    outside
                        .recheck_within(&checked)
                        .map_err(PrivateError::from)
                        .map_err(FrameError::Directory)?;
                }
                for namespace in &namespaces {
                    namespace
                        .outside
                        .recheck_within(&checked)
                        .map_err(PrivateError::from)
                        .map_err(FrameError::Directory)?;
                    namespace
                        .user
                        .check_directory_within(&namespace.outside.native, &checked)
                        .map_err(PrivateError::from)
                        .map_err(FrameError::Directory)?;
                }
                let private = CheckedPrivateDirectory::new(self, &checked);
                local(&private).map_err(FrameError::Local)?;
                for namespace in namespaces.iter().rev() {
                    namespace
                        .user
                        .check_directory_within(&namespace.outside.native, private.native())
                        .map_err(PrivateError::from)
                        .map_err(FrameError::Directory)?;
                    namespace
                        .outside
                        .recheck_within(private.native())
                        .map_err(PrivateError::from)
                        .map_err(FrameError::Directory)?;
                }
                for outside in additional.iter().rev() {
                    outside
                        .recheck_within(&checked)
                        .map_err(PrivateError::from)
                        .map_err(FrameError::Directory)?;
                }
                Ok(())
            },
        )
        .map_err(|error| match error {
            FrameError::Directory(error) => E::from(error),
            FrameError::Local(error) => error,
        })
    }

    /// Checks a held file's protection between checks of this private chain.
    ///
    /// The caller separately proves its no-follow child name and original bytes.
    pub(crate) fn check_file(&self, file: &File) -> Result<(), PrivateError> {
        #[cfg(target_os = "linux")]
        {
            self.check_file_controlled(file, VerificationControl::unbounded())
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.recheck()?;
            self.user.check_file(file)?;
            self.recheck()
        }
    }

    #[cfg(target_os = "linux")]
    fn check_file_controlled(
        &self,
        file: &File,
        control: VerificationControl<'_>,
    ) -> Result<(), PrivateError> {
        self.verify(control, |checked| {
            self.user
                .check_file_controlled(file, checked.controls())
                .map_err(PrivateError::from)
        })
    }

    /// Synchronizes checked directory ancestors while preserving this private chain.
    pub(crate) fn sync_ancestors(&self) -> Result<(), PrivateError> {
        #[cfg(target_os = "linux")]
        {
            self.sync_ancestors_controlled(VerificationControl::unbounded())
        }
        #[cfg(not(target_os = "linux"))]
        self.sync_with(OutsideDirectory::sync_ancestors)
    }

    #[cfg(any(not(target_os = "linux"), test))]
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

mod checked;

#[cfg(target_os = "linux")]
mod file;

#[cfg(target_os = "linux")]
mod binding_lock;

#[cfg(target_os = "linux")]
mod rules_lock;

#[cfg(target_os = "linux")]
mod source_bytes;

#[cfg(target_os = "linux")]
mod association_bytes;

#[cfg(target_os = "linux")]
mod ancestors;

#[cfg(target_os = "linux")]
mod source_absence;
