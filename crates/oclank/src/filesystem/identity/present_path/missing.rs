//! Missing literal observations require an absent original component after every alias target resolves.

use std::ffi::OsStr;
use std::path::Path;
use std::time::Instant;

use oclank_core::permissions::LiteralCommandSelector;
use rustix::fs::FileType;
use tokio_util::sync::CancellationToken;

use super::{
    Collector, EntryError, KernelTarget, KernelTargetError, NativeComponent, NativePathError,
    PathRemainders, PresentPathError, Procfs, SelectedComponent, checkpoint,
};
use crate::filesystem::identity::entry::missing::MissingEntry;
use crate::filesystem::identity::native_path::remainders::PathOrigin;

mod frame;

/// Missing-path errors never convert broken aliases or failed metadata into inactivity.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum MissingPathError {
    #[error("literal executable path is no longer missing")]
    Changed,
    #[error("literal executable alias target is unresolved")]
    BrokenLink,
    #[error("missing literal observation failed: {0}")]
    Native(#[from] PresentPathError),
}

/// An exact intended literal, retained aliases and positively missing original ordinary component.
///
/// No canonical missing filename, installation profile, source projection or creation baseline
/// is supplied. The unresolved suffix borrows the unchanged validated original spelling.
pub(crate) struct MissingPath<'source, 'kernel> {
    source: LiteralCommandSelector<'source>,
    kernel: &'kernel Procfs,
    graph: Collector<'kernel>,
    missing: MissingEntry,
    suffix: &'source str,
}

impl<'source, 'kernel> MissingPath<'source, 'kernel> {
    /// Proves ordinary absence only after the original whole lookup reports initial missing input.
    pub(crate) fn open(
        source: LiteralCommandSelector<'source>,
        kernel: &'kernel Procfs,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Self, MissingPathError> {
        Self::open_with(source, kernel, deadline, cancel, || {})
    }

    fn open_with(
        source: LiteralCommandSelector<'source>,
        kernel: &'kernel Procfs,
        deadline: Instant,
        cancel: &CancellationToken,
        after_collection: impl FnOnce(),
    ) -> Result<Self, MissingPathError> {
        require_source_missing(source, kernel, deadline, cancel)?;
        let mut graph = Collector::new(
            kernel,
            super::VerificationControl::bounded(deadline, cancel),
        )?;
        let (missing, suffix) = graph.walk_missing(source, deadline, cancel)?;
        let selected = Self {
            source,
            kernel,
            graph,
            missing,
            suffix,
        };
        after_collection();
        selected.recheck(deadline, cancel)?;
        Ok(selected)
    }

    /// Uses exact catalog directory recipes while retaining this literal's own absence facts.
    pub(super) fn open_in_catalog(
        source: LiteralCommandSelector<'source>,
        selections: &mut super::selections::CatalogSelections<'kernel>,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Self, MissingPathError> {
        let kernel = selections.kernel();
        require_source_missing(source, kernel, deadline, cancel)?;
        let mut graph =
            selections.collector(super::VerificationControl::bounded(deadline, cancel))?;
        let (missing, suffix) = graph.walk_missing_selected(
            source,
            deadline,
            cancel,
            |collector, component, control| selections.select_step(collector, component, control),
        )?;
        let selected = Self {
            source,
            kernel,
            graph,
            missing,
            suffix,
        };
        selected.recheck(deadline, cancel)?;
        Ok(selected)
    }

    /// Borrows original selections for the separate installation metadata observation.
    pub(super) const fn graph(&self) -> &Collector<'kernel> {
        &self.graph
    }

    /// Returns the supplied intended spelling, never a guessed canonical missing name.
    pub(crate) const fn source(&self) -> LiteralCommandSelector<'source> {
        self.source
    }

    /// Borrows the checked existing parent, without appending speculative missing components.
    pub(crate) fn existing_parent(&self) -> &Path {
        self.graph.current.canonical_path()
    }

    /// Borrows the original absent ordinary component under the retained parent.
    pub(crate) fn missing_name(&self) -> &OsStr {
        self.missing.name()
    }

    /// Borrows components after the missing name, without a leading separator; empty means final.
    pub(crate) const fn unresolved_suffix(&self) -> &'source str {
        self.suffix
    }

    /// Requires every original alias, parent and missing component to remain unchanged.
    pub(crate) fn recheck(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), MissingPathError> {
        self.kernel.recheck_missing_path(
            self,
            crate::filesystem::identity::native::control::VerificationControl::bounded(
                deadline, cancel,
            ),
        )
    }
}

impl<'kernel> Collector<'kernel> {
    fn walk_missing<'source>(
        &mut self,
        source: LiteralCommandSelector<'source>,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(MissingEntry, &'source str), MissingPathError> {
        self.walk_missing_selected(source, deadline, cancel, Self::select_step_controlled)
    }

    fn walk_missing_selected<'source>(
        &mut self,
        source: LiteralCommandSelector<'source>,
        deadline: Instant,
        cancel: &CancellationToken,
        mut select: impl FnMut(
            &mut Self,
            NativeComponent<'_>,
            super::VerificationControl<'_>,
        ) -> Result<Option<SelectedComponent<'kernel>>, PresentPathError>,
    ) -> Result<(MissingEntry, &'source str), MissingPathError> {
        let mut pending =
            PathRemainders::new(OsStr::new(source.as_str())).map_err(PresentPathError::from)?;
        let mut suffix = source
            .as_str()
            .strip_prefix('/')
            .ok_or(PresentPathError::Spelling(NativePathError::Invalid))?;
        loop {
            checkpoint(deadline, cancel)?;
            let step = pending.next_step().ok_or(MissingPathError::Changed)?;
            if step.origin == PathOrigin::Original
                && matches!(step.component, NativeComponent::Name(_))
            {
                suffix = suffix.split_once('/').map_or("", |(_, rest)| rest);
            }
            let selected = select(
                self,
                step.component,
                super::VerificationControl::bounded(deadline, cancel),
            );
            let entry = match (selected, step.component, step.origin) {
                (
                    Err(PresentPathError::Entry(EntryError::ChildMissing)),
                    NativeComponent::Name(name),
                    PathOrigin::Original,
                ) => {
                    let missing = self
                        .current
                        .select_missing_entry(name, deadline, cancel)
                        .map_err(PresentPathError::from)?;
                    return Ok((missing, suffix));
                }
                (
                    Err(PresentPathError::Entry(EntryError::ChildMissing)),
                    NativeComponent::Name(_),
                    PathOrigin::LinkTarget,
                ) => return Err(MissingPathError::BrokenLink),
                (other, _, _) => match other? {
                    Some(entry) => entry,
                    None => continue,
                },
            };
            match entry {
                SelectedComponent::Directory(directory) => {
                    if !pending.has_more() {
                        return Err(MissingPathError::Changed);
                    }
                    self.continue_directory(directory)?;
                }
                SelectedComponent::Leaf(leaf) => {
                    let entry = leaf.into_entry();
                    if entry.kind() != FileType::Symlink {
                        return Err(PresentPathError::WrongKind.into());
                    }
                    self.follow_link(entry, &mut pending, deadline, cancel)?;
                }
            }
        }
    }
}

fn require_source_missing(
    source: LiteralCommandSelector<'_>,
    kernel: &Procfs,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<(), MissingPathError> {
    require_source_missing_with(source, kernel, deadline, cancel, || {})
}

fn require_source_missing_with(
    source: LiteralCommandSelector<'_>,
    kernel: &Procfs,
    deadline: Instant,
    cancel: &CancellationToken,
    after_lookup: impl FnOnce(),
) -> Result<(), MissingPathError> {
    let selected = KernelTarget::open(Path::new(source.as_str()), kernel, deadline, cancel);
    after_lookup();
    match selected {
        Err(KernelTargetError::SourceMissing) => {
            checkpoint(deadline, cancel).map_err(MissingPathError::from)
        }
        Err(error) => Err(PresentPathError::from(error).into()),
        Ok(_) => Err(MissingPathError::Changed),
    }
}

#[cfg(test)]
mod tests;
