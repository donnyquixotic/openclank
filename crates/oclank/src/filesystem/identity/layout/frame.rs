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
        self.require_markers()?;
        graph::verify_roots_controlled(self.original_directories(), control, |checked| {
            self.recheck_within(&checked)
        })
    }

    /// Borrows the fixed complete original ordinary-layout directory roots.
    pub(in crate::filesystem::identity) fn original_directories(
        &self,
    ) -> [&crate::filesystem::identity::native::NativeDirectory; 3] {
        [
            &self.repository.native,
            &self.git.native,
            &self.objects.native,
        ]
        .map(AsRef::as_ref)
    }

    /// Requires both original opaque marker roles before native verification begins.
    pub(in crate::filesystem::identity) fn require_markers(&self) -> Result<(), LayoutError> {
        self.head.require_marker(&self.git, MetadataKind::Head)?;
        self.config
            .require_marker(&self.git, MetadataKind::Config)?;
        Ok(())
    }

    /// Checks the original ordinary-layout leaves inside its complete original directory graph.
    pub(in crate::filesystem::identity) fn recheck_within(
        &self,
        checked: &graph::CheckedDirectories<'_, '_>,
    ) -> Result<(), LayoutError> {
        self.require_markers()?;
        let control = checked.controls();
        checked.require(&self.repository.native)?;
        checked.require(&self.git.native)?;
        checked.require(&self.objects.native)?;
        self.head.recheck_within(checked)?;
        self.config.recheck_within(checked)?;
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
    }
}

#[cfg(test)]
mod tests;
