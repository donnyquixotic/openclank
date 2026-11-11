//! Child read admission uses original root policy evidence and its own directory binding.

use super::super::read_proof::append_read;
use super::super::read_state::NoEffects;
use super::*;

mod ceiling;
mod sweeps;

fn values(fs: &SimFs, layout: &Layout) -> Vec<serde_json::Value> {
    String::from_utf8(fs.snapshot()[&layout.segment(1)].clone())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn put(fs: &SimFs, layout: &Layout, records: &[serde_json::Value]) {
    let mut bytes = Vec::new();
    for (index, record) in records.iter().enumerate() {
        let mut record = record.clone();
        record["seq"] = json!(index + 1);
        serde_json::to_writer(&mut bytes, &record).unwrap();
        bytes.push(b'\n');
    }
    fs.put(&layout.segment(1), &bytes);
}

fn uncertain(fs: &SimFs, parent: Seq, op: Seq) {
    for _ in 0..2 {
        let resumed = try_resume_with(fs, &NoEffects).unwrap();
        assert_eq!(
            resumed.reconcile,
            [ReconcileEntry {
                session: child_id(),
                op: Some(op),
                kind: ReconcileKind::UncertainEffect,
            }]
        );
        assert!(resumed.replay.operations.tools[&parent].outcome.is_none());
        assert_eq!(resumed.replay.ledger.uncertain, money("1"));
    }
    assert_eq!(child_outcomes(fs, op), []);
}

fn prepared() -> (SimFs, Seq, Seq) {
    let (root, parent) = delegating();
    let mut child = root.child(parent);
    let op = append_read(&mut child, "read_output", 1);
    (crash_both(root, child), parent, op)
}

fn child_outcomes(fs: &SimFs, op: Seq) -> Vec<ToolOutcome> {
    child_records_of(fs)
        .into_iter()
        .filter_map(|record| match record.body {
            RecordBody::ToolOutcome(outcome) if outcome.op == op => Some(outcome),
            _ => None,
        })
        .collect()
}

#[test]
fn complete_child_read_proof_is_synced_before_the_delegate_envelope() {
    let (fs, parent, op) = prepared();
    let mut resumed = try_resume_with(&fs, &NoEffects).unwrap();
    assert_eq!(resumed.reconcile, []);
    assert_eq!(
        resumed.replay.operations.tools[&parent].state(),
        ToolState::Settled
    );
    resumed.sync_pending().unwrap();
    drop(resumed);
    let [outcome] = child_outcomes(&fs, op).try_into().unwrap();
    assert_eq!(outcome.status, ToolStatus::Interrupted);
    assert_eq!(
        outcome.result,
        Spill::Inline("Read interrupted; no result was recorded and nothing was rerun.".to_owned())
    );
    let [delegate] = delegate_outcomes(&fs, parent).try_into().unwrap();
    assert_eq!(
        delegate.envelope.as_ref().unwrap().status,
        EnvelopeStatus::Interrupted
    );
    assert_eq!(try_resume_with(&fs, &NoEffects).unwrap().reconcile, []);
    assert_eq!(child_outcomes(&fs, op), [outcome]);
}

fn policy_mutations() -> Vec<(&'static str, serde_json::Value)> {
    vec![
        ("mode", json!("read-only")),
        ("lowered_from", json!("auto-edit")),
        ("rules", json!([rule()])),
        ("deny_rules", json!([rule()])),
        ("protected_paths", json!(["other"])),
        ("secret_exclusions", json!(["private/**"])),
        (
            "sandbox",
            json!({"available":false,"kind":"none","reason":null}),
        ),
        ("no_sandbox_flag", json!(false)),
        ("from_answer", json!({"session":SESSION,"seq":2})),
        ("declined", json!("invalid")),
        ("source", json!("command")),
    ]
}

#[test]
fn the_latest_child_policy_matches_every_root_field_except_source() {
    for (field, value) in policy_mutations() {
        let (fs, parent, op) = prepared();
        let mut records = values(&fs, &child_layout());
        records[1][field] = value;
        put(&fs, &child_layout(), &records);
        uncertain(&fs, parent, op);
    }
    for field in ["mode", "source"] {
        let (fs, parent, op) = prepared();
        let mut records = values(&fs, &child_layout());
        let mut copy = records[1].clone();
        copy[field] = if field == "mode" {
            json!("read-only")
        } else {
            json!("command")
        };
        records.insert(8, copy);
        put(&fs, &child_layout(), &records);
        uncertain(&fs, parent, op);
    }
}

#[test]
fn original_root_updates_can_precede_or_follow_the_child_decision() {
    for update_copy in [false, true] {
        let (fs, parent, op) = prepared();
        let mut root = values(&fs, &layout());
        let mut policy = root[1].clone();
        policy["source"] = json!("command");
        policy["protected_paths"] = json!(["new"]);
        root.push(policy.clone());
        put(&fs, &layout(), &root);
        if update_copy {
            let mut child = values(&fs, &child_layout());
            child[8]["live_policy"]["seq"] = json!(root.len());
            policy["source"] = json!("parent_update");
            child.insert(8, policy);
            put(&fs, &child_layout(), &child);
        }
        let mut resumed = try_resume_with(&fs, &NoEffects).unwrap();
        assert_eq!(resumed.reconcile, []);
        resumed.sync_pending().unwrap();
        drop(resumed);
        assert_eq!(child_outcomes(&fs, op).len(), 1);
        assert_eq!(delegate_outcomes(&fs, parent).len(), 1);
    }
}

#[test]
fn child_directory_and_live_references_use_original_child_records() {
    for case in [
        "own_cwd",
        "wrong_cwd",
        "wrong_root",
        "not_policy",
        "between",
    ] {
        let (fs, parent, op) = prepared();
        let mut child = values(&fs, &child_layout());
        match case {
            "own_cwd" | "wrong_cwd" => {
                child[0]["worktree"] = json!("/child");
                child[9]["cwd"] = if case == "own_cwd" {
                    json!("/child")
                } else {
                    json!("/work/proj")
                };
            }
            "wrong_root" => child[8]["live_policy"]["session"] = json!(CHILD),
            "not_policy" => child[8]["live_policy"]["seq"] = json!(1),
            "between" => {
                let policy = child[1].clone();
                child.insert(9, policy);
            }
            _ => unreachable!(),
        }
        put(&fs, &child_layout(), &child);
        if case == "own_cwd" {
            let mut resumed = try_resume_with(&fs, &NoEffects).unwrap();
            assert_eq!(resumed.reconcile, []);
            resumed.sync_pending().unwrap();
            drop(resumed);
            assert_eq!(child_outcomes(&fs, op).len(), 1);
        } else {
            uncertain(&fs, parent, op);
        }
    }
}

#[test]
fn original_child_outcome_verdict_and_unknown_ownership_take_precedence() {
    for state in ["outcome", "verdict", "unknown"] {
        let (root, parent) = delegating();
        let mut child = root.child(parent);
        let op = append_read(&mut child, "read_output", 1);
        if state == "verdict" {
            child.reconcile(op, "stored");
        } else {
            child.outcome(op, (state == "unknown").then_some(Ownership::Unknown));
        }
        let fs = crash_both(root, child);
        let mut resumed = try_resume_with(&fs, &NoEffects).unwrap();
        if state == "unknown" {
            let [entry] = resumed.reconcile.clone().try_into().unwrap();
            assert_eq!(entry.kind, ReconcileKind::Ownership);
            assert!(resumed.replay.operations.tools[&parent].outcome.is_none());
            resumed
                .reconcile(&entry, Action::Acknowledge { note: "seen" })
                .unwrap();
        }
        assert_eq!(resumed.reconcile, []);
        resumed.sync_pending().unwrap();
        drop(resumed);
        let [outcome] = child_outcomes(&fs, op).try_into().unwrap();
        assert_eq!(
            outcome.status,
            if state == "verdict" {
                ToolStatus::Reconciled
            } else {
                ToolStatus::Ok
            }
        );
        assert_eq!(delegate_outcomes(&fs, parent).len(), 1);
        assert_eq!(try_resume_with(&fs, &NoEffects).unwrap().reconcile, []);
    }
}

#[test]
fn child_rotation_cannot_replace_the_original_directory_binding() {
    for changed in [false, true] {
        let (root, parent) = delegating();
        let mut child = root.child(parent);
        let op = append_read(&mut child, "read_output", 1);
        child.writer.rotate().unwrap();
        let fs = crash_both(root, child);
        if changed {
            for segment in [1, 2] {
                let path = child_layout().segment(segment);
                let mut bytes = Vec::new();
                for line in String::from_utf8(fs.snapshot()[&path].clone())
                    .unwrap()
                    .lines()
                {
                    let mut record: serde_json::Value = serde_json::from_str(line).unwrap();
                    if segment == 2 && record["type"] == "header" {
                        record["worktree"] = json!("/other");
                    }
                    if record["type"] == "segment_closed" {
                        record["next_header"]["worktree"] = json!("/other");
                    }
                    serde_json::to_writer(&mut bytes, &record).unwrap();
                    bytes.push(b'\n');
                }
                fs.put(&path, &bytes);
            }
            uncertain(&fs, parent, op);
        } else {
            let mut resumed = try_resume_with(&fs, &NoEffects).unwrap();
            assert_eq!(resumed.reconcile, []);
            resumed.sync_pending().unwrap();
        }
    }
}

#[test]
fn matching_lowered_mode_history_preserves_the_original_child_read_proof() {
    let (fs, parent, op) = prepared();
    let mut root = values(&fs, &layout());
    let mut child = values(&fs, &child_layout());
    root[1]["lowered_from"] = json!("auto-edit");
    child[1]["lowered_from"] = json!("auto-edit");
    put(&fs, &layout(), &root);
    put(&fs, &child_layout(), &child);
    let resumed = try_resume_with(&fs, &NoEffects).unwrap();
    assert_eq!(resumed.reconcile, []);
    assert!(resumed.replay.operations.tools[&parent].outcome.is_some());
    assert_eq!(child_outcomes(&fs, op)[0].status, ToolStatus::Interrupted);
}
