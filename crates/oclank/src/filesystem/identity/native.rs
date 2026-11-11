//! Native directory anchors preserve names without imposing a record representation.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
use super::same_directory;
use super::{Directory, IdentityError, canonical_name, directory_open, supported};

pub(in crate::filesystem::identity) mod control;
pub(in crate::filesystem::identity) mod graph;
#[cfg(target_os = "linux")]
mod reused_child;
#[cfg(target_os = "linux")]
mod route_metadata;
#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity) mod selection_walk;

use control::VerificationControl;

enum Selection {
    Ambient(PathBuf),
    Parent {
        child: Arc<NativeDirectory>,
    },
    Child {
        parent: Arc<NativeDirectory>,
        name: OsString,
    },
}

impl Selection {
    fn open(&self) -> io::Result<Directory> {
        match self {
            Self::Ambient(path) => directory_open::ambient(path),
            Self::Parent { child } => directory_open::parent(&child.directory),
            Self::Child { parent, name } => directory_open::child(&parent.directory, name),
        }
    }

    fn anchor(&self) -> Option<&NativeDirectory> {
        match self {
            Self::Ambient(_) => None,
            Self::Parent { child } => Some(child),
            Self::Child { parent, .. } => Some(parent),
        }
    }

    fn recheck_anchor(&self, control: VerificationControl<'_>) -> Result<(), IdentityError> {
        control.checkpoint()?;
        match self {
            Self::Ambient(_) => Ok(()),
            Self::Parent { child } => child.recheck_controlled(control),
            Self::Child { parent, .. } => parent.recheck_controlled(control),
        }
    }
}

/// A lossless native canonical name and its retained directory object.
pub(crate) struct NativeDirectory {
    directory: Directory,
    canonical: PathBuf,
    selection: Selection,
    #[cfg(target_os = "linux")]
    route_method: route_metadata::RouteMethod,
}

impl NativeDirectory {
    /// Opens an invocation or locator target; canonical aliases are allowed.
    pub(crate) fn open(path: &Path) -> Result<Arc<Self>, IdentityError> {
        Self::open_controlled(path, VerificationControl::unbounded())
    }

    /// Captures an ambient selection under the enclosing operation's original controls.
    pub(in crate::filesystem::identity) fn open_controlled(
        path: &Path,
        control: VerificationControl<'_>,
    ) -> Result<Arc<Self>, IdentityError> {
        control.checkpoint()?;
        supported()?;
        Self::bind_controlled(Selection::Ambient(path.to_owned()), control)
    }

    /// Selects one real child directory without following its final link.
    pub(crate) fn open_child(self: &Arc<Self>, name: &OsStr) -> Result<Arc<Self>, IdentityError> {
        self.open_child_controlled(name, VerificationControl::unbounded())
    }

    /// Selects an original child using the enclosing operation's controls at each native query.
    pub(in crate::filesystem::identity) fn open_child_controlled(
        self: &Arc<Self>,
        name: &OsStr,
        control: VerificationControl<'_>,
    ) -> Result<Arc<Self>, IdentityError> {
        control.checkpoint()?;
        supported()?;
        require_child_name(name)?;
        Self::bind_controlled(
            Selection::Child {
                parent: Arc::clone(self),
                name: name.to_owned(),
            },
            control,
        )
    }

    /// Retains the physical parent, preserving an existing child-parent selection.
    pub(crate) fn parent(self: &Arc<Self>) -> Result<Option<Arc<Self>>, IdentityError> {
        self.parent_controlled(VerificationControl::unbounded())
    }

    /// Retains the original physical parent using the enclosing operation's original controls.
    pub(in crate::filesystem::identity) fn parent_controlled(
        self: &Arc<Self>,
        control: VerificationControl<'_>,
    ) -> Result<Option<Arc<Self>>, IdentityError> {
        self.recheck_controlled(control)?;
        let Some(expected) = self.canonical.parent() else {
            return Ok(None);
        };
        let parent = match &self.selection {
            Selection::Child { parent, .. } => Arc::clone(parent),
            Selection::Ambient(_) | Selection::Parent { .. } => Self::bind_controlled(
                Selection::Parent {
                    child: Arc::clone(self),
                },
                control,
            )?,
        };
        if parent.canonical_path().as_os_str() != expected.as_os_str() {
            return Err(IdentityError::Changed);
        }
        parent.recheck_controlled(control)?;
        self.recheck_controlled(control)?;
        Ok(Some(parent))
    }

    /// Borrows the held directory for confined relative I/O.
    pub(crate) const fn directory(&self) -> &Directory {
        &self.directory
    }

    /// Borrows the exact canonical native path selected by this proof.
    pub(crate) fn canonical_path(&self) -> &Path {
        &self.canonical
    }

    /// Borrows the captured selection dependency for independent native fixture inventories.
    #[cfg(all(test, target_os = "linux"))]
    pub(in crate::filesystem::identity) fn original_anchor(&self) -> Option<&Self> {
        self.selection.anchor()
    }

    /// Returns the independent native query inventory for this fixture's selected local method.
    #[cfg(all(test, target_os = "linux"))]
    pub(in crate::filesystem::identity) const fn local_query_count(&self) -> u64 {
        match self.route_method {
            route_metadata::RouteMethod::Reopen => 8,
            route_metadata::RouteMethod::ExtMetadata => 6,
        }
    }

    /// Counts only this method's actual selection/canonical directory-open requests.
    #[cfg(all(test, target_os = "linux"))]
    pub(in crate::filesystem::identity) const fn local_directory_opens(&self) -> u64 {
        match self.route_method {
            route_metadata::RouteMethod::Reopen => 2,
            route_metadata::RouteMethod::ExtMetadata => 0,
        }
    }

    /// Borrows a supplied ambient spelling; descriptor-relative selections have no separate input path.
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn input_path(&self) -> Option<&Path> {
        match &self.selection {
            Selection::Ambient(path) => Some(path),
            Selection::Parent { .. } | Selection::Child { .. } => None,
        }
    }

    /// Rechecks the original selection, canonical name and parent chain.
    pub(crate) fn recheck(&self) -> Result<(), IdentityError> {
        supported()?;
        graph::recheck(self)
    }

    /// Rechecks with the operation's original controls at every native identity query.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), IdentityError> {
        supported()?;
        graph::verify_controlled(self, control, |checked| checked.require(self))
    }

    fn check_local(&self, control: VerificationControl<'_>) -> Result<(), IdentityError> {
        #[cfg(target_os = "linux")]
        if self.route_method == route_metadata::RouteMethod::ExtMetadata
            && route_metadata::check(self, control)?
        {
            return Ok(());
        }
        self.check_reopened(control)
    }

    fn check_reopened(&self, control: VerificationControl<'_>) -> Result<(), IdentityError> {
        let selected = control.query(|| self.selection.open())?;
        let canonical = control.query(|| canonical_name(&selected))?;
        self.recheck_named_controlled(&selected, &canonical, control)
    }

    /// The child directory `name` of this held directory, made readable
    /// and writable by its owner alone when absent, opened without
    /// following a link, and refused unless this user owns it and nobody
    /// else may write it.
    ///
    /// # Errors
    ///
    /// Returns the error of the creation or the open, or of a child that
    /// is not private to this user.
    #[cfg(target_os = "linux")]
    pub(crate) fn private_child(&self, name: &str) -> io::Result<std::os::fd::OwnedFd> {
        use rustix::fs::{Mode, OFlags};

        match rustix::fs::mkdirat(&self.directory.0, name, Mode::RWXU) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        let child = rustix::fs::openat(
            &self.directory.0,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let found = rustix::fs::fstat(&child)?;
        if found.st_uid != rustix::process::geteuid().as_raw() || found.st_mode & 0o022 != 0 {
            return Err(io::Error::other(format!(
                "{name} is not private to this user"
            )));
        }
        Ok(child)
    }

    /// Synchronizes this checked directory's entries, preserving alias failures.
    pub(crate) fn sync_all(&self) -> Result<(), IdentityError> {
        #[cfg(target_os = "linux")]
        {
            self.sync_controlled(VerificationControl::unbounded())
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.sync_with(sync_directory)
        }
    }

    #[cfg(any(not(target_os = "linux"), test))]
    fn sync_with(
        &self,
        synchronize: impl FnOnce(&Directory) -> Result<(), IdentityError>,
    ) -> Result<(), IdentityError> {
        self.recheck()?;
        synchronize(&self.directory)?;
        self.recheck()
    }

    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    fn recheck_named(&self, selected: &Directory, canonical: &Path) -> Result<(), IdentityError> {
        self.recheck_named_controlled(selected, canonical, VerificationControl::unbounded())
    }

    fn recheck_named_controlled(
        &self,
        selected: &Directory,
        canonical: &Path,
        control: VerificationControl<'_>,
    ) -> Result<(), IdentityError> {
        if canonical.as_os_str() != self.canonical.as_os_str()
            || !same_directory_controlled(&self.directory, selected, control)?
        {
            return Err(IdentityError::Changed);
        }
        let named = control.query(|| directory_open::ambient(canonical))?;
        if control.query(|| canonical_name(&named))?.as_os_str() != canonical.as_os_str()
            || !same_directory_controlled(selected, &named, control)?
        {
            return Err(IdentityError::Changed);
        }
        Ok(())
    }

    fn bind_controlled(
        selection: Selection,
        control: VerificationControl<'_>,
    ) -> Result<Arc<Self>, IdentityError> {
        let directory = control.query(|| selection.open())?;
        let canonical = control.query(|| canonical_name(&directory))?;
        Self::bind_named_controlled(selection, directory, canonical, control)
    }

    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    fn bind_named(
        selection: Selection,
        directory: Directory,
        canonical: PathBuf,
    ) -> Result<Arc<Self>, IdentityError> {
        Self::bind_named_controlled(
            selection,
            directory,
            canonical,
            VerificationControl::unbounded(),
        )
    }

    fn bind_named_controlled(
        selection: Selection,
        directory: Directory,
        canonical: PathBuf,
        control: VerificationControl<'_>,
    ) -> Result<Arc<Self>, IdentityError> {
        let captured = Self::capture_named(selection, directory, canonical, control)?;
        captured.selection.recheck_anchor(control)?;
        Ok(captured)
    }

    fn capture_named(
        selection: Selection,
        directory: Directory,
        canonical: PathBuf,
        control: VerificationControl<'_>,
    ) -> Result<Arc<Self>, IdentityError> {
        control.checkpoint()?;
        if !canonical.is_absolute() {
            return Err(IdentityError::Unrepresentable);
        }
        let named = control.query(|| directory_open::ambient(&canonical))?;
        if control.query(|| canonical_name(&named))?.as_os_str() != canonical.as_os_str()
            || !same_directory_controlled(&directory, &named, control)?
        {
            return Err(IdentityError::Changed);
        }
        #[cfg(target_os = "linux")]
        let route_method = route_metadata::capture(&directory, control)?;
        Ok(Arc::new(Self {
            directory,
            canonical,
            selection,
            #[cfg(target_os = "linux")]
            route_method,
        }))
    }
}

/// Reports whether independently ext-profiled fixtures use the metadata checker.
#[cfg(all(test, target_os = "linux"))]
pub(in crate::filesystem::identity) const fn fixture_metadata_enabled() -> bool {
    route_metadata::raw_statx_backend()
}

/// Inventories one local check for an independently ext-profiled test directory.
#[cfg(all(test, target_os = "linux"))]
pub(in crate::filesystem::identity) const fn fixture_local_queries() -> usize {
    if fixture_metadata_enabled() { 6 } else { 8 }
}

/// Inventories descriptor allocation for an independently ext-profiled test directory.
#[cfg(all(test, target_os = "linux"))]
pub(in crate::filesystem::identity) const fn fixture_local_opens() -> usize {
    if fixture_metadata_enabled() { 0 } else { 2 }
}

#[cfg(unix)]
/// Compares held objects under the original controls without proving their selected names.
pub(in crate::filesystem::identity) fn same_directory_controlled(
    first: &Directory,
    second: &Directory,
    control: VerificationControl<'_>,
) -> Result<bool, IdentityError> {
    use cap_fs_ext::MetadataExt;

    let first = control.query(|| first.0.dir_metadata())?;
    let second = control.query(|| second.0.dir_metadata())?;
    Ok(first.dev() == second.dev() && first.ino() == second.ino())
}

#[cfg(windows)]
/// Refuses systems without a reviewed native directory comparison.
pub(in crate::filesystem::identity) fn same_directory_controlled(
    _first: &Directory,
    _second: &Directory,
    control: VerificationControl<'_>,
) -> Result<bool, IdentityError> {
    control.checkpoint()?;
    Err(IdentityError::UnsupportedNativeIdentity)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn sync_directory(directory: &Directory) -> Result<(), IdentityError> {
    sync_directory_controlled(directory, VerificationControl::unbounded())
}

#[cfg(unix)]
/// Synchronizes a readable handle to the same held directory under the actual operation controls.
pub(in crate::filesystem::identity) fn sync_directory_controlled(
    directory: &Directory,
    control: VerificationControl<'_>,
) -> Result<(), IdentityError> {
    // Directory anchors may be O_PATH handles, which cannot be synchronized.
    let readable = control.query(|| directory_open::readable(directory))?;
    sync_directory_file_controlled(directory, &readable, control)
}

#[cfg(all(unix, test))]
fn sync_directory_file(
    directory: &Directory,
    readable: &cap_std::fs::File,
) -> Result<(), IdentityError> {
    sync_directory_file_controlled(directory, readable, VerificationControl::unbounded())
}

#[cfg(unix)]
fn sync_directory_file_controlled(
    directory: &Directory,
    readable: &cap_std::fs::File,
    control: VerificationControl<'_>,
) -> Result<(), IdentityError> {
    use cap_fs_ext::MetadataExt;

    let expected = control.query(|| directory.0.dir_metadata())?;
    let selected = control.query(|| readable.metadata())?;
    if !selected.is_dir() || expected.dev() != selected.dev() || expected.ino() != selected.ino() {
        return Err(IdentityError::Changed);
    }
    #[cfg(all(test, target_os = "linux"))]
    directory_open::counter::record_directory_sync();
    control.query(|| readable.sync_all())?;
    Ok(())
}

#[cfg(windows)]
const fn sync_directory(_directory: &Directory) -> Result<(), IdentityError> {
    Err(IdentityError::UnsupportedNativeIdentity)
}

pub(super) fn require_child_name(name: &OsStr) -> Result<(), IdentityError> {
    if Path::new(name).file_name() != Some(name) {
        return Err(IdentityError::InvalidName);
    }
    Ok(())
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;

#[cfg(target_os = "linux")]
mod sync;
