//! Declaration errors retain only fixed locations and causes, never rejected source text.

/// The source list containing the rejected declaration.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OptionDeclarationList {
    Allow,
    Deny,
}

/// Why the complete option declaration lists cannot be compiled.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OptionDeclarationProblem {
    InvalidText,
    InvalidName,
    TerminatorValue,
    ConditionedDeny,
    ConflictingArity,
    AmbiguousPrefix,
    UnknownPathConstraint,
}

/// A safe source position and fixed cause without option names or values.
#[derive(Debug, thiserror::Error, Eq, PartialEq)]
#[error("invalid command option declaration in {list:?} at index {index}: {problem:?}")]
pub struct OptionDeclarationError {
    pub list: OptionDeclarationList,
    pub index: usize,
    pub problem: OptionDeclarationProblem,
}

impl OptionDeclarationError {
    pub(super) const fn new(
        list: OptionDeclarationList,
        index: usize,
        problem: OptionDeclarationProblem,
    ) -> Self {
        Self {
            list,
            index,
            problem,
        }
    }
}
