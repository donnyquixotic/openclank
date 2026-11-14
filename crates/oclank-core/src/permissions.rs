//! Permission-policy building blocks. File access decisions combine fixed
//! secret-name exclusions with configured restrictions and confined access.

mod builtin;
mod command_allow;
mod command_decision;
mod command_options;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "Command always proposals await live store and approval integration"
    )
)]
pub(crate) mod command_proposal;
mod command_runner;
pub(crate) use command_runner::runs_repository_code;
#[expect(
    missing_docs,
    reason = "Compiled constraint fields name source settings; positions and inactive selectors are documented"
)]
mod command_rules;
mod command_screen;
mod command_selector;
mod command_words;
mod component_pattern;
mod file_restrictions;
mod mandatory_approval;
mod protected_pattern;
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
mod user_deny;
mod worktree_command_pattern;

pub use builtin::{
    FloorHit, FloorPathFacts, OutputForm, RootTargets, builtin_policy, deny_floor, floor_denial,
    floor_output,
};
pub use command_allow::{
    CommandAllowError, CommandArgumentFact, CommandArgumentKind, CommandPath, command_allow_paths,
    first_command_allow,
};
pub use command_decision::{CommandDecision, CommandView, CurrentDeny, command_decision};
pub use command_options::{
    CommandArgument, CommandArgumentError, CommandArgumentLayout, CommandArgumentProblem,
    CommandOptionArity, CommandOptionConstraint, CommandOptions, OptionDeclarationError,
    OptionDeclarationList, OptionDeclarationProblem,
};
pub use command_rules::{CommandAllow, CommandDeny, CommandEffect, CommandPaths, CommandRules};
pub use command_screen::{CommandScreenDenial, CommandSpelling, command_screen};
pub use command_selector::{
    CommandLiteral, CommandSelector, CommandSelectorError, LiteralCommandSelector,
    MAX_COMMAND_SELECTOR_BYTES,
};
pub use command_words::candidate_words;
pub use file_restrictions::{FileRestrictions, Spelling, SpellingRole, file_denial};
pub use mandatory_approval::{MandatoryApproval, mandatory_approval};
pub use user_deny::user_deny_matches;
pub use worktree_command_pattern::{
    MAX_WORKTREE_COMMAND_PATTERN_BYTES, WorktreeCommandPattern, WorktreeCommandPatternError,
};

pub use protected_pattern::{
    MAX_PROTECTED_PATTERN_BYTES, ProtectedLocation, ProtectedPattern, ProtectedPatternError,
};
pub use source_nesting::{MAX_POLICY_SOURCE_BYTES, SourceNestingError, check_source_nesting};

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
