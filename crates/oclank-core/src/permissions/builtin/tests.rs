use serde_json::json;

use super::*;
use crate::record::SandboxKind;

#[test]
fn floor_is_d62_catalog() {
    let rows: Vec<Value> = deny_floor()
        .into_iter()
        .map(|Rule(object)| Value::Object(object))
        .collect();
    let row = |id: &str, program: &str, predicate: Value| {
        json!({
            "name": format!("builtin:{id}"),
            "executable": program,
            "builtin": {
                "version": 3,
                "id": id,
                "program": program,
                "binding": {"by": "program_name"},
                "predicate": predicate,
            },
        })
    };
    let curl_output = json!([{"output_path": {"options": ["-o", "-O"], "within": "git_metadata"}}]);
    assert_eq!(
        rows,
        [
            row(
                "deny.git.push-force",
                "git",
                json!([{"operand_prefix": ["push"]}, {"option_present": ["--force", "-f", "--force-with-lease"]}])
            ),
            row(
                "deny.git.branch-delete",
                "git",
                json!([{"operand_prefix": ["branch"]}, {"option_present": ["-D"]}])
            ),
            row(
                "deny.git.reflog-expire",
                "git",
                json!([{"operand_prefix": ["reflog", "expire"]}])
            ),
            row(
                "deny.git.gc-prune-now",
                "git",
                json!([{"operand_prefix": ["gc"]}, {"option_value": {"names": ["--prune"], "equals": "now"}}])
            ),
            row(
                "deny.rm.recursive-force-root",
                "rm",
                json!([{"option_present": ["-r"]}, {"option_present": ["-f"]}, {"target_word_in": ["/", "~", "$HOME"]}])
            ),
            row("deny.sudo", "sudo", json!([])),
            row("deny.su", "su", json!([])),
            row("deny.doas", "doas", json!([])),
            row(
                "deny.chmod.recursive-root",
                "chmod",
                json!([{"option_present": ["-R"]}, {"target_path": "filesystem_root"}])
            ),
            row(
                "deny.chown.recursive-root",
                "chown",
                json!([{"option_present": ["-R"]}, {"target_path": "filesystem_root"}])
            ),
            row("deny.curl.git-output", "curl", curl_output.clone()),
            row("deny.wget.git-output", "wget", curl_output),
        ]
    );
    assert_eq!(
        serde_json::to_string(&rows[5]).unwrap(),
        r#"{"builtin":{"binding":{"by":"program_name"},"id":"deny.sudo","predicate":[],"program":"sudo","version":3},"executable":"sudo","name":"builtin:deny.sudo"}"#
    );
}

#[test]
fn builtin_policy_grants_nothing_beyond_its_mode() {
    let sandbox = SandboxState {
        available: false,
        kind: SandboxKind::None,
        reason: Some("no probe".to_owned()),
    };
    let policy = builtin_policy(PermissionMode::Ask, sandbox.clone());
    assert_eq!(
        policy,
        Policy {
            mode: PermissionMode::Ask,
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
    );
    assert_eq!(policy.validate_size(), Ok(()));
}
