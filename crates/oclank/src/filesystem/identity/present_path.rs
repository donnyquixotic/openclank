//! Native executable path observations retain exact original aliases without installation authority.

use std::ffi::OsStr;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use oclank_core::permissions::LiteralCommandSelector;
use rustix::fs::FileType;
use tokio_util::sync::CancellationToken;

use super::entry::component::SelectedComponent;
use super::entry::{EntryError, SelectedEntry};
use super::kernel_target::{KernelTarget, KernelTargetError};
use super::native::NativeDirectory;
use super::native::control::VerificationControl;
use super::native_path::remainders::PathRemainders;
use super::native_path::{NativeComponent, NativePathError};
use super::procfs::Procfs;
use super::symlink::{SymlinkMetadata, SymlinkMetadataError};

mod frame;
pub(crate) mod missing;
mod selections;
pub(crate) mod system;

/// Fixed failures carry no supplied path or unscreened library error.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum PresentPathError {
    #[error("native executable path requires a final regular file")]
    WrongKind,
    #[error("native executable path storage is unavailable")]
    Storage,
    #[error("native executable path entry failed: {0}")]
    Entry(#[from] EntryError),
    #[error("native executable path endpoint failed: {0}")]
    Endpoint(#[from] KernelTargetError),
    #[error("native executable path link failed: {0}")]
    Link(#[from] SymlinkMetadataError),
    #[error("native executable path spelling failed: {0}")]
    Spelling(#[from] NativePathError),
}

impl From<super::IdentityError> for PresentPathError {
    fn from(error: super::IdentityError) -> Self {
        Self::Entry(error.into())
    }
}

struct ObservedLink<'kernel> {
    entry: SelectedEntry<'kernel>,
    metadata: SymlinkMetadata,
}

/// An original selector's present endpoint, directory identities and exact alias observations.
///
/// Directory anchors do not freeze unrelated contents. Namespace, protective metadata,
/// installation profiles, source projection and command authority remain separate obligations.
/// Missing initial lookups are errors and never supply an inactive or absent selector.
pub(crate) struct PresentPath<'source, 'kernel> {
    source: LiteralCommandSelector<'source>,
    graph: Collector<'kernel>,
    endpoint: KernelTarget<'kernel>,
    final_entry: SelectedEntry<'kernel>,
}

/// Retained original route metadata for its fixed invocation verification owner.
pub(super) struct Collector<'kernel> {
    kernel: &'kernel Procfs,
    root: Arc<NativeDirectory>,
    current: Arc<NativeDirectory>,
    directories: Vec<Arc<NativeDirectory>>,
    links: Vec<ObservedLink<'kernel>>,
}

impl<'source, 'kernel> PresentPath<'source, 'kernel> {
    /// Collects metadata-only native steps after the kernel has selected a present executable.
    pub(crate) fn open(
        source: LiteralCommandSelector<'source>,
        kernel: &'kernel Procfs,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Self, PresentPathError> {
        Self::open_with(source, kernel, deadline, cancel, || {})
    }

    fn open_with(
        source: LiteralCommandSelector<'source>,
        kernel: &'kernel Procfs,
        deadline: Instant,
        cancel: &CancellationToken,
        after_collection: impl FnOnce(),
    ) -> Result<Self, PresentPathError> {
        let endpoint = KernelTarget::open(Path::new(source.as_str()), kernel, deadline, cancel)?;
        let mut collector = Collector::new(kernel, VerificationControl::bounded(deadline, cancel))?;
        let final_entry = collector.walk(source, &endpoint, deadline, cancel)?;
        let selected = Self {
            source,
            graph: collector,
            endpoint,
            final_entry,
        };
        after_collection();
        selected.recheck(deadline, cancel)?;
        Ok(selected)
    }

    /// Retains exact original catalog directory recipes without sharing leaf observations.
    fn open_in_catalog(
        source: LiteralCommandSelector<'source>,
        selections: &mut selections::CatalogSelections<'kernel>,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Self, PresentPathError> {
        let kernel = selections.kernel();
        let endpoint = KernelTarget::open(Path::new(source.as_str()), kernel, deadline, cancel)?;
        let mut collector = selections.collector(VerificationControl::bounded(deadline, cancel))?;
        let final_entry = collector.walk_selected(
            source,
            &endpoint,
            deadline,
            cancel,
            |collector, component, control| selections.select_step(collector, component, control),
        )?;
        let selected = Self {
            source,
            graph: collector,
            endpoint,
            final_entry,
        };
        selected.recheck(deadline, cancel)?;
        Ok(selected)
    }

    /// Borrows the original validated literal, without replacing it with a canonical spelling.
    pub(crate) const fn source(&self) -> LiteralCommandSelector<'source> {
        self.source
    }

    /// Borrows the raw native endpoint before UTF-8, grammar, credential or origin projection.
    pub(crate) fn canonical_path(&self) -> &Path {
        self.endpoint.canonical_path()
    }

    /// Rechecks the complete retained graph bracketed by the original whole-input lookup.
    pub(crate) fn recheck(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), PresentPathError> {
        self.graph
            .kernel
            .recheck_present_path(self, VerificationControl::bounded(deadline, cancel))
    }
}

impl<'kernel> Collector<'kernel> {
    fn new(
        kernel: &'kernel Procfs,
        control: VerificationControl<'_>,
    ) -> Result<Self, PresentPathError> {
        let root =
            NativeDirectory::open_controlled(Path::new("/"), control).map_err(EntryError::from)?;
        Ok(Self {
            kernel,
            current: Arc::clone(&root),
            root,
            directories: Vec::new(),
            links: Vec::new(),
        })
    }

    fn recheck(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), PresentPathError> {
        self.kernel.recheck_collector(self, deadline, cancel)
    }

    fn select_step_controlled(
        &mut self,
        component: NativeComponent<'_>,
        control: VerificationControl<'_>,
    ) -> Result<Option<SelectedComponent<'kernel>>, PresentPathError> {
        control.checkpoint().map_err(EntryError::from)?;
        match component {
            NativeComponent::Root => {
                self.root
                    .recheck_controlled(control)
                    .map_err(EntryError::from)?;
                self.current = Arc::clone(&self.root);
            }
            NativeComponent::Current => self
                .current
                .recheck_controlled(control)
                .map_err(EntryError::from)?,
            NativeComponent::Parent => {
                self.current = self
                    .current
                    .parent_controlled(control)
                    .map_err(EntryError::from)?
                    .unwrap_or_else(|| Arc::clone(&self.root));
            }
            NativeComponent::Name(name) => {
                return Ok(Some(self.current.select_component_under(
                    name,
                    self.kernel,
                    control,
                )?));
            }
        }
        Ok(None)
    }

    fn continue_directory(
        &mut self,
        directory: Arc<NativeDirectory>,
    ) -> Result<(), PresentPathError> {
        self.directories
            .try_reserve(1)
            .map_err(|_| PresentPathError::Storage)?;
        self.current = Arc::clone(&directory);
        self.directories.push(directory);
        Ok(())
    }

    fn walk(
        &mut self,
        source: LiteralCommandSelector<'_>,
        endpoint: &KernelTarget<'kernel>,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<SelectedEntry<'kernel>, PresentPathError> {
        self.walk_selected(
            source,
            endpoint,
            deadline,
            cancel,
            Self::select_step_controlled,
        )
    }

    fn walk_selected(
        &mut self,
        source: LiteralCommandSelector<'_>,
        endpoint: &KernelTarget<'kernel>,
        deadline: Instant,
        cancel: &CancellationToken,
        mut select: impl FnMut(
            &mut Self,
            NativeComponent<'_>,
            VerificationControl<'_>,
        ) -> Result<Option<SelectedComponent<'kernel>>, PresentPathError>,
    ) -> Result<SelectedEntry<'kernel>, PresentPathError> {
        let mut pending = PathRemainders::new(OsStr::new(source.as_str()))?;
        loop {
            checkpoint(deadline, cancel)?;
            let step = pending.next_step().ok_or(PresentPathError::WrongKind)?;
            let Some(entry) = select(
                self,
                step.component,
                VerificationControl::bounded(deadline, cancel),
            )?
            else {
                continue;
            };
            match entry {
                SelectedComponent::Directory(directory) => {
                    if !pending.has_more() {
                        return Err(PresentPathError::WrongKind);
                    }
                    self.continue_directory(directory)?;
                }
                SelectedComponent::Leaf(leaf) => {
                    let entry = leaf.into_entry();
                    match entry.kind() {
                        FileType::Symlink => {
                            self.follow_link(entry, &mut pending, deadline, cancel)?;
                        }
                        FileType::RegularFile if !pending.has_more() => {
                            endpoint.check_endpoint(entry.descriptor(), deadline, cancel)?;
                            return Ok(entry);
                        }
                        FileType::RegularFile
                        | FileType::Directory
                        | FileType::Fifo
                        | FileType::Socket
                        | FileType::CharacterDevice
                        | FileType::BlockDevice
                        | FileType::Unknown => return Err(PresentPathError::WrongKind),
                    }
                }
            }
        }
    }

    fn follow_link(
        &mut self,
        entry: SelectedEntry<'kernel>,
        pending: &mut PathRemainders,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), PresentPathError> {
        let metadata = SymlinkMetadata::observe(entry.descriptor(), deadline, cancel)?;
        entry.recheck(deadline, cancel)?;
        pending.push_link(metadata.target())?;
        self.links
            .try_reserve(1)
            .map_err(|_| PresentPathError::Storage)?;
        self.links.push(ObservedLink { entry, metadata });
        Ok(())
    }
}

fn checkpoint(deadline: Instant, cancel: &CancellationToken) -> Result<(), PresentPathError> {
    if cancel.is_cancelled() {
        Err(EntryError::Cancelled.into())
    } else if Instant::now() >= deadline {
        Err(EntryError::TimedOut.into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
