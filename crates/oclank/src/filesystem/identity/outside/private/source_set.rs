//! One source owner closes original scope, rules and Project dependencies around all four inputs.

use super::{CheckedPrivateDirectory, PrivateDirectory, PrivateError, VerificationControl};
use crate::filesystem::identity::outside::OutsideDirectory;
use crate::filesystem::identity::outside::association::AssociationError;
use crate::filesystem::identity::outside::binding_file::protected::ProtectedSnapshotError;
use crate::filesystem::identity::outside::binding_lock::BindingLockError;
use crate::filesystem::identity::outside::private_file::PrivateFile;
use crate::filesystem::identity::outside::scope::rules_lock::RulesLockError;
use crate::filesystem::identity::outside::scope::rules_lock::sources::{
    SourcesError, durability::rules::SourceAncestorPlan, frame::SourceVerification,
};
use crate::filesystem::identity::outside::scope::{ScopeError, frame::ScopeRoot};
use crate::filesystem::identity::project_source::ProjectSourceError;

struct SourceFrameError(SourcesError);

impl From<PrivateError> for SourceFrameError {
    fn from(error: PrivateError) -> Self {
        Self(RulesLockError::Scope(error.into()).into())
    }
}
impl From<ScopeError> for SourceFrameError {
    fn from(error: ScopeError) -> Self {
        Self(RulesLockError::from(error).into())
    }
}
impl From<RulesLockError> for SourceFrameError {
    fn from(error: RulesLockError) -> Self {
        Self(error.into())
    }
}
impl From<SourcesError> for SourceFrameError {
    fn from(error: SourcesError) -> Self {
        Self(error)
    }
}

impl PrivateDirectory {
    /// Checks all retained source, scope and namespace originals before returning any success.
    pub(in crate::filesystem::identity::outside) fn verify_source_set(
        &self,
        data: &OutsideDirectory,
        binding_lock: &PrivateFile,
        sources: &mut SourceVerification<'_>,
        control: VerificationControl<'_>,
    ) -> Result<(), SourcesError> {
        self.verify_source_plan(data, binding_lock, sources, None, control)
    }

    /// Closes the same complete source owner together with one original ancestor-sync request.
    pub(in crate::filesystem::identity::outside) fn verify_source_plan(
        &self,
        data: &OutsideDirectory,
        binding_lock: &PrivateFile,
        sources: &mut SourceVerification<'_>,
        plan: Option<&SourceAncestorPlan<'_>>,
        control: VerificationControl<'_>,
    ) -> Result<(), SourcesError> {
        let binding_parent = self
            .binding_lock_parent(binding_lock)
            .map_err(ScopeError::from)
            .map_err(RulesLockError::from)?;
        let scope_roots = sources.rules.scope_roots().map_err(RulesLockError::from)?;
        let rules_directory = sources.rules.directory();
        let rules_file = sources.rules.file();
        let namespaces = rules_directory
            .original_namespaces()
            .map_err(RulesLockError::from)?;
        let project_parent = sources.project_parent();
        let mut mismatch = None;
        let rules_root_count = namespaces
            .iter()
            .flat_map(|namespace| namespace.outside.dependencies())
            .count();
        self.verify_native_routed(
            &[data],
            scope_roots
                .iter()
                .map(ScopeRoot::directory)
                .chain(
                    namespaces
                        .iter()
                        .flat_map(|namespace| namespace.outside.dependencies()),
                )
                .chain(std::iter::once(project_parent))
                .chain(plan.into_iter().flat_map(SourceAncestorPlan::dependencies)),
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
                let scope_equal = sources
                    .rules
                    .recheck_scope_within(checked.native(), checked)?;
                if scope_equal {
                    let private_rules =
                        CheckedPrivateDirectory::new(rules_directory, checked.native());
                    rules_file
                        .recheck_within(&private_rules)
                        .map_err(RulesLockError::from)?;
                    mismatch = sources.recheck_within(checked.native(), &private_rules)?;
                } else {
                    mismatch = Some(
                        RulesLockError::Scope(
                            AssociationError::from(ProtectedSnapshotError::Changed).into(),
                        )
                        .into(),
                    );
                }
                binding_lock
                    .recheck_within(&bindings)
                    .map_err(BindingLockError::from)
                    .map_err(ScopeError::from)?;
                if let Some(plan) = plan {
                    plan.recheck_within(checked.native())?;
                }
                for namespace in namespaces.iter().rev() {
                    namespace
                        .check_closing_within(checked.native())
                        .map_err(RulesLockError::Directory)?;
                }
                Ok(())
            },
            |additional, error| {
                SourceFrameError(match additional {
                    Some(index) if index == scope_roots.len() + rules_root_count => {
                        SourcesError::Project(ProjectSourceError::Identity(error))
                    }
                    Some(index) if index > scope_roots.len() + rules_root_count => match plan {
                        Some(plan) => SourcesError::Lock(plan.native_error(error)),
                        None => RulesLockError::Scope(PrivateError::from(error).into()).into(),
                    },
                    Some(index) => match scope_roots.get(index) {
                        Some(root) => RulesLockError::Scope(root.failure(error)).into(),
                        None => RulesLockError::Directory(PrivateError::from(error)).into(),
                    },
                    None => RulesLockError::Scope(PrivateError::from(error).into()).into(),
                })
            },
        )
        .map_err(|error: SourceFrameError| error.0)?;
        if let Some(error) = mismatch {
            return Err(error);
        }
        Ok(())
    }
}
