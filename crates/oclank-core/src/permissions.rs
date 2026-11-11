//! Permission-policy building blocks. File access decisions combine fixed
//! secret-name exclusions with configured restrictions and confined access.

mod builtin;
mod command_options;
mod command_selector;
mod component_pattern;
mod file_restrictions;
mod protected_pattern;
mod repository_binding;
mod secret_exclusions;
mod secret_names;
mod secret_pattern;
mod source_document;
#[expect(
    missing_docs,
    reason = "Comparison fields and activity variants have self-describing names; types and operations are documented."
)]
pub mod source_load;
mod source_nesting;
mod source_rule;
#[cfg(test)]
mod test_process;
mod worktree_command_pattern;

pub use builtin::{builtin_policy, deny_floor};
pub use command_options::{
    CommandArgument, CommandArgumentError, CommandArgumentLayout, CommandArgumentProblem,
    CommandOptionArity, CommandOptionConstraint, CommandOptions, OptionDeclarationError,
    OptionDeclarationList, OptionDeclarationProblem,
};
pub use command_selector::{
    CommandSelector, CommandSelectorError, LiteralCommandSelector, MAX_COMMAND_SELECTOR_BYTES,
};
pub use file_restrictions::{FileRestrictions, Spelling, SpellingRole, file_denial};
pub use worktree_command_pattern::{
    MAX_WORKTREE_COMMAND_PATTERN_BYTES, WorktreeCommandPattern, WorktreeCommandPatternError,
};

pub use protected_pattern::{
    MAX_PROTECTED_PATTERN_BYTES, ProtectedLocation, ProtectedPattern, ProtectedPatternError,
};
pub use source_nesting::{MAX_POLICY_SOURCE_BYTES, SourceNestingError, check_source_nesting};

pub use repository_binding::{BindingDecodeError, MAX_REPOSITORY_BINDING_BYTES, RepositoryBinding};
pub use secret_exclusions::{SecretExclusionSourceError, SecretExclusions};
pub use secret_names::{
    matches_builtin_secret_component, matches_builtin_secret_name, matches_builtin_secret_pair,
};
pub use secret_pattern::{MAX_SECRET_PATTERN_BYTES, SecretPattern, SecretPatternError};

pub use source_rule::{
    ParsedAllowRule, ParsedDenyRule, RuleSchemaError, RuleSchemaField, RuleSchemaProblem,
};

pub use source_document::{
    SourceEnvelope, SourceEnvelopeError, SourceEnvelopeProblem, SourceField, SourceKind,
};

pub use source_document::{
    DecodedSource, RestrictionSourceFields, SourceFields, SourceFieldsError, SourceFieldsProblem,
    UserSourceFields,
};

pub use source_document::{
    ScreenedSource, SourceCommandError, SourceCommandProblem, SourceProtectionError,
    SourceScreenError,
};

pub use source_document::{
    LiteralProjection, ProjectedSource, RuleLocation, SourceProjectionError,
};
