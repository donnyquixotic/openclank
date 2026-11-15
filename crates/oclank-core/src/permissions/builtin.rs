//! The code-owned policy a session publishes before user sources are
//! activated: the selected mode, no allow rules, the built-in exclusions,
//! and the deny floor of twelve built-in conjunctions in their fixed order,
//! bound by program name and recorded as version-3 snapshots. It grants
//! nothing beyond the mode; evaluating the floor against a command belongs
//! to the command path.

use serde_json::{Map, Value, json};

use super::SecretExclusions;
use crate::record::{ConfigSource, PermissionMode, Policy, Rule, SandboxState};

mod catalog;
mod command;
mod output;

use catalog::{FLOOR, Row};
pub(crate) use command::possible_floor_denial;
pub use command::{FloorHit, FloorPathFacts, RootTargets, floor_denial};
pub use output::{OutputForm, floor_output};

/// The policy a session runs under before its sources are activated.
#[must_use]
pub fn builtin_policy(mode: PermissionMode, sandbox: SandboxState) -> Policy {
    Policy {
        mode,
        lowered_from: None,
        rules: Vec::new(),
        deny_rules: deny_floor(),
        protected_paths: Vec::new(),
        secret_exclusions: Some(SecretExclusions::default()),
        sandbox,
        no_sandbox_flag: false,
        source: ConfigSource::Initial,
        from_answer: None,
        declined: None,
    }
}

/// Counts the code-owned prefix without reconstructing its recorded JSON.
pub(super) const fn deny_floor_len() -> usize {
    FLOOR.len()
}

/// The built-in deny rows, in catalog order.
#[must_use]
pub fn deny_floor() -> Vec<Rule> {
    FLOOR.iter().map(floor_rule).collect()
}

/// A floor row as its snapshot records it: the catalog name, the bare
/// program name as the executable, and the version-3 predicate.
fn floor_rule(row: &Row) -> Rule {
    let Row { id, program, atoms } = row;
    let predicate = Value::Array(atoms.iter().map(catalog::Atom::record).collect());
    let builtin = object([
        ("version", Value::from(3)),
        ("id", Value::from(*id)),
        ("program", Value::from(*program)),
        ("binding", json!({"by": "program_name"})),
        ("predicate", predicate),
    ]);
    Rule(object([
        ("name", Value::from(format!("builtin:{id}"))),
        ("executable", Value::from(*program)),
        ("builtin", Value::Object(builtin)),
    ]))
}

fn object<const N: usize>(members: [(&str, Value); N]) -> Map<String, Value> {
    members
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

#[cfg(test)]
mod tests;
