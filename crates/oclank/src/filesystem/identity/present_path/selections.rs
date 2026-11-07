//! One catalog attempt retains exact directory selections while every route repeats their native checks.

use super::{
    Collector, EntryError, NativeDirectory, PresentPathError, Procfs, VerificationControl,
};
use crate::filesystem::identity::system_directory::observations::SystemDirectoryObservations;
use crate::filesystem::identity::system_directory::{
    SystemDirectoryError, SystemDirectoryMetadata,
};
use std::path::Path;
use std::sync::Arc;

/// Original selections belong to this invocation and one catalog collection attempt.
pub(super) struct CatalogSelections<'kernel> {
    kernel: &'kernel Procfs,
    root: Option<Arc<NativeDirectory>>,
    directories: Option<recipes::DirectoryRecipes>,
    system: Option<SystemDirectoryObservations>,
}

impl<'kernel> CatalogSelections<'kernel> {
    /// Defers native work until the catalog has accepted its inputs and selected an ordinary route.
    pub(super) const fn new(kernel: &'kernel Procfs) -> Self {
        Self {
            kernel,
            root: None,
            directories: None,
            system: None,
        }
    }

    /// Borrows the attempt's original invocation without supplying a successful verification state.
    pub(super) const fn kernel(&self) -> &'kernel Procfs {
        self.kernel
    }

    /// Reuses only an original system capture for this exact retained native selection.
    pub(super) fn system_directory(
        &mut self,
        directory: Arc<NativeDirectory>,
        control: VerificationControl<'_>,
    ) -> Result<Arc<SystemDirectoryMetadata>, SystemDirectoryError> {
        self.system
            .get_or_insert_with(SystemDirectoryObservations::new)
            .observe(directory, control)
    }

    /// Selects an independent entry while retaining directories by their exact original recipe.
    pub(super) fn select_step(
        &mut self,
        collector: &mut Collector<'kernel>,
        component: super::NativeComponent<'_>,
        control: VerificationControl<'_>,
    ) -> Result<Option<super::SelectedComponent<'kernel>>, PresentPathError> {
        control.checkpoint().map_err(EntryError::from)?;
        if !std::ptr::eq(self.kernel, collector.kernel)
            || !self
                .root
                .as_ref()
                .is_some_and(|root| Arc::ptr_eq(root, &collector.root))
        {
            return Err(EntryError::Changed.into());
        }
        match component {
            super::NativeComponent::Name(name) => self
                .directories
                .get_or_insert_with(recipes::DirectoryRecipes::new)
                .component(&collector.current, name, self.kernel, control)
                .map(Some),
            super::NativeComponent::Parent => {
                collector.current = self
                    .directories
                    .get_or_insert_with(recipes::DirectoryRecipes::new)
                    .parent(&collector.current, control)?
                    .unwrap_or_else(|| Arc::clone(&collector.root));
                Ok(None)
            }
            super::NativeComponent::Root | super::NativeComponent::Current => {
                collector.select_step_controlled(component, control)
            }
        }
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

mod recipes;

#[cfg(test)]
mod tests;
