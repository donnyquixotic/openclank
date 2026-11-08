//! Original backlink selection and canonical-slot identity share one original locator-parent frame.

use super::{BacklinkError, BacklinkTarget, File, LocatorFile, LocatorKind, Path, canonical_name};
use crate::filesystem::identity::named_file::{NamedFileError, open_regular_controlled};
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph;
use rustix::fs::{Mode, OFlags};
use rustix::path::Arg as _;
use std::ffi::OsStr;
use std::io;
use std::os::unix::fs::MetadataExt as _;

impl BacklinkTarget {
    /// Checks the original target object and exact canonical locator slot with actual controls.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &self,
        locator: &LocatorFile,
        control: VerificationControl<'_>,
    ) -> Result<(), BacklinkError> {
        control.checkpoint()?;
        if !matches!(locator.kind, LocatorKind::Worktree) || locator.metadata.name != ".git" {
            return Err(BacklinkError::InvalidTarget);
        }
        graph::verify_controlled(&locator.metadata.parent.native, control, |checked| {
            self.recheck_within(locator, &checked)
        })
    }

    /// Checks the original target relationship inside the exact original locator-parent frame.
    pub(in crate::filesystem::identity) fn recheck_within(
        &self,
        locator: &LocatorFile,
        checked: &graph::CheckedDirectories<'_, '_>,
    ) -> Result<(), BacklinkError> {
        if !matches!(locator.kind, LocatorKind::Worktree) || locator.metadata.name != ".git" {
            return Err(BacklinkError::InvalidTarget);
        }
        checked.require(&locator.metadata.parent.native)?;
        let control = checked.controls();
        locator.metadata.recheck_within(checked)?;
        let selected = open_target_controlled(&self.path, control)?;
        let canonical =
            control.query_owner(|| canonical_name(&selected).map_err(BacklinkError::Io))?;
        self.check_named_controlled(locator, &selected, &canonical, control)?;
        locator.metadata.recheck_within(checked)?;
        Ok(())
    }

    /// Compares held objects and the real canonical slot under the original controls.
    pub(super) fn check_named_controlled(
        &self,
        locator: &LocatorFile,
        selected: &File,
        canonical: &Path,
        control: VerificationControl<'_>,
    ) -> Result<(), BacklinkError> {
        let expected = Path::new(locator.metadata.parent.recorded_path()).join(".git");
        if canonical.as_os_str() != expected.as_os_str()
            || !same_controlled(&self.file, selected, control)?
            || !same_controlled(&locator.metadata.file, selected, control)?
        {
            return Err(BacklinkError::Changed);
        }
        let named = open_regular_controlled(
            locator.metadata.parent.directory(),
            OsStr::new(".git"),
            control,
        )
        .map_err(|error| match error {
            NamedFileError::OpenIo(error) | NamedFileError::MetadataIo(error) => {
                BacklinkError::Io(error)
            }
            NamedFileError::Identity(error) => BacklinkError::Identity(error),
        })?;
        if control
            .query_owner(|| canonical_name(&named).map_err(BacklinkError::Io))?
            .as_os_str()
            != expected.as_os_str()
            || !same_controlled(selected, &named, control)?
        {
            return Err(BacklinkError::Changed);
        }
        Ok(())
    }
}

fn open_target_controlled(
    path: &Path,
    control: VerificationControl<'_>,
) -> Result<File, BacklinkError> {
    let file = control.query_owner(|| {
        path.into_with_c_str(|path| {
            #[cfg(test)]
            crate::filesystem::identity::directory_open::counter::record_entry();
            rustix::fs::open(
                path,
                OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
        })
        .map(File::from)
        .map_err(io::Error::from)
        .map_err(BacklinkError::Io)
    })?;
    if !control
        .query_owner(|| file.metadata().map_err(BacklinkError::Io))?
        .is_file()
    {
        return Err(BacklinkError::Io(io::ErrorKind::InvalidInput.into()));
    }
    Ok(file)
}

fn same_controlled(
    first: &File,
    second: &File,
    control: VerificationControl<'_>,
) -> Result<bool, BacklinkError> {
    let first = control.query(|| first.metadata())?;
    let second = control.query(|| second.metadata())?;
    Ok(first.dev() == second.dev() && first.ino() == second.ino())
}

#[cfg(test)]
mod tests;
