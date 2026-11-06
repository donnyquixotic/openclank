//! Root context combines original native origins and physical ancestry without content authority.

use std::ops::ControlFlow;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use oclank_core::permissions::matches_builtin_secret_name;
use tokio_util::sync::CancellationToken;

use super::mount_ancestors::namespace::NamespaceAncestors;
use super::mount_ancestors::{MountAncestorError, checkpoint};
use super::name_profile::directory_mount_controlled;
use super::native::NativeDirectory;
use super::native::control::VerificationControl;
use super::native::same_directory_controlled;
use super::outside::context_origins::ContextOrigins;

pub(crate) mod descendants;

/// Native identity, ancestry, resource and cancellation failures prevent a contextual verdict.
pub(crate) type ContextError = MountAncestorError;

/// A root's mandatory contextual floor; neither variant supplies source or tool authority.
pub(crate) enum RootContext {
    Excluded,
    NotExcluded(ContextObservation),
}

/// Original supported metadata for a non-excluded root; descendants require their own checks.
pub(crate) struct ContextObservation {
    origins: ContextOrigins,
    /// Retains the early data check's original physical parent selections.
    namespace_root: Arc<NativeDirectory>,
    ancestors: NamespaceAncestors,
    inside_repository: bool,
}

impl RootContext {
    /// Classifies original data ancestry, outside-repository `.oclank` and fixed secret names.
    pub(crate) fn observe(
        origins: ContextOrigins,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Self, ContextError> {
        Self::observe_controlled(
            origins,
            deadline,
            cancel,
            VerificationControl::bounded(deadline, cancel),
        )
    }

    fn observe_controlled(
        origins: ContextOrigins,
        deadline: Instant,
        cancel: &CancellationToken,
        control: VerificationControl<'_>,
    ) -> Result<Self, ContextError> {
        checkpoint(deadline, cancel)?;
        control.checkpoint()?;
        origins.recheck_controlled(control)?;
        let data = data_ancestor(&origins.worktree().native, origins.data(), control)?;
        origins.recheck_controlled(control)?;
        checkpoint(deadline, cancel)?;
        let namespace_root = match data {
            ControlFlow::Break(()) => return Ok(Self::Excluded),
            ControlFlow::Continue(root) => root,
        };
        let ancestors =
            NamespaceAncestors::observe(Arc::clone(origins.worktree()), deadline, cancel)?;
        require_namespace_root(&namespace_root, &ancestors, control)?;
        let classification = classify(&origins, &ancestors, control)?;
        recheck_metadata_controlled(
            &origins,
            &namespace_root,
            &ancestors,
            deadline,
            cancel,
            control,
        )?;
        Ok(match classification {
            ControlFlow::Break(()) => Self::Excluded,
            ControlFlow::Continue(inside_repository) => Self::NotExcluded(ContextObservation {
                origins,
                namespace_root,
                ancestors,
                inside_repository,
            }),
        })
    }
}

impl ContextObservation {
    /// Borrows the same original roots used to classify this worktree.
    pub(crate) const fn origins(&self) -> &ContextOrigins {
        &self.origins
    }

    /// Reports whether the original worktree is R itself or physically below R.
    pub(crate) const fn worktree_inside_repository(&self) -> bool {
        self.inside_repository
    }

    /// Rechecks original origins, physical relationships and every participating current tuple.
    pub(crate) fn recheck(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), ContextError> {
        recheck_metadata(
            &self.origins,
            &self.namespace_root,
            &self.ancestors,
            deadline,
            cancel,
        )
    }
}

fn data_ancestor(
    worktree: &Arc<NativeDirectory>,
    data: &NativeDirectory,
    control: VerificationControl<'_>,
) -> Result<ControlFlow<(), Arc<NativeDirectory>>, ContextError> {
    control.checkpoint()?;
    data.recheck_controlled(control)?;
    let mut current = Arc::clone(worktree);
    loop {
        control.checkpoint()?;
        current.recheck_controlled(control)?;
        if same_directory_controlled(current.directory(), data.directory(), control)? {
            data.recheck_controlled(control)?;
            current.recheck_controlled(control)?;
            control.checkpoint()?;
            return Ok(ControlFlow::Break(()));
        }
        let Some(parent) = current.parent_controlled(control)? else {
            if current.canonical_path() != Path::new("/") {
                return Err(ContextError::Changed);
            }
            data.recheck_controlled(control)?;
            current.recheck_controlled(control)?;
            control.checkpoint()?;
            return Ok(ControlFlow::Continue(current));
        };
        current = parent;
    }
}

fn classify(
    origins: &ContextOrigins,
    ancestors: &NamespaceAncestors,
    control: VerificationControl<'_>,
) -> Result<ControlFlow<(), bool>, ContextError> {
    let mut repository = None;
    for (index, held) in ancestors.directories().enumerate() {
        control.checkpoint()?;
        if same_directory_controlled(held.directory(), origins.repository().directory(), control)? {
            repository = Some(index);
            break;
        }
    }
    for (index, held) in ancestors.directories().enumerate() {
        control.checkpoint()?;
        if same_directory_controlled(held.directory(), origins.data().directory(), control)?
            || (repository.is_none_or(|root| index > root)
                && held
                    .canonical_path()
                    .file_name()
                    .is_some_and(|name| name.as_encoded_bytes().eq_ignore_ascii_case(b".oclank")))
        {
            return Ok(ControlFlow::Break(()));
        }
    }
    // The proved physical edges establish the components of this exact native canonical path.
    if matches_builtin_secret_name(origins.worktree().native.canonical_path()) {
        return Ok(ControlFlow::Break(()));
    }
    Ok(ControlFlow::Continue(repository.is_some()))
}

fn require_namespace_root(
    root: &NativeDirectory,
    ancestors: &NamespaceAncestors,
    control: VerificationControl<'_>,
) -> Result<(), ContextError> {
    let last = ancestors
        .directories()
        .last()
        .ok_or(ContextError::Changed)?;
    if !same_directory_controlled(root.directory(), last.directory(), control)?
        || directory_mount_controlled(root, control)? != directory_mount_controlled(last, control)?
    {
        return Err(ContextError::Changed);
    }
    Ok(())
}

fn recheck_metadata(
    origins: &ContextOrigins,
    root: &NativeDirectory,
    ancestors: &NamespaceAncestors,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<(), ContextError> {
    recheck_metadata_controlled(
        origins,
        root,
        ancestors,
        deadline,
        cancel,
        VerificationControl::bounded(deadline, cancel),
    )
}

fn recheck_metadata_controlled(
    origins: &ContextOrigins,
    root: &NativeDirectory,
    ancestors: &NamespaceAncestors,
    deadline: Instant,
    cancel: &CancellationToken,
    control: VerificationControl<'_>,
) -> Result<(), ContextError> {
    checkpoint(deadline, cancel)?;
    control.checkpoint()?;
    origins.recheck_controlled(control)?;
    root.recheck_controlled(control)?;
    ancestors.recheck(deadline, cancel)?;
    require_namespace_root(root, ancestors, control)?;
    origins.recheck_controlled(control)?;
    root.recheck_controlled(control)?;
    checkpoint(deadline, cancel)
}

#[cfg(test)]
mod tests;
