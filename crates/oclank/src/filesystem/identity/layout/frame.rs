//! One ordinary layout cut retains every original directory, opaque marker and commondir absence.

use super::{CommonGitLayout, LayoutError, MetadataKind, io};
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph;
use rustix::fs::AtFlags;

impl CommonGitLayout {
    /// Checks the complete original ordinary layout with actual controls and no marker-body reads.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), LayoutError> {
        control.checkpoint()?;
        self.head.require_marker(&self.git, MetadataKind::Head)?;
        self.config
            .require_marker(&self.git, MetadataKind::Config)?;
        let roots = [
            &self.repository.native,
            &self.git.native,
            &self.objects.native,
        ];
        graph::verify_roots_controlled(roots.into_iter().map(AsRef::as_ref), control, |checked| {
            checked.require(&self.repository.native)?;
            checked.require(&self.git.native)?;
            checked.require(&self.objects.native)?;
            self.head.recheck_within(&checked)?;
            self.config.recheck_within(&checked)?;
            let exists = control.query_owner(|| {
                match rustix::fs::statat(
                    &self.git.directory().0,
                    "commondir",
                    AtFlags::SYMLINK_NOFOLLOW,
                ) {
                    Ok(_) => Ok(true),
                    Err(rustix::io::Errno::NOENT) => Ok(false),
                    Err(error) => Err(LayoutError::Io(io::Error::from(error))),
                }
            })?;
            if exists {
                return Err(LayoutError::Unsupported);
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests;
