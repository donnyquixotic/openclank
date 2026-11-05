//! Every screened source family compiles custom patterns without changing its source projection.

use std::collections::TryReserveError;

use super::{ScreenedSource, SourceFields, SourceKind};
use crate::permissions::{ProtectedPattern, ProtectedPatternError};

/// A failed source compilation retains only known locations and text-free causes.
#[expect(
    missing_docs,
    reason = "Known source/index and typed causes describe plain data"
)]
#[derive(Debug, thiserror::Error)]
pub enum SourceProtectionError {
    #[error("{kind:?} source protected path {index}: {source}")]
    Pattern {
        kind: SourceKind,
        index: usize,
        #[source]
        source: ProtectedPatternError,
    },
    #[error("{kind:?} source protected path storage is unavailable")]
    Storage {
        kind: SourceKind,
        #[source]
        source: TryReserveError,
    },
}

impl ScreenedSource {
    /// Compiles every custom path in original order, including duplicates and baseline entries.
    ///
    /// Original decoded text remains unchanged. These are syntax data, without native
    /// root binding, fresh current validation, policy bounds, acknowledgements or durability.
    /// Historical records never acquire current validation by passing through this method.
    ///
    /// # Errors
    ///
    /// Refuses the complete list on an invalid pattern or unavailable storage; errors
    /// contain only the source kind, optional item location and safe typed causes.
    pub fn compile_protected_paths(&self) -> Result<Vec<ProtectedPattern>, SourceProtectionError> {
        let decoded = self.decoded();
        let kind = decoded.kind();
        let paths = match decoded.fields() {
            SourceFields::User(fields) => &fields.protected_paths,
            SourceFields::Restrictions(fields) => &fields.protected_paths,
        };
        let mut compiled = Vec::new();
        compiled
            .try_reserve_exact(paths.len())
            .map_err(|source| SourceProtectionError::Storage { kind, source })?;
        for (index, text) in paths.iter().enumerate() {
            compiled.push(
                text.parse()
                    .map_err(|source| SourceProtectionError::Pattern {
                        kind,
                        index,
                        source,
                    })?,
            );
        }
        Ok(compiled)
    }
}

#[cfg(test)]
mod tests;
