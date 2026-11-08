//! An original full-key association absence retains its lock, namespace and worktree selection.

#[cfg(target_os = "linux")]
use std::ffi::OsString;
use std::sync::Arc;

#[cfg(not(target_os = "linux"))]
use super::StoredAssociation;
use super::{AssociationError, BindingLock, DirectoryIdentity};
#[cfg(target_os = "linux")]
use oclank_core::record::ContentHash;

/// Why an originally missing association cannot remain missing.
#[derive(Debug)]
pub(in crate::filesystem::identity::outside) enum AssociationAbsenceError {
    Invalid(AssociationError),
    Appeared,
}

impl From<AssociationError> for AssociationAbsenceError {
    fn from(error: AssociationError) -> Self {
        Self::Invalid(error)
    }
}

/// Original missing slot inputs; every use still requires a complete current check.
pub(in crate::filesystem::identity::outside) struct AssociationAbsence<'lock> {
    lock: &'lock BindingLock,
    worktree: Arc<DirectoryIdentity>,
    #[cfg(target_os = "linux")]
    name: OsString,
}

impl<'lock> AssociationAbsence<'lock> {
    /// Retains the exact full-key slot after the caller's ordinary missing lookup.
    pub(in crate::filesystem::identity::outside) fn from_missing(
        lock: &'lock BindingLock,
        worktree: &Arc<DirectoryIdentity>,
    ) -> Self {
        #[cfg(target_os = "linux")]
        let key = ContentHash::of(worktree.recorded_path().as_bytes());
        Self {
            lock,
            worktree: Arc::clone(worktree),
            #[cfg(target_os = "linux")]
            name: format!("{}.json", key.as_str()).into(),
        }
    }

    /// Repeats the complete original owner without adopting a newly present candidate.
    pub(in crate::filesystem::identity::outside) fn recheck(
        &self,
    ) -> Result<(), AssociationAbsenceError> {
        #[cfg(target_os = "linux")]
        {
            self.recheck_controlled(
                crate::filesystem::identity::native::control::VerificationControl::unbounded(),
            )
        }
        #[cfg(not(target_os = "linux"))]
        {
            if StoredAssociation::open(self.lock, &self.worktree)?.is_some() {
                return Err(AssociationAbsenceError::Appeared);
            }
            Ok(())
        }
    }

    /// Borrows the independently retained original worktree selection.
    pub(in crate::filesystem::identity::outside) const fn directory(
        &self,
    ) -> &Arc<DirectoryIdentity> {
        &self.worktree
    }

    /// Rechecks every original absence dependency using the operation's actual controls.
    #[cfg(target_os = "linux")]
    pub(in crate::filesystem::identity::outside) fn recheck_controlled(
        &self,
        control: crate::filesystem::identity::native::control::VerificationControl<'_>,
    ) -> Result<(), AssociationAbsenceError> {
        self.lock.verify_association_absence(self, control)
    }

    /// Requires the same held lock before borrowing its private namespace.
    #[cfg(target_os = "linux")]
    pub(in crate::filesystem::identity::outside) fn require_owner(
        &self,
        lock: &BindingLock,
    ) -> Result<(), AssociationAbsenceError> {
        if !std::ptr::eq(self.lock, lock) {
            return Err(AssociationError::from(super::BindingLockError::WrongRoots).into());
        }
        Ok(())
    }

    /// Checks only the original no-follow full-key name within its exact current private owner.
    #[cfg(target_os = "linux")]
    pub(in crate::filesystem::identity::outside) fn recheck_within(
        &self,
        checked: &super::super::private::CheckedPrivateDirectory<'_, '_>,
    ) -> Result<(), AssociationAbsenceError> {
        use super::super::binding_file::protected::ProtectedSnapshotError;
        use super::super::private_file::PrivateFileError;
        use crate::filesystem::identity::IdentityError;
        checked
            .require(self.lock.worktrees())
            .map_err(AssociationError::from)?;
        let present = checked
            .controls()
            .query_owner(|| {
                match rustix::fs::statat(
                    &self.lock.worktrees().outside().native.directory().0,
                    &self.name,
                    rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
                )
                .map_err(std::io::Error::from)
                {
                    Ok(_) => Ok(true),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
                    Err(error) => Err(IdentityError::from(error)),
                }
            })
            .map_err(|error| {
                let error = match error {
                    IdentityError::Io(error) => PrivateFileError::Io(error),
                    error => PrivateFileError::Identity(error),
                };
                AssociationError::from(ProtectedSnapshotError::from(error))
            })?;
        if present {
            return Err(AssociationAbsenceError::Appeared);
        }
        Ok(())
    }
}
