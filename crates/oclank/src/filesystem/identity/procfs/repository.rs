//! Only a typed engine selection can request a readable reopen through original procfs objects.

use super::{File, Mode, OFlags, Procfs, io};
use crate::filesystem::identity::context::descendants::regular::{
    SelectedRegular, SelectionError, require_same,
};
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
        selected.recheck(deadline, cancel)?;
        self.recheck()?;
        let readable = rustix::fs::openat(
            &self.descriptors,
            rustix::path::DecInt::from_fd(selected.metadata()).as_str(),
            OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from)?;
        require_same(selected.metadata(), &readable)?;
        selected.require_stamp(&readable)?;
        selected.recheck(deadline, cancel)?;
        self.recheck()?;
        Ok(File::from(readable))
    }
}
