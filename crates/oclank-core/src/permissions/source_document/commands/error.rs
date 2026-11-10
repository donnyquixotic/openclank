//! Rule validation failures retain only fixed source locations and text-free causes.

use super::super::{SourceField, SourceKind};
use crate::permissions::{CommandSelectorError, OptionDeclarationError};

/// A source rule's fixed semantic failure, without rejected names or values.
#[derive(Debug, thiserror::Error)]
pub enum SourceCommandProblem {
    /// The prior structural representation cannot supply a required field.
    #[error("the command rule lacks its checked structural fields")]
    Structure,
    /// No existence or native identity is inferred from a selector's syntax.
    #[error("invalid executable selector: {0}")]
    Selector(#[from] CommandSelectorError),
    /// Worktree code may only be allowed with the execute effect.
    #[error("a worktree command allow requires the execute effect")]
    WorktreeEffect,
    /// Declared roots require a separate isolation consumer before support.
    #[error("nonempty command cache roots are unsupported")]
    UnsupportedCacheRoots,
    /// The nested cause contains only a list, numeric index and fixed condition.
    #[error("invalid command options: {0}")]
    Options(#[from] OptionDeclarationError),
}

/// A whole-source refusal at an original rule position.
#[derive(Debug, thiserror::Error)]
#[error("{kind:?} source {field:?} item {index}: {problem}")]
pub struct SourceCommandError {
    pub kind: SourceKind,
    pub field: SourceField,
    /// From zero in the original source's rule or deny array.
    pub index: usize,
    #[source]
    pub problem: SourceCommandProblem,
}
