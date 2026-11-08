//! One named private lock serializes binding transactions before repository rules locks.

use std::ffi::OsStr;
use std::fs::{File, TryLockError};
use std::io;
use std::path::Path;
use std::sync::Arc;

use super::private::{PrivateDirectory, PrivateError};
use super::private_file::{PrivateFile, PrivateFileError};
use super::{DirectoryIdentity, OutsideDirectory};
use crate::filesystem::identity::protection::InvocationUser;
use crate::filesystem::identity::same_directory;

/// Why the original global binding lock cannot support a transaction.
#[derive(Debug, thiserror::Error)]
pub(crate) enum BindingLockError {
    #[error(transparent)]
    File(#[from] PrivateFileError),
    #[error(transparent)]
    Directory(#[from] PrivateError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("global binding lock is busy")]
    LockBusy,
    #[error("binding lock was selected for different repository roots")]
    WrongRoots,
}

/// An exclusive lock on the original named file, released by closing its descriptor.
pub(crate) struct BindingLock {
    data: OutsideDirectory,
    file: PrivateFile,
    worktrees: Arc<PrivateDirectory>,
}

impl BindingLock {
    /// Checks or creates the private namespaces and acquires their global lock.
    ///
    /// Acquire this before any repository rules lock. Contents are never read or written;
    /// callers must establish durability before publication and recheck at each later use.
    pub(crate) fn acquire(
        data: &Path,
        repository: &Arc<DirectoryIdentity>,
        worktree: &Arc<DirectoryIdentity>,
        user: InvocationUser,
    ) -> Result<Self, BindingLockError> {
        Self::acquire_with(data, repository, worktree, user, File::try_lock)
    }

    fn acquire_with(
        data: &Path,
        repository: &Arc<DirectoryIdentity>,
        worktree: &Arc<DirectoryIdentity>,
        user: InvocationUser,
        lock: impl FnOnce(&File) -> Result<(), TryLockError>,
    ) -> Result<Self, BindingLockError> {
        let data = OutsideDirectory::create_private_path(data, repository, worktree)
            .map_err(PrivateError::from)?;
        let bindings = PrivateDirectory::create(&data, OsStr::new("bindings"), user)?;
        let worktrees = bindings.create_private_child(OsStr::new("worktrees"))?;
        worktrees.recheck()?;
        let file = match PrivateFile::open(&bindings, OsStr::new("lock")) {
            Err(PrivateFileError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                PrivateFile::create_new(&bindings, OsStr::new("lock"))?
            }
            result => result?,
        };
        Self {
            data,
            file,
            worktrees,
        }
        .lock_with(lock)
    }

    fn lock_with(
        self,
        lock: impl FnOnce(&File) -> Result<(), TryLockError>,
    ) -> Result<Self, BindingLockError> {
        self.recheck()?;
        lock(self.file.file()).map_err(|error| match error {
            TryLockError::WouldBlock => BindingLockError::LockBusy,
            TryLockError::Error(error) => BindingLockError::Io(error),
        })?;
        self.recheck()?;
        Ok(self)
    }

    /// Borrows the original outside data-root selection without reopening its path.
    pub(super) const fn data(&self) -> &OutsideDirectory {
        &self.data
    }

    /// Borrows the original named lock for a complete owner's independently guarded sync.
    #[cfg(target_os = "linux")]
    pub(in crate::filesystem::identity::outside) const fn original_file(&self) -> &PrivateFile {
        &self.file
    }

    /// Borrows the original checked association namespace while this lock remains held.
    pub(crate) const fn worktrees(&self) -> &Arc<PrivateDirectory> {
        &self.worktrees
    }

    /// Checks the original lock and association dependencies in one complete cut.
    #[cfg(target_os = "linux")]
    pub(super) fn verify_association(
        &self,
        association: &mut super::association::AssociationVerification<'_>,
        control: crate::filesystem::identity::native::control::VerificationControl<'_>,
    ) -> Result<(), super::association::AssociationError> {
        control.checkpoint().map_err(PrivateError::from)?;
        association.require_owner(self)?;
        self.worktrees
            .verify_stored_association(&self.data, &self.file, association, control)
    }

    /// Checks one retained original association absence under this same held lock.
    #[cfg(target_os = "linux")]
    pub(super) fn verify_association_absence(
        &self,
        absence: &super::association::AssociationAbsence<'_>,
        control: crate::filesystem::identity::native::control::VerificationControl<'_>,
    ) -> Result<(), super::association::AssociationAbsenceError> {
        control.checkpoint().map_err(PrivateError::from)?;
        absence.require_owner(self)?;
        self.worktrees
            .verify_association_absence(&self.data, &self.file, absence, control)
    }

    /// Checks the original complete binding scope under this same held lock.
    #[cfg(target_os = "linux")]
    pub(super) fn verify_scope(
        &self,
        scope: &mut super::scope::ScopeVerification<'_>,
        control: crate::filesystem::identity::native::control::VerificationControl<'_>,
    ) -> Result<(), super::scope::ScopeError> {
        control.checkpoint().map_err(PrivateError::from)?;
        scope.require_owner(self)?;
        self.worktrees
            .verify_scope(&self.data, &self.file, scope, control)
    }

    /// Checks the complete original rules-lock owner beneath this same binding lock.
    #[cfg(target_os = "linux")]
    pub(super) fn verify_rules_scope(
        &self,
        rules: &mut super::scope::rules_lock::RulesVerification<'_>,
        control: crate::filesystem::identity::native::control::VerificationControl<'_>,
    ) -> Result<(), super::scope::rules_lock::RulesLockError> {
        control
            .checkpoint()
            .map_err(PrivateError::from)
            .map_err(super::scope::ScopeError::from)?;
        rules.require_owner(self)?;
        self.worktrees
            .verify_rules_scope(&self.data, &self.file, rules, control)
    }

    /// Checks all four original source observations under this same original held lock.
    #[cfg(target_os = "linux")]
    pub(super) fn verify_source_set(
        &self,
        sources: &mut super::scope::rules_lock::sources::frame::SourceVerification<'_>,
        control: crate::filesystem::identity::native::control::VerificationControl<'_>,
    ) -> Result<(), super::scope::rules_lock::sources::SourcesError> {
        control
            .checkpoint()
            .map_err(PrivateError::from)
            .map_err(super::scope::ScopeError::from)
            .map_err(super::scope::rules_lock::RulesLockError::from)?;
        sources.require_owner(self)?;
        self.worktrees
            .verify_source_set(&self.data, &self.file, sources, control)
    }

    /// Checks the complete source owner and the exact original ancestor request in one cut.
    #[cfg(target_os = "linux")]
    pub(super) fn verify_source_plan(
        &self,
        sources: &mut super::scope::rules_lock::sources::frame::SourceVerification<'_>,
        plan: &super::scope::rules_lock::sources::durability::rules::SourceAncestorPlan<'_>,
        control: crate::filesystem::identity::native::control::VerificationControl<'_>,
    ) -> Result<(), super::scope::rules_lock::sources::SourcesError> {
        control
            .checkpoint()
            .map_err(PrivateError::from)
            .map_err(super::scope::ScopeError::from)
            .map_err(super::scope::rules_lock::RulesLockError::from)?;
        sources.require_owner(self)?;
        plan.require_owner(sources)?;
        self.worktrees
            .verify_source_plan(&self.data, &self.file, sources, Some(plan), control)
    }

    /// Compares original held root pairs within the scope's complete native frame.
    #[cfg(target_os = "linux")]
    pub(super) fn require_roots_within(
        &self,
        repository: &DirectoryIdentity,
        worktree: &DirectoryIdentity,
        checked: &crate::filesystem::identity::native::graph::CheckedDirectories<'_, '_>,
    ) -> Result<(), BindingLockError> {
        use cap_fs_ext::MetadataExt as _;
        let outside = self.file.parent().outside();
        let pairs = [
            (outside.repository.as_ref(), repository),
            (outside.worktree.as_ref(), worktree),
        ];
        for (original, selected) in pairs {
            checked
                .require(&original.native)
                .map_err(PrivateFileError::from)?;
            checked
                .require(&selected.native)
                .map_err(PrivateFileError::from)?;
        }
        if outside.repository.recorded_path() != repository.recorded_path()
            || outside.worktree.recorded_path() != worktree.recorded_path()
        {
            return Err(BindingLockError::WrongRoots);
        }
        for (original, selected) in pairs {
            let original = checked.controls().query_owner(|| {
                original
                    .directory()
                    .0
                    .dir_metadata()
                    .map_err(PrivateFileError::Io)
            })?;
            let selected = checked.controls().query_owner(|| {
                selected
                    .directory()
                    .0
                    .dir_metadata()
                    .map_err(PrivateFileError::Io)
            })?;
            if original.dev() != selected.dev() || original.ino() != selected.ino() {
                return Err(BindingLockError::WrongRoots);
            }
        }
        Ok(())
    }

    /// Requires the same named and held roots that established this lock's outside proof.
    pub(crate) fn require_roots(
        &self,
        repository: &DirectoryIdentity,
        worktree: &DirectoryIdentity,
    ) -> Result<(), BindingLockError> {
        self.recheck()?;
        repository.recheck().map_err(PrivateFileError::from)?;
        worktree.recheck().map_err(PrivateFileError::from)?;
        let outside = self.file.parent().outside();
        if outside.repository.recorded_path() != repository.recorded_path()
            || outside.worktree.recorded_path() != worktree.recorded_path()
            || !same_directory(outside.repository.directory(), repository.directory())
                .map_err(PrivateFileError::from)?
            || !same_directory(outside.worktree.directory(), worktree.directory())
                .map_err(PrivateFileError::from)?
        {
            return Err(BindingLockError::WrongRoots);
        }
        repository.recheck().map_err(PrivateFileError::from)?;
        worktree.recheck().map_err(PrivateFileError::from)?;
        self.recheck()
    }

    /// Rechecks the original lock name/object, private namespaces and outside roots.
    pub(crate) fn recheck(&self) -> Result<(), BindingLockError> {
        #[cfg(target_os = "linux")]
        {
            self.recheck_controlled(
                crate::filesystem::identity::native::control::VerificationControl::unbounded(),
            )
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.data.recheck().map_err(PrivateError::from)?;
            self.worktrees.recheck()?;
            self.file.recheck()?;
            Ok(())
        }
    }

    #[cfg(target_os = "linux")]
    fn recheck_controlled(
        &self,
        control: crate::filesystem::identity::native::control::VerificationControl<'_>,
    ) -> Result<(), BindingLockError> {
        self.worktrees
            .verify_binding_lock(&self.data, &self.file, control)
    }

    /// Synchronizes the lock and both complete namespace ancestor chains on every call.
    ///
    /// This also applies to reused visible locks; acquisition alone proves no durability.
    pub(crate) fn sync_durable(&self) -> Result<(), BindingLockError> {
        self.sync_with(PrivateFile::sync_all, PrivateDirectory::sync_ancestors)
    }

    fn sync_with(
        &self,
        synchronize_file: impl FnOnce(&PrivateFile) -> Result<(), PrivateFileError>,
        mut synchronize_parents: impl FnMut(&PrivateDirectory) -> Result<(), PrivateError>,
    ) -> Result<(), BindingLockError> {
        self.recheck()?;
        synchronize_file(&self.file)?;
        self.recheck()?;
        synchronize_parents(self.file.parent())?;
        self.recheck()?;
        synchronize_parents(&self.worktrees)?;
        self.recheck()
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
#[cfg(all(test, target_os = "macos"))]
mod unsupported;
