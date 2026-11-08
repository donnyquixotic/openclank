//! Source-owned rules durability repeats the original native sync order with complete per-effect cuts.

use super::super::SourceKind as TrustedKind;
use super::super::frame::SourceVerification;
use super::super::{Observations, RulesLock, SourceSet, SourcesError};
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::native::selection_walk::ancestors::OutsideAncestorPlan;
use crate::filesystem::identity::native::{
    NativeDirectory, control::VerificationControl, graph::CheckedDirectories,
    sync_directory_controlled,
};
use crate::filesystem::identity::outside::association::AssociationError;
use crate::filesystem::identity::outside::binding_file::protected::ProtectedSnapshotError;
use crate::filesystem::identity::outside::binding_lock::BindingLockError;
use crate::filesystem::identity::outside::private::{PrivateDirectory, PrivateError};
use crate::filesystem::identity::outside::private_file::PrivateFileError;
use crate::filesystem::identity::outside::scope::ScopeError;
use crate::filesystem::identity::outside::scope::rules_lock::RulesLockError;
use std::fs::File;
use std::io;

/// Native sync failures keep their old seam; complete-source guard failures keep their source kind.
#[derive(Debug)]
pub(in crate::filesystem::identity::outside::scope::rules_lock::sources) enum RulesDurabilityError {
    Sources(SourcesError),
    Native(RulesLockError),
}

impl From<SourcesError> for RulesDurabilityError {
    fn from(error: SourcesError) -> Self {
        Self::Sources(error)
    }
}

impl From<RulesDurabilityError> for SourcesError {
    fn from(error: RulesDurabilityError) -> Self {
        match error {
            RulesDurabilityError::Sources(error) => error,
            RulesDurabilityError::Native(error) => Self::Lock(error),
        }
    }
}

#[derive(Clone, Copy)]
enum FileTarget {
    Association(usize),
    Binding(BindingOwner),
    Rules,
}

#[derive(Clone, Copy)]
pub(super) enum ParentTarget {
    Association,
    Binding(BindingOwner),
    Worktrees(BindingOwner),
    Rules,
    Trusted(usize),
}

#[derive(Clone, Copy)]
pub(super) enum BindingOwner {
    Association,
    Scope,
}

impl BindingOwner {
    fn failure(self, error: BindingLockError) -> RulesLockError {
        match self {
            Self::Association => ScopeError::Association(AssociationError::Lock(error)).into(),
            Self::Scope => ScopeError::Lock(error).into(),
        }
    }
}

/// One exact original source-owned parent request; no completed native proof is retained.
pub(in crate::filesystem::identity::outside) struct SourceAncestorPlan<'owner> {
    owner: &'owner PrivateDirectory,
    target: ParentTarget,
    plan: OutsideAncestorPlan<'owner>,
}

impl SourceSet<'_, '_, '_> {
    /// Synchronizes the original rules context and permanently invalidates this set on any failure.
    pub(in crate::filesystem::identity::outside::scope::rules_lock::sources) fn sync_rules(
        &mut self,
        control: VerificationControl<'_>,
    ) -> Result<(), RulesDurabilityError> {
        let mut originals = self.observations.take().ok_or(SourcesError::Invalidated)?;
        originals.sync_rules(self.lock, control)?;
        self.observations = Some(originals);
        Ok(())
    }
}

impl Observations {
    /// Synchronizes original rules inputs; the enclosing transaction must discard them on failure.
    pub(in crate::filesystem::identity::outside::scope::rules_lock::sources) fn sync_rules(
        &mut self,
        lock: &mut RulesLock<'_, '_>,
        control: VerificationControl<'_>,
    ) -> Result<(), RulesDurabilityError> {
        self.verification(lock)?
            .sync_rules_with(control, File::sync_all, |directory| {
                sync_directory_controlled(directory.directory(), control)
            })
    }
}

impl SourceVerification<'_> {
    fn sync_rules_with(
        &mut self,
        control: VerificationControl<'_>,
        mut file_sync: impl FnMut(&File) -> io::Result<()>,
        mut directory_sync: impl FnMut(&NativeDirectory) -> Result<(), IdentityError>,
    ) -> Result<(), RulesDurabilityError> {
        self.recheck(control)?;
        for index in 0..self.rules.scope().observation_count() {
            if self.rules.scope().association_file(index).is_some() {
                self.sync_file(FileTarget::Association(index), control, &mut file_sync)?;
                self.sync_parents(ParentTarget::Association, control, &mut directory_sync)?;
                self.sync_binding(
                    BindingOwner::Association,
                    control,
                    &mut file_sync,
                    &mut directory_sync,
                )?;
            }
        }
        self.sync_binding(
            BindingOwner::Scope,
            control,
            &mut file_sync,
            &mut directory_sync,
        )?;
        self.sync_file(FileTarget::Rules, control, &mut file_sync)?;
        self.sync_parents(ParentTarget::Rules, control, &mut directory_sync)?;
        self.recheck(control)?;
        Ok(())
    }

    fn sync_binding(
        &mut self,
        owner: BindingOwner,
        control: VerificationControl<'_>,
        file_sync: &mut impl FnMut(&File) -> io::Result<()>,
        directory_sync: &mut impl FnMut(&NativeDirectory) -> Result<(), IdentityError>,
    ) -> Result<(), RulesDurabilityError> {
        self.sync_file(FileTarget::Binding(owner), control, file_sync)?;
        self.sync_parents(ParentTarget::Binding(owner), control, &mut *directory_sync)?;
        self.sync_parents(ParentTarget::Worktrees(owner), control, directory_sync)
    }

    fn sync_file(
        &mut self,
        target: FileTarget,
        control: VerificationControl<'_>,
        mut synchronize: impl FnMut(&File) -> io::Result<()>,
    ) -> Result<(), RulesDurabilityError> {
        self.recheck(control)?;
        let file = match target {
            FileTarget::Association(index) => self
                .rules
                .scope()
                .association_file(index)
                .ok_or_else(|| {
                    RulesDurabilityError::Native(target.failure(IdentityError::Changed))
                })?
                .file(),
            FileTarget::Binding(_) => self.rules.binding_lock().original_file().file(),
            FileTarget::Rules => self.rules.file().file(),
        };
        control
            .query(|| synchronize(file))
            .map_err(|error| RulesDurabilityError::Native(target.failure(error)))?;
        self.recheck(control)?;
        Ok(())
    }

    pub(super) fn sync_parents(
        &mut self,
        target: ParentTarget,
        control: VerificationControl<'_>,
        mut synchronize: impl FnMut(&NativeDirectory) -> Result<(), IdentityError>,
    ) -> Result<(), RulesDurabilityError> {
        self.recheck(control)?;
        let owner = target.owner(self);
        let plan = OutsideAncestorPlan::collect_pending(owner.outside(), control)
            .map_err(|error| target.failure(PrivateError::from(error)))?;
        let plan = SourceAncestorPlan {
            owner,
            target,
            plan,
        };
        self.check_plan(&plan, control)?;
        for directory in plan.plan.directories() {
            self.check_plan(&plan, control)?;
            control
                .checkpoint()
                .map_err(|error| plan.target.failure(error.into()))?;
            synchronize(directory).map_err(|error| plan.target.failure(error.into()))?;
            control
                .checkpoint()
                .map_err(|error| plan.target.failure(error.into()))?;
            self.check_plan(&plan, control)?;
        }
        self.check_plan(&plan, control)?;
        Ok(())
    }

    fn check_plan(
        &mut self,
        plan: &SourceAncestorPlan<'_>,
        control: VerificationControl<'_>,
    ) -> Result<(), SourcesError> {
        self.rules
            .binding_lock()
            .verify_source_plan(self, plan, control)
    }
}

impl ParentTarget {
    fn owner<'observations>(
        self,
        sources: &SourceVerification<'observations>,
    ) -> &'observations PrivateDirectory {
        match self {
            Self::Rules => sources.rules.directory(),
            Self::Trusted(index) => sources.trusted[index].1.original_parent(),
            Self::Binding(_) => sources.rules.binding_lock().original_file().parent(),
            Self::Association | Self::Worktrees(_) => sources.rules.binding_lock().worktrees(),
        }
    }

    fn failure(self, error: PrivateError) -> RulesDurabilityError {
        let error = match self {
            Self::Trusted(index) => {
                let kind = [
                    TrustedKind::Global,
                    TrustedKind::Repository,
                    TrustedKind::Baseline,
                ][index];
                return SourcesError::Trusted {
                    kind,
                    source: error.into(),
                }
                .into();
            }
            Self::Association => ScopeError::Association(AssociationError::Snapshot(
                ProtectedSnapshotError::Directory(error),
            ))
            .into(),
            Self::Binding(owner) | Self::Worktrees(owner) => {
                owner.failure(BindingLockError::Directory(error))
            }
            Self::Rules => RulesLockError::Directory(error),
        };
        RulesDurabilityError::Native(error)
    }
}

impl FileTarget {
    fn failure(self, error: IdentityError) -> RulesLockError {
        let error = match error {
            IdentityError::Io(error) => PrivateFileError::Io(error),
            error => PrivateFileError::Identity(error),
        };
        match self {
            Self::Association(_) => ScopeError::Association(AssociationError::Snapshot(
                ProtectedSnapshotError::File(error),
            ))
            .into(),
            Self::Binding(owner) => owner.failure(BindingLockError::File(error)),
            Self::Rules => RulesLockError::File(error),
        }
    }
}

impl SourceAncestorPlan<'_> {
    /// Requires this request's exact original parent role before any native work.
    pub(in crate::filesystem::identity::outside) fn require_owner(
        &self,
        sources: &SourceVerification<'_>,
    ) -> Result<(), SourcesError> {
        if !std::ptr::eq(self.owner, self.target.owner(sources)) {
            return Err(self.native_error(IdentityError::Changed));
        }
        self.plan
            .require_owner(self.owner)
            .map_err(|error| self.target.failure(error))?;
        Ok(())
    }

    /// Borrows the complete retained request graph without checking or selecting a new ancestor.
    pub(in crate::filesystem::identity::outside) fn dependencies(
        &self,
    ) -> impl Iterator<Item = &NativeDirectory> {
        self.plan.dependencies()
    }

    /// Checks the original physical plan inside the same complete source-owner frame.
    pub(in crate::filesystem::identity::outside) fn recheck_within(
        &self,
        checked: &CheckedDirectories<'_, '_>,
    ) -> Result<(), SourcesError> {
        self.plan
            .recheck_within(checked)
            .map_err(|error| self.target.failure(error.into()).into())
    }

    /// Routes failed-cut native data through the request's original durability component.
    pub(in crate::filesystem::identity::outside) fn native_error(
        &self,
        error: IdentityError,
    ) -> SourcesError {
        self.target.failure(error.into()).into()
    }
}

#[cfg(test)]
mod tests;
