//! An explicit first-contact assertion retains the selected tuple and native source names.

use std::path::Path;
use std::sync::Arc;

use oclank_core::permissions::RepositoryBinding;
use oclank_core::redact::Redactor;

use super::{BindingScope, ScopeError};
use crate::filesystem::identity::metadata::LocatorError;
use crate::filesystem::identity::outside::binding_lock::BindingLockError;
use crate::filesystem::identity::outside::source_names::SourceNames;
use crate::filesystem::identity::{DirectoryIdentity, IdentityError, same_directory};

/// Why an explicit repository assertion cannot support the current selection.
#[derive(Debug, thiserror::Error)]
pub(crate) enum AssertionError {
    #[error(transparent)]
    Scope(#[from] ScopeError),
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Lock(#[from] BindingLockError),
    #[error(transparent)]
    Locator(#[from] LocatorError),
    #[error("asserted main root does not match discovery")]
    WrongRoot,
    #[error("a fresh identity spelling contains a credential")]
    CredentialPath,
    #[error("the asserted tuple or source selection changed")]
    Changed,
}

/// Explicit scope consent only; source validation, immutable creation and durability remain required.
pub(crate) struct BindingAssertion {
    asserted: Arc<DirectoryIdentity>,
    binding: RepositoryBinding,
    sources: SourceNames,
}

impl BindingScope<'_> {
    /// Checks an explicitly supplied main root without overriding discovery or writing an association.
    pub(crate) fn assert_repository(
        &mut self,
        path: &Path,
        redactor: &Redactor,
    ) -> Result<BindingAssertion, AssertionError> {
        self.recheck()?;
        if redactor.finds_credential_bytes(path.as_os_str().as_encoded_bytes()) {
            return Err(AssertionError::CredentialPath);
        }
        let asserted = DirectoryIdentity::open(path)?;
        require_root(&asserted, self)?;
        require_clear(&asserted, self, redactor)?;
        let selected = BindingAssertion {
            asserted,
            binding: self.binding.clone(),
            sources: SourceNames::select(self.lock)?,
        };
        selected.require_current(self, redactor)?;
        Ok(selected)
    }
}

impl BindingAssertion {
    /// Revalidates after reacquiring locks; this value holds no binding or rules lock.
    pub(crate) fn require_current(
        &self,
        scope: &mut BindingScope<'_>,
        redactor: &Redactor,
    ) -> Result<(), AssertionError> {
        scope.recheck()?;
        require_root(&self.asserted, scope)?;
        require_clear(&self.asserted, scope, redactor)?;
        if self.binding != scope.binding || self.sources != SourceNames::select(scope.lock)? {
            return Err(AssertionError::Changed);
        }
        self.asserted.recheck()?;
        scope.recheck()?;
        Ok(())
    }
}

fn require_root(
    asserted: &DirectoryIdentity,
    scope: &BindingScope<'_>,
) -> Result<(), AssertionError> {
    asserted.recheck()?;
    let repository = scope.discovery.repository();
    if asserted.recorded_path() != repository.recorded_path()
        || !same_directory(asserted.directory(), repository.directory())?
    {
        return Err(AssertionError::WrongRoot);
    }
    asserted.recheck()?;
    Ok(())
}

fn require_clear(
    asserted: &DirectoryIdentity,
    scope: &BindingScope<'_>,
    redactor: &Redactor,
) -> Result<(), AssertionError> {
    for directory in [
        asserted,
        scope.discovery.invocation(),
        scope.discovery.repository(),
        scope.discovery.worktree(),
        scope.discovery.git(),
        scope.discovery.common(),
    ] {
        if redactor.finds_credential(directory.recorded_path())
            || directory.native.input_path().is_some_and(|path| {
                redactor.finds_credential_bytes(path.as_os_str().as_encoded_bytes())
            })
        {
            return Err(AssertionError::CredentialPath);
        }
    }
    for locator in scope.discovery.locators() {
        if redactor.finds_credential_bytes(locator.target()?.as_os_str().as_encoded_bytes()) {
            return Err(AssertionError::CredentialPath);
        }
    }
    Ok(())
}
