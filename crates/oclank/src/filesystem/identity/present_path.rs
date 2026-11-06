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
use super::native_path::remainders::PathRemainders;
use super::native_path::{NativeComponent, NativePathError};
use super::procfs::Procfs;
use super::symlink::{SymlinkMetadata, SymlinkMetadataError};

pub(crate) mod missing;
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

struct Collector<'kernel> {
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
        let mut collector = Collector::new()?;
        let final_entry = collector.walk(source, kernel, &endpoint, deadline, cancel)?;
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
        self.endpoint.recheck(deadline, cancel)?;
        self.graph.recheck(deadline, cancel)?;
        self.final_entry.recheck(deadline, cancel)?;
        self.endpoint
            .check_endpoint(self.final_entry.descriptor(), deadline, cancel)?;
        self.endpoint.recheck(deadline, cancel)?;
        checkpoint(deadline, cancel)
    }
}

impl<'kernel> Collector<'kernel> {
    fn new() -> Result<Self, PresentPathError> {
        let root = NativeDirectory::open(Path::new("/")).map_err(EntryError::from)?;
        Ok(Self {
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
        checkpoint(deadline, cancel)?;
        self.root.recheck().map_err(EntryError::from)?;
        for directory in &self.directories {
            checkpoint(deadline, cancel)?;
            directory.recheck().map_err(EntryError::from)?;
        }
        for link in &self.links {
            link.entry.recheck(deadline, cancel)?;
            link.metadata
                .recheck(link.entry.descriptor(), deadline, cancel)?;
            link.entry.recheck(deadline, cancel)?;
        }
        checkpoint(deadline, cancel)
    }

    fn select_step(
        &mut self,
        component: NativeComponent<'_>,
        kernel: &'kernel Procfs,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Option<SelectedComponent<'kernel>>, PresentPathError> {
        checkpoint(deadline, cancel)?;
        match component {
            NativeComponent::Root => {
                self.root.recheck().map_err(EntryError::from)?;
                self.current = Arc::clone(&self.root);
            }
            NativeComponent::Current => self.current.recheck().map_err(EntryError::from)?,
            NativeComponent::Parent => {
                self.current = self
                    .current
                    .parent()
                    .map_err(EntryError::from)?
                    .unwrap_or_else(|| Arc::clone(&self.root));
            }
            NativeComponent::Name(name) => {
                return Ok(Some(
                    self.current
                        .select_component(name, kernel, deadline, cancel)?,
                ));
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
        kernel: &'kernel Procfs,
        endpoint: &KernelTarget<'kernel>,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<SelectedEntry<'kernel>, PresentPathError> {
        let mut pending = PathRemainders::new(OsStr::new(source.as_str()))?;
        loop {
            checkpoint(deadline, cancel)?;
            let step = pending.next_step().ok_or(PresentPathError::WrongKind)?;
            let Some(entry) = self.select_step(step.component, kernel, deadline, cancel)? else {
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
