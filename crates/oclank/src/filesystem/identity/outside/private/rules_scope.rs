//! One rules owner closes both original private contexts around original scope and named-file leaves.

use super::{CheckedPrivateDirectory, PrivateDirectory, PrivateError, VerificationControl};
use crate::filesystem::identity::outside::OutsideDirectory;
use crate::filesystem::identity::outside::association::AssociationError;
use crate::filesystem::identity::outside::binding_file::protected::ProtectedSnapshotError;
use crate::filesystem::identity::outside::binding_lock::BindingLockError;
use crate::filesystem::identity::outside::private_file::PrivateFile;
use crate::filesystem::identity::outside::scope::rules_lock::{RulesLockError, RulesVerification};
use crate::filesystem::identity::outside::scope::{ScopeError, frame::ScopeRoot};

struct RulesFrameError(RulesLockError);

impl From<PrivateError> for RulesFrameError {
    fn from(error: PrivateError) -> Self {
        Self(RulesLockError::Scope(error.into()))
    }
}

impl From<ScopeError> for RulesFrameError {
    fn from(error: ScopeError) -> Self {
        Self(error.into())
    }
}

impl From<RulesLockError> for RulesFrameError {
    fn from(error: RulesLockError) -> Self {
        Self(error)
    }
}

impl PrivateDirectory {
    /// Checks the original scope and rules private chains as one complete owning graph.
    pub(in crate::filesystem::identity::outside) fn verify_rules_scope(
        &self,
        data: &OutsideDirectory,
        binding_lock: &PrivateFile,
        rules: &mut RulesVerification<'_>,
        control: VerificationControl<'_>,
    ) -> Result<(), RulesLockError> {
        control
            .checkpoint()
            .map_err(PrivateError::from)
            .map_err(ScopeError::from)?;
        let binding_parent = self
            .binding_lock_parent(binding_lock)
            .map_err(ScopeError::from)?;
        let scope_roots = rules.scope_roots()?;
        let rules_directory = rules.directory();
        let rules_file = rules.file();
        let namespaces = rules_directory.original_namespaces()?;
        let mut equal = false;
        self.verify_native_routed(
            &[data],
            scope_roots.iter().map(ScopeRoot::directory).chain(
                namespaces
                    .iter()
                    .flat_map(|namespace| namespace.outside.dependencies()),
            ),
            control,
            |checked| {
                for namespace in &namespaces {
                    namespace
                        .check_opening_within(checked.native())
                        .map_err(RulesLockError::Directory)?;
                }
                let bindings = CheckedPrivateDirectory::new(binding_parent, checked.native());
                binding_lock
                    .recheck_within(&bindings)
                    .map_err(BindingLockError::from)
                    .map_err(ScopeError::from)?;
                equal = rules
                    .recheck_scope_within(checked.native(), checked)
                    .map_err(RulesLockError::from)?;
                if equal {
                    let private_rules =
                        CheckedPrivateDirectory::new(rules_directory, checked.native());
                    rules_file
                        .recheck_within(&private_rules)
                        .map_err(RulesLockError::from)?;
                }
                binding_lock
                    .recheck_within(&bindings)
                    .map_err(BindingLockError::from)
                    .map_err(ScopeError::from)?;
                for namespace in namespaces.iter().rev() {
                    namespace
                        .check_closing_within(checked.native())
                        .map_err(RulesLockError::Directory)?;
                }
                Ok(())
            },
            |additional, error| {
                RulesFrameError(match additional {
                    Some(index) => match scope_roots.get(index) {
                        Some(root) => RulesLockError::Scope(root.failure(error)),
                        None => RulesLockError::Directory(PrivateError::from(error)),
                    },
                    None => RulesLockError::Scope(PrivateError::from(error).into()),
                })
            },
        )
        .map_err(|error: RulesFrameError| error.0)?;
        if !equal {
            return Err(RulesLockError::Scope(
                AssociationError::from(ProtectedSnapshotError::Changed).into(),
            ));
        }
        Ok(())
    }
}
