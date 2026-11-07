//! A retained directory recipe receives fresh original invocation guards without capturing a replacement.

use super::{
    CheckedDescriptorNames, DescriptorNameError, PhantomData, Procfs, VerificationControl,
};
use crate::filesystem::identity::entry::EntryError;
use crate::filesystem::identity::native::NativeDirectory;
use std::ffi::OsStr;
use std::sync::Arc;

impl Procfs {
    /// Rechecks one exact original directory recipe before returning its retained selection.
    pub(in crate::filesystem::identity) fn recheck_reused_directory(
        &self,
        parent: &Arc<NativeDirectory>,
        name: &OsStr,
        original: &NativeDirectory,
        control: VerificationControl<'_>,
    ) -> Result<(), EntryError> {
        control.checkpoint()?;
        original.require_child_recipe(parent, name)?;
        self.recheck_controlled(control)
            .map_err(DescriptorNameError::from)?;
        let invocation = CheckedDescriptorNames {
            owner: self,
            control,
            synchronous: PhantomData,
        };
        original.recheck_child_with_names(parent, name, self, &invocation)?;
        self.recheck_controlled(control)
            .map_err(DescriptorNameError::from)?;
        Ok(control.checkpoint()?)
    }
}
