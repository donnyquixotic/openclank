//! The code-owned policy a session publishes before user sources are
//! activated: the selected mode, no allow rules, the built-in deny floor,
//! and the built-in exclusions. It grants nothing beyond the mode.
//!
//! The floor is D62's twelve deny conjunctions in their fixed order, bound
//! by program name and recorded as version-3 snapshots; evaluating them
//! conservatively against a command belongs to the command path.

use serde_json::{Map, Value, json};

use super::SecretExclusions;
use crate::record::{ConfigSource, PermissionMode, Policy, Rule, SandboxState};

/// The policy a session runs under before its sources are activated.
#[must_use]
pub fn builtin_policy(mode: PermissionMode, sandbox: SandboxState) -> Policy {
    Policy {
        mode,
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

/// The built-in deny rows, in catalog order.
#[must_use]
pub fn deny_floor() -> Vec<Rule> {
    FLOOR
        .iter()
        .map(|(id, program, predicate)| floor_rule(id, program, predicate()))
        .collect()
}

/// Each row's ID, program and ordered predicate atoms.
type Row = (&'static str, &'static str, fn() -> Value);

const FLOOR: [Row; 12] = [
    ("deny.git.push-force", "git", || {
        json!([
            {"operand_prefix": ["push"]},
            {"option_present": ["--force", "-f", "--force-with-lease"]},
        ])
    }),
    (
        "deny.git.branch-delete",
        "git",
        || json!([{"operand_prefix": ["branch"]}, {"option_present": ["-D"]}]),
    ),
    (
        "deny.git.reflog-expire",
        "git",
        || json!([{"operand_prefix": ["reflog", "expire"]}]),
    ),
    ("deny.git.gc-prune-now", "git", || {
        json!([
            {"operand_prefix": ["gc"]},
            {"option_value": {"names": ["--prune"], "equals": "now"}},
        ])
    }),
    ("deny.rm.recursive-force-root", "rm", || {
        json!([
            {"option_present": ["-r"]},
            {"option_present": ["-f"]},
            {"target_word_in": ["/", "~", "$HOME"]},
        ])
    }),
    ("deny.sudo", "sudo", || json!([])),
    ("deny.su", "su", || json!([])),
    ("deny.doas", "doas", || json!([])),
    (
        "deny.chmod.recursive-root",
        "chmod",
        || json!([{"option_present": ["-R"]}, {"target_path": "filesystem_root"}]),
    ),
    (
        "deny.chown.recursive-root",
        "chown",
        || json!([{"option_present": ["-R"]}, {"target_path": "filesystem_root"}]),
    ),
    (
        "deny.curl.git-output",
        "curl",
        || json!([{"output_path": {"options": ["-o", "-O"], "within": "git_metadata"}}]),
    ),
    (
        "deny.wget.git-output",
        "wget",
        || json!([{"output_path": {"options": ["-o", "-O"], "within": "git_metadata"}}]),
    ),
];

/// A floor row as its snapshot records it: the catalog name, the bare
/// program name as the executable, and the version-3 predicate.
fn floor_rule(id: &str, program: &str, predicate: Value) -> Rule {
    let builtin = object([
        ("version", Value::from(3)),
        ("id", Value::from(id)),
        ("program", Value::from(program)),
        ("binding", json!({"by": "program_name"})),
        ("predicate", predicate),
    ]);
    Rule(object([
        ("name", Value::from(format!("builtin:{id}"))),
        ("executable", Value::from(program)),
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
