//! What the tools may do without asking. A command is read into the simple
//! commands it runs and decided by the mode, the rules and the built-in
//! lists; the rules come from files outside the repository, which project
//! configuration can only narrow. Secret exclusions name the files the
//! tools treat as secret.

mod autonomy;
mod command;
#[expect(
    missing_docs,
    reason = "Verdict and context fields are named for what they hold; the types and functions are documented"
)]
mod decide;
mod exclusions;
mod fetch;
mod mode;
mod powershell;
#[expect(
    missing_docs,
    reason = "Error fields name the file and its failure; the types and functions are documented"
)]
mod rules;
mod secret_names;

pub use autonomy::{ANY_HOST, Autonomy};
pub use command::{CommandLine, Part, Word};
pub use decide::{
    BUILT_IN_RULES, Context, Decision, MAX_ALWAYS_RULES, Verdict, Written, always_denied, decide,
    decide_outside_sandbox,
};
pub use exclusions::Exclusions;
pub use fetch::{DOCUMENTATION_HOSTS, fetch_allowed};
pub use mode::ModeChoice;
pub use rules::{InvalidRule, Rule, RuleFiles, Rules, SaveError, allow_in, disallow_in};
pub use secret_names::matches_builtin_secret_name;
