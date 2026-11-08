//! Repository rules locks retain their private namespace under the original binding scope.

use std::ffi::OsStr;
use std::fs::{File, TryLockError};
use std::io;
use std::sync::Arc;

use super::{BindingScope, ScopeError};
use crate::filesystem::identity::outside::private::{PrivateDirectory, PrivateError};
use crate::filesystem::identity::outside::private_file::{PrivateFile, PrivateFileError};

/// The advisory access required by one source transaction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RulesAccess {
    Shared,
    Exclusive,
}

/// Why the original repository rules lock cannot support its source transaction.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RulesLockError {
    #[error(transparent)]
    Scope(#[from] ScopeError),
    #[error(transparent)]
    Directory(#[from] PrivateError),
    #[error(transparent)]
    File(#[from] PrivateFileError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("repository rules lock is busy")]
    LockBusy,
}

/// A named private shared/exclusive lock borrowing the already-held binding scope.
///
/// Source bodies, association eligibility and activation remain separate checks.
pub(crate) struct RulesLock<'scope, 'binding> {
    scope: &'scope mut BindingScope<'binding>,
    directory: Arc<PrivateDirectory>,
    file: PrivateFile,
    access: RulesAccess,
}

impl<'binding> BindingScope<'binding> {
    /// Acquires the exact main-repository lock without reading or changing its body.
    ///
    /// A shared transaction needing a write must release it and reacquire exclusively;
    /// neither lock is held across a user prompt.
    pub(crate) fn acquire_rules_lock(
        &mut self,
        access: RulesAccess,
    ) -> Result<RulesLock<'_, 'binding>, RulesLockError> {
        self.acquire_rules_with(access, |file, access| match access {
            RulesAccess::Shared => file.try_lock_shared(),
            RulesAccess::Exclusive => file.try_lock(),
        })
    }

    fn acquire_rules_with(
        &mut self,
        access: RulesAccess,
        lock: impl FnOnce(&File, RulesAccess) -> Result<(), TryLockError>,
    ) -> Result<RulesLock<'_, 'binding>, RulesLockError> {
        self.recheck()?;
        let directory = PrivateDirectory::create(
            self.lock.data(),
            OsStr::new("rules"),
            self.lock.worktrees().principal(),
        )?;
        self.recheck()?;
        let name = format!("{}.lock", self.binding.repository_key().as_str());
        let file = match PrivateFile::open(&directory, OsStr::new(&name)) {
            Err(PrivateFileError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                self.recheck()?;
                PrivateFile::create_new(&directory, OsStr::new(&name))?
            }
            result => result?,
        };
        let mut selected = RulesLock {
            scope: self,
            directory,
            file,
            access,
        };
        selected.recheck()?;
        lock(selected.file.file(), access).map_err(|error| match error {
            TryLockError::WouldBlock => RulesLockError::LockBusy,
            TryLockError::Error(error) => RulesLockError::Io(error),
        })?;
        selected.recheck()?;
        Ok(selected)
    }
}

impl<'binding> RulesLock<'_, 'binding> {
    /// Borrows the original namespace after repeating its scope and lock proof.
    pub(crate) fn namespace(&mut self) -> Result<&Arc<PrivateDirectory>, RulesLockError> {
        self.recheck()?;
        Ok(&self.directory)
    }

    /// Reports the access acquired on this same original file.
    pub(crate) fn access(&mut self) -> Result<RulesAccess, RulesLockError> {
        self.recheck()?;
        Ok(self.access)
    }

    /// Rechecks original binding observations, namespace protection and the named lock object.
    pub(crate) fn recheck(&mut self) -> Result<(), RulesLockError> {
        #[cfg(target_os = "linux")]
        {
            self.recheck_controlled(
                crate::filesystem::identity::native::control::VerificationControl::unbounded(),
            )
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.scope.recheck()?;
            self.directory.recheck()?;
            self.file.recheck()?;
            self.scope.recheck()?;
            Ok(())
        }
    }

    /// Repeats complete scope, checked rules-lock file and directory-ancestor durability.
    pub(crate) fn sync_durable(&mut self) -> Result<(), RulesLockError> {
        self.sync_with(
            BindingScope::sync_durable,
            PrivateFile::sync_all,
            PrivateDirectory::sync_ancestors,
        )
    }

    fn sync_with(
        &mut self,
        scope: impl FnOnce(&mut BindingScope<'binding>) -> Result<(), ScopeError>,
        file: impl FnOnce(&PrivateFile) -> Result<(), PrivateFileError>,
        parents: impl FnOnce(&PrivateDirectory) -> Result<(), PrivateError>,
    ) -> Result<(), RulesLockError> {
        self.recheck()?;
        scope(self.scope)?;
        self.recheck()?;
        file(&self.file)?;
        self.recheck()?;
        parents(&self.directory)?;
        self.recheck()
    }
}

pub(crate) mod sources;

#[cfg(all(test, target_os = "linux"))]
mod tests;

#[cfg(target_os = "linux")]
mod frame;
#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity::outside) use frame::RulesVerification;
