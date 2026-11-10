//! Writing a change over an existing file in place, for a file whose
//! access list or ownership a replacement could not keep. The file is
//! selected again and must be the observed object, unchanged; it is then
//! reopened for writing through the held descriptor, written, truncated to
//! the new length and synced.

use std::io;

use oclank_core::tools::{InstallFailure, Stop};

use super::super::super::selection_failure;
use super::super::{Found, PreparedEdit};
use super::read_failure;
use crate::filesystem::identity::context::descendants::ContextDirectory;
use crate::filesystem::identity::context::descendants::regular::SelectionError;
use crate::filesystem::identity::context::descendants::write::Overwrite;
use crate::filesystem::identity::regular_file::RegularFileError;

impl PreparedEdit {
    /// Writes the new contents over the existing file in place, once it is
    /// selected again unchanged; nothing is written otherwise.
    pub(super) fn overwrite(
        &self,
        parent: &ContextDirectory<'_>,
        stop: &Stop,
    ) -> Result<(), InstallFailure> {
        let Found::Existing(object) = &self.found else {
            return Err(self.stale(&[]));
        };
        let (deadline, cancel) = (stop.deadline(), stop.cancel());
        let selection = |error| self.not_installed(read_failure(selection_failure(error)), &[]);
        let selected = match parent.select_regular(self.file(), deadline, cancel) {
            Ok(Some(selected)) => selected,
            Ok(None) | Err(SelectionError::Profile(RegularFileError::WrongKind)) => {
                return Err(self.stale(&[]));
            }
            Err(SelectionError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                return Err(self.stale(&[]));
            }
            Err(error) => return Err(selection(error)),
        };
        if !selected
            .is_unchanged(object, deadline, cancel)
            .map_err(selection)?
        {
            return Err(self.stale(&[]));
        }
        if let Err(stopped) = stop.check() {
            return Err(InstallFailure::Stopped(stopped, String::new()));
        }
        match selected.overwrite(&self.reads.reach.kernel, &self.after, deadline, cancel) {
            Ok(()) => Ok(()),
            Err(Overwrite::Unopened(
                SelectionError::Changed | SelectionError::Profile(RegularFileError::Changed),
            )) => Err(self.stale(&[])),
            Err(Overwrite::Unopened(error)) => Err(selection(error)),
            Err(Overwrite::Partial(error)) => Err(InstallFailure::Io {
                message: format!(
                    "{} may hold part of the new contents: writing it in place failed: {}; read it before editing again.",
                    self.requested,
                    error.kind()
                ),
                installed: true,
            }),
        }
    }
}
