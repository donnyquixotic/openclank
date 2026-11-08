//! Rules-lock verification borrows its complete original scope and independent private namespace inputs.

use super::{
    PrivateDirectory, PrivateFile, PrivateFileError, RulesLock, RulesLockError, ScopeError,
};
use crate::filesystem::identity::native::{control::VerificationControl, graph};
use crate::filesystem::identity::outside::binding_lock::BindingLock;
use crate::filesystem::identity::outside::private::{CheckedPrivateDirectory, PrivateError};
use crate::filesystem::identity::outside::scope::ScopeVerification;
use crate::filesystem::identity::outside::scope::frame::ScopeRoot;

/// Original rules-lock inputs with exclusive scope readers, never a completed check.
pub(in crate::filesystem::identity::outside) struct RulesVerification<'observations> {
    scope: ScopeVerification<'observations>,
    directory: &'observations PrivateDirectory,
    file: &'observations PrivateFile,
}

impl RulesLock<'_, '_> {
    /// Borrows disjoint original scope readers and original namespace/file selections.
    pub(super) fn verification(&mut self) -> Result<RulesVerification<'_>, RulesLockError> {
        Ok(RulesVerification {
            scope: self.scope.verification()?,
            directory: &self.directory,
            file: &self.file,
        })
    }

    /// Rechecks every original rules-lock dependency with the operation's actual controls.
    pub(super) fn recheck_controlled(
        &mut self,
        control: VerificationControl<'_>,
    ) -> Result<(), RulesLockError> {
        control
            .checkpoint()
            .map_err(PrivateError::from)
            .map_err(ScopeError::from)?;
        let mut inputs = self.verification()?;
        inputs
            .scope
            .binding_lock()
            .verify_rules_scope(&mut inputs, control)
    }
}

impl<'observations> RulesVerification<'observations> {
    /// Borrows the original held binding lock independently of exclusive scope readers.
    pub(in crate::filesystem::identity::outside) const fn binding_lock(
        &self,
    ) -> &'observations BindingLock {
        self.scope.binding_lock()
    }

    /// Borrows exclusive original scope inputs for the same complete source owner's sync sequence.
    pub(in crate::filesystem::identity::outside) const fn scope(
        &mut self,
    ) -> &mut ScopeVerification<'observations> {
        &mut self.scope
    }

    /// Requires exact original scope lock and named-file namespace before native work.
    pub(in crate::filesystem::identity::outside) fn require_owner(
        &mut self,
        lock: &BindingLock,
    ) -> Result<(), RulesLockError> {
        self.scope.require_owner(lock)?;
        if !std::ptr::eq(self.directory, self.file.parent().as_ref()) {
            return Err(PrivateFileError::Changed.into());
        }
        Ok(())
    }

    /// Borrows every original scope root and its failed-request component.
    pub(in crate::filesystem::identity::outside) fn scope_roots(
        &self,
    ) -> Result<Vec<ScopeRoot<'observations>>, ScopeError> {
        self.scope.original_directories()
    }

    /// Borrows the original rules namespace independently of exclusive scope readers.
    pub(in crate::filesystem::identity::outside) const fn directory(
        &self,
    ) -> &'observations PrivateDirectory {
        self.directory
    }

    /// Borrows the original opaque rules-lock file.
    pub(in crate::filesystem::identity::outside) const fn file(
        &self,
    ) -> &'observations PrivateFile {
        self.file
    }

    /// Checks original scope leaves before the rules file; byte mismatch still requires closing.
    pub(in crate::filesystem::identity::outside) fn recheck_scope_within(
        &mut self,
        native: &graph::CheckedDirectories<'_, '_>,
        private: &CheckedPrivateDirectory<'_, '_>,
    ) -> Result<bool, ScopeError> {
        self.scope.recheck_within(native, private)
    }
}

#[cfg(test)]
mod tests;
