//! Schema errors retain only known field identities and numeric array positions.

/// Known field locations never contain a supplied key or value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuleSchemaField {
    Name,
    Executable,
    Effect,
    Subcommands,
    Options,
    OptionsAllow,
    OptionsDeny,
    Positionals,
    PositionalMax,
    PositionalPaths,
    Network,
    LocalIpc,
    CacheRoots,
    Env,
    EnvPass,
    Timeout,
    AnyArg,
}

/// Structural rejection independent of current native or credential validation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuleSchemaProblem {
    MissingField,
    UnknownField,
    Type,
    Range,
    Text,
    ForbiddenField,
    InvalidCombination,
}

/// A safe structural failure without source text, arbitrary keys or chained parser errors.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("rule schema: {problem:?}, field {field:?}, item {index:?}")]
pub struct RuleSchemaError {
    pub field: Option<RuleSchemaField>,
    /// From zero in the original unsorted array.
    pub index: Option<usize>,
    pub problem: RuleSchemaProblem,
}

impl RuleSchemaError {
    pub(super) const fn new(field: Option<RuleSchemaField>, problem: RuleSchemaProblem) -> Self {
        Self {
            field,
            index: None,
            problem,
        }
    }
    pub(super) const fn at(mut self, index: usize) -> Self {
        self.index = Some(index);
        self
    }
}
