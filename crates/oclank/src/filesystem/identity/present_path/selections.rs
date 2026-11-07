//! One catalog attempt retains its original root selection while every new route rechecks it.

use super::{
    Collector, EntryError, NativeDirectory, PresentPathError, Procfs, VerificationControl,
};
use std::path::Path;
use std::sync::Arc;

/// Original selections belong to this invocation and one catalog collection attempt.
pub(super) struct CatalogSelections<'kernel> {
    kernel: &'kernel Procfs,
    root: Option<Arc<NativeDirectory>>,
}

impl<'kernel> CatalogSelections<'kernel> {
    /// Defers native work until the catalog has accepted its inputs and selected an ordinary route.
    pub(super) const fn new(kernel: &'kernel Procfs) -> Self {
        Self { kernel, root: None }
    }

    /// Borrows the attempt's original invocation without supplying a successful verification state.
    pub(super) const fn kernel(&self) -> &'kernel Procfs {
        self.kernel
    }

    /// Starts an independent literal route after freshly checking the retained original root.
    pub(super) fn collector(
        &mut self,
        control: VerificationControl<'_>,
    ) -> Result<Collector<'kernel>, PresentPathError> {
        let root = if let Some(root) = &self.root {
            root.recheck_controlled(control).map_err(EntryError::from)?;
            Arc::clone(root)
        } else {
            let root = NativeDirectory::open_controlled(Path::new("/"), control)
                .map_err(EntryError::from)?;
            self.root = Some(Arc::clone(&root));
            root
        };
        Ok(Collector {
            kernel: self.kernel,
            current: Arc::clone(&root),
            root,
            directories: Vec::new(),
            links: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests;
