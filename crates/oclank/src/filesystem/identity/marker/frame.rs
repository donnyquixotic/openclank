//! Original marker absences close their full native parent graph; selected layouts retain actual controls.

use super::{GitMarker, MarkerError, io};
use crate::filesystem::identity::native::{control::VerificationControl, graph};
use rustix::fs::AtFlags;

impl GitMarker {
    /// Checks the original marker variant without reclassifying an observed absence.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &mut self,
        control: VerificationControl<'_>,
    ) -> Result<(), MarkerError> {
        control.checkpoint()?;
        match self {
            Self::Absent(directory) => {
                graph::verify_controlled(&directory.native, control, |checked| {
                    checked.require(&directory.native)?;
                    let exists = control.query_owner(|| {
                        match rustix::fs::statat(
                            &directory.directory().0,
                            ".git",
                            AtFlags::SYMLINK_NOFOLLOW,
                        ) {
                            Ok(_) => Ok(true),
                            Err(rustix::io::Errno::NOENT) => Ok(false),
                            Err(error) => Err(MarkerError::Io(io::Error::from(error))),
                        }
                    })?;
                    if exists {
                        return Err(MarkerError::Appeared);
                    }
                    Ok(())
                })
            }
            Self::Ordinary(selected) => selected.recheck_controlled(control).map_err(Into::into),
            Self::Linked(selected) => selected.recheck_controlled(control).map_err(Into::into),
        }
    }
}

#[cfg(test)]
mod tests;
