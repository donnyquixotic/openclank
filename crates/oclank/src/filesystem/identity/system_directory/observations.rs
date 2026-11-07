//! A collection attempt retains original system stamps for exact native selection allocations.

use super::{NativeDirectory, SystemDirectoryError, SystemDirectoryMetadata, VerificationControl};
use std::sync::Arc;

/// Retained observations own their native selections, preventing allocation-address reuse.
pub(in crate::filesystem::identity) struct SystemDirectoryObservations {
    originals: Vec<Arc<SystemDirectoryMetadata>>,
}

impl SystemDirectoryObservations {
    /// Starts an empty attempt without observing a directory.
    pub(in crate::filesystem::identity) const fn new() -> Self {
        Self {
            originals: Vec::new(),
        }
    }

    /// Fully rechecks an exact selection's original capture before returning the same allocation.
    pub(in crate::filesystem::identity) fn observe(
        &mut self,
        directory: Arc<NativeDirectory>,
        control: VerificationControl<'_>,
    ) -> Result<Arc<SystemDirectoryMetadata>, SystemDirectoryError> {
        control.checkpoint()?;
        if let Some(original) = self
            .originals
            .iter()
            .find(|original| std::ptr::eq(original.original_directory(), directory.as_ref()))
        {
            original.recheck_controlled(control)?;
            return Ok(Arc::clone(original));
        }
        let original = Arc::new(SystemDirectoryMetadata::observe_controlled_with(
            directory,
            control,
            || {},
        )?);
        self.originals
            .try_reserve(1)
            .map_err(|_| SystemDirectoryError::Storage)?;
        self.originals.push(Arc::clone(&original));
        Ok(original)
    }
}

#[cfg(test)]
mod tests;
