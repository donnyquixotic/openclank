//! Physical-parent recipes retain the original child and repeat its checked parent selection.

use super::{DirectoryRecipes, OriginalDirectory, require_original_object};
use crate::filesystem::identity::present_path::{
    EntryError, NativeDirectory, PresentPathError, VerificationControl,
};
use std::sync::Arc;

impl DirectoryRecipes {
    pub(in super::super) fn parent(
        &mut self,
        child: &Arc<NativeDirectory>,
        control: VerificationControl<'_>,
    ) -> Result<Option<Arc<NativeDirectory>>, PresentPathError> {
        control.checkpoint().map_err(EntryError::from)?;
        let key = OriginalDirectory(Arc::clone(child));
        if let Some(original) = self.parents.get(&key) {
            if let Some(parent) = original {
                parent
                    .recheck_controlled(control)
                    .map_err(EntryError::from)?;
            }
            let current = child.parent_controlled(control).map_err(EntryError::from)?;
            return match (original, current) {
                (Some(original), Some(current)) => {
                    require_original_object(original, &current, control)?;
                    Ok(Some(Arc::clone(original)))
                }
                (None, None) => Ok(None),
                (Some(_), None) | (None, Some(_)) => Err(EntryError::Changed.into()),
            };
        }
        let parent = child.parent_controlled(control).map_err(EntryError::from)?;
        self.parents
            .try_reserve(1)
            .map_err(|_| PresentPathError::Storage)?;
        self.parents.insert(key, parent.as_ref().map(Arc::clone));
        Ok(parent)
    }
}

#[cfg(test)]
mod tests;
