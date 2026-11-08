//! Stored associations retain strict represented tuples and immutable evidence under one lock.

use std::ffi::OsStr;
use std::io;
use std::sync::Arc;

use oclank_core::permissions::{BindingDecodeError, RepositoryBinding};
use oclank_core::record::ContentHash;

use super::binding_file::protected::{ProtectedBindingSnapshot, ProtectedSnapshotError};
use super::binding_lock::{BindingLock, BindingLockError};
use super::private::PrivateDirectory;
use super::private_file::PrivateFileError;
use super::{DirectoryIdentity, IdentityError};

/// Why a stored association cannot supply its original represented tuple.
#[derive(Debug, thiserror::Error)]
pub(crate) enum AssociationError {
    #[error(transparent)]
    Lock(#[from] BindingLockError),
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Snapshot(#[from] ProtectedSnapshotError),
    #[error(transparent)]
    Decode(#[from] BindingDecodeError),
    #[error("stored association does not match the selected binding")]
    InvalidBinding,
}

/// One immutable stored tuple; live layout, ancestor scopes and source validation remain required.
pub(crate) struct StoredAssociation<'lock> {
    lock: &'lock BindingLock,
    worktree: Arc<DirectoryIdentity>,
    snapshot: ProtectedBindingSnapshot,
    binding: RepositoryBinding,
}

/// Original association inputs with an exclusive snapshot reader, without completed checks.
#[cfg(target_os = "linux")]
pub(super) struct AssociationVerification<'observations> {
    lock: &'observations BindingLock,
    worktree: &'observations DirectoryIdentity,
    snapshot: &'observations mut ProtectedBindingSnapshot,
}

impl<'lock> StoredAssociation<'lock> {
    /// Selects the full worktree-key filename and checks its exact represented worktree.
    ///
    /// Initial absence is not a publication proof; callers must repeat lookup before creation.
    pub(crate) fn open(
        lock: &'lock BindingLock,
        worktree: &Arc<DirectoryIdentity>,
    ) -> Result<Option<Self>, AssociationError> {
        Self::open_with(lock, worktree, ProtectedBindingSnapshot::open)
    }

    fn open_with(
        lock: &'lock BindingLock,
        worktree: &Arc<DirectoryIdentity>,
        open: impl FnOnce(
            &Arc<PrivateDirectory>,
            &OsStr,
        ) -> Result<ProtectedBindingSnapshot, ProtectedSnapshotError>,
    ) -> Result<Option<Self>, AssociationError> {
        lock.recheck()?;
        worktree.recheck()?;
        let key = ContentHash::of(worktree.recorded_path().as_bytes());
        let name = format!("{}.json", key.as_str());
        let snapshot = match open(lock.worktrees(), OsStr::new(&name)) {
            Ok(snapshot) => snapshot,
            Err(ProtectedSnapshotError::File(PrivateFileError::Io(error)))
                if error.kind() == io::ErrorKind::NotFound =>
            {
                lock.recheck()?;
                worktree.recheck()?;
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        Self::from_snapshot(lock, worktree, snapshot).map(Some)
    }

    /// Validates an original snapshot at its full-key slot without reopening another candidate.
    ///
    /// This does not assert the repository scope or establish complete durability.
    pub(crate) fn from_snapshot(
        lock: &'lock BindingLock,
        worktree: &Arc<DirectoryIdentity>,
        mut snapshot: ProtectedBindingSnapshot,
    ) -> Result<Self, AssociationError> {
        lock.recheck()?;
        worktree.recheck()?;
        let key = ContentHash::of(worktree.recorded_path().as_bytes());
        let name = format!("{}.json", key.as_str());
        snapshot.require_location(lock.worktrees(), OsStr::new(&name))?;
        let binding = RepositoryBinding::decode(snapshot.bytes())?;
        if binding.worktree() != worktree.recorded_path() {
            return Err(AssociationError::InvalidBinding);
        }
        let mut selected = Self {
            lock,
            worktree: Arc::clone(worktree),
            snapshot,
            binding,
        };
        selected.recheck()?;
        Ok(selected)
    }

    /// Borrows the original worktree anchor for bounded layout checks at that root.
    pub(super) const fn directory(&self) -> &Arc<DirectoryIdentity> {
        &self.worktree
    }

    /// Borrows the original represented tuple after repeating its native and byte checks.
    pub(crate) fn binding(&mut self) -> Result<&RepositoryBinding, AssociationError> {
        self.recheck()?;
        Ok(&self.binding)
    }

    /// Requires exact equality of all four represented paths with the current candidate.
    pub(crate) fn require_match(
        &mut self,
        candidate: &RepositoryBinding,
    ) -> Result<(), AssociationError> {
        self.recheck()?;
        if self.binding != *candidate {
            return Err(AssociationError::InvalidBinding);
        }
        Ok(())
    }

    /// Rechecks the held lock, selected worktree and original private object/bytes.
    pub(crate) fn recheck(&mut self) -> Result<(), AssociationError> {
        #[cfg(target_os = "linux")]
        {
            self.recheck_controlled(
                crate::filesystem::identity::native::control::VerificationControl::unbounded(),
            )
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.lock.recheck()?;
            self.worktree.recheck()?;
            self.snapshot.recheck()?;
            self.lock.recheck()?;
            self.worktree.recheck()?;
            Ok(())
        }
    }

    #[cfg(target_os = "linux")]
    /// Borrows original lock/worktree inputs separately from the exclusive snapshot reader.
    pub(super) fn verification(&mut self) -> AssociationVerification<'_> {
        AssociationVerification {
            lock: self.lock,
            worktree: &self.worktree,
            snapshot: &mut self.snapshot,
        }
    }

    #[cfg(target_os = "linux")]
    fn recheck_controlled(
        &mut self,
        control: crate::filesystem::identity::native::control::VerificationControl<'_>,
    ) -> Result<(), AssociationError> {
        let mut selected = self.verification();
        selected.lock.verify_association(&mut selected, control)
    }

    /// Repeats complete association and lock durability, including visible reuse.
    pub(crate) fn sync_durable(&mut self) -> Result<(), AssociationError> {
        self.sync_with(
            ProtectedBindingSnapshot::sync_durable,
            BindingLock::sync_durable,
        )
    }

    fn sync_with(
        &mut self,
        synchronize_snapshot: impl FnOnce(
            &mut ProtectedBindingSnapshot,
        ) -> Result<(), ProtectedSnapshotError>,
        synchronize_lock: impl FnOnce(&BindingLock) -> Result<(), BindingLockError>,
    ) -> Result<(), AssociationError> {
        self.recheck()?;
        synchronize_snapshot(&mut self.snapshot)?;
        self.recheck()?;
        synchronize_lock(self.lock)?;
        self.recheck()
    }
}

#[cfg(target_os = "linux")]
impl<'observations> AssociationVerification<'observations> {
    /// Borrows the original worktree selection independently of the exclusive snapshot reader.
    pub(super) const fn directory(&self) -> &'observations DirectoryIdentity {
        self.worktree
    }

    /// Requires the original lock and exact private parent before any filesystem query.
    pub(super) fn require_owner(&mut self, lock: &BindingLock) -> Result<(), AssociationError> {
        if !std::ptr::eq(self.lock, lock) {
            return Err(BindingLockError::WrongRoots.into());
        }
        let (file, _) = self.snapshot.original_parts();
        if !std::ptr::eq(lock.worktrees().as_ref(), file.parent().as_ref()) {
            return Err(ProtectedSnapshotError::from(PrivateFileError::Changed).into());
        }
        Ok(())
    }

    /// Borrows the original held snapshot object for an enclosing owner's guarded sync.
    pub(super) fn original_file(&mut self) -> &super::private_file::PrivateFile {
        self.snapshot.original_parts().0
    }

    /// Compares the original snapshot only inside its exact owner's current private frame.
    pub(super) fn recheck_within(
        &mut self,
        checked: &super::private::CheckedPrivateDirectory<'_, '_>,
    ) -> Result<bool, AssociationError> {
        let (file, bytes) = self.snapshot.original_parts();
        super::binding_file::protected::frame::check_present(file, bytes, checked)
            .map_err(Into::into)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;

mod absence;
pub(super) use absence::{AssociationAbsence, AssociationAbsenceError};
