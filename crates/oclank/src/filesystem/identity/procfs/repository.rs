//! Only a typed engine selection can request a readable reopen through original procfs objects.

use super::{File, Mode, OFlags, OwnedFd, Procfs, io};
use crate::filesystem::identity::context::descendants::regular::{
    SelectedRegular, SelectionError, require_same,
};
use crate::filesystem::identity::native::control::VerificationControl;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

impl Procfs {
    /// Reopens the typed selection's own descriptor, never its current pathname.
    pub(in crate::filesystem::identity) fn reopen_regular(
        &self,
        selected: &SelectedRegular<'_, '_>,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<File, SelectionError> {
        self.reopen_regular_controlled(
            selected,
            deadline,
            cancel,
            VerificationControl::bounded(deadline, cancel),
        )
    }

    /// Reopens the original descriptor with the enclosing operation's original controls.
    pub(in crate::filesystem::identity) fn reopen_regular_controlled(
        &self,
        selected: &SelectedRegular<'_, '_>,
        deadline: Instant,
        cancel: &CancellationToken,
        control: VerificationControl<'_>,
    ) -> Result<File, SelectionError> {
        self.reopen_regular_using(selected, deadline, cancel, control, || {}, |_| {})
    }

    /// Reopens the original descriptor for writing in place, with the same
    /// checks as a readable reopen: only the selected object, unchanged.
    pub(in crate::filesystem::identity) fn reopen_regular_writable(
        &self,
        selected: &SelectedRegular<'_, '_>,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<File, SelectionError> {
        self.reopen_regular_with(
            selected,
            deadline,
            cancel,
            VerificationControl::bounded(deadline, cancel),
            OFlags::WRONLY,
            (|| {}, |_: &OwnedFd| {}),
        )
    }

    fn reopen_regular_using(
        &self,
        selected: &SelectedRegular<'_, '_>,
        deadline: Instant,
        cancel: &CancellationToken,
        control: VerificationControl<'_>,
        before_open: impl FnOnce(),
        opened: impl FnOnce(&OwnedFd),
    ) -> Result<File, SelectionError> {
        self.reopen_regular_with(
            selected,
            deadline,
            cancel,
            control,
            OFlags::RDONLY,
            (before_open, opened),
        )
    }

    fn reopen_regular_with(
        &self,
        selected: &SelectedRegular<'_, '_>,
        deadline: Instant,
        cancel: &CancellationToken,
        control: VerificationControl<'_>,
        access: OFlags,
        (before_open, opened): (impl FnOnce(), impl FnOnce(&OwnedFd)),
    ) -> Result<File, SelectionError> {
        selected.recheck(deadline, cancel)?;
        self.recheck_controlled(control)?;
        before_open();
        let readable = control.query(|| self.open_regular_descriptor(selected, access))?;
        opened(&readable);
        require_same(selected.metadata(), &readable, control)?;
        selected.require_stamp(&readable, control)?;
        selected.recheck(deadline, cancel)?;
        self.recheck_controlled(control)?;
        control.checkpoint()?;
        Ok(File::from(readable))
    }

    fn open_regular_descriptor(
        &self,
        selected: &SelectedRegular<'_, '_>,
        access: OFlags,
    ) -> io::Result<OwnedFd> {
        Ok(rustix::fs::openat(
            &self.descriptors,
            rustix::path::DecInt::from_fd(selected.metadata()).as_str(),
            access | OFlags::CLOEXEC,
            Mode::empty(),
        )?)
    }

    #[cfg(test)]
    /// Injects a native name change after prechecks and observes the actual opened descriptor.
    pub(in crate::filesystem::identity) fn reopen_regular_raced(
        &self,
        selected: &SelectedRegular<'_, '_>,
        deadline: Instant,
        cancel: &CancellationToken,
        before_open: impl FnOnce(),
        opened: impl FnOnce(&OwnedFd),
    ) -> Result<File, SelectionError> {
        self.reopen_regular_raced_controlled(
            selected,
            deadline,
            cancel,
            VerificationControl::bounded(deadline, cancel),
            before_open,
            opened,
        )
    }

    #[cfg(test)]
    /// Runs the existing native race hooks under the enclosing original controls.
    pub(in crate::filesystem::identity) fn reopen_regular_raced_controlled(
        &self,
        selected: &SelectedRegular<'_, '_>,
        deadline: Instant,
        cancel: &CancellationToken,
        control: VerificationControl<'_>,
        before_open: impl FnOnce(),
        opened: impl FnOnce(&OwnedFd),
    ) -> Result<File, SelectionError> {
        self.reopen_regular_using(selected, deadline, cancel, control, before_open, opened)
    }
}
