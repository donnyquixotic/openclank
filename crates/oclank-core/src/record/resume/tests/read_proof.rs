//! Complete original root admission is required before interrupted-read settlement.

use super::read_state::{NoEffects, terminals};
use super::*;

mod order;
mod sequential;
mod sweeps;

fn prepared(name: &str) -> (Builder, Seq) {
    let mut b = Builder::new(PermissionMode::Ask);
    let op = append_read(&mut b, name, 0);
    (b, op)
}

pub(super) fn append_read(b: &mut Builder, name: &str, depth: u8) -> Seq {
    let input = b.input("go", InputState::Immediate);
    b.append(RecordBody::TurnStarted(TurnStarted {
        turn: 1,
        inputs: vec![input],
        tools: Some(OfferedTools::new(vec![name.to_owned()]).unwrap()),
        policy: Seq(2),
        bindings: Seq(2),
        depth,
        context: ContextSummary {
            prefix_hash: hash(),
            estimated_tokens: 0,
        },
    }));
    let request = b.reserve(Purpose::Turn, "0.1");
    let intent = read_intent::tests::intent();
    let output = b.append(RecordBody::ModelOutput(ModelOutput {
        op: request,
        attempt: 1,
        content: vec![StoredBlock::ToolUse {
            id: "r".to_owned(),
            name: name.to_owned(),
            disposition: Disposition::Executable,
            args: intent.args,
            display: None,
        }],
        partial: false,
        truncated_output: false,
    }));
    b.settle_request(request, 1, "0.01");
    let op = b.call(output, 0, "r", name);
    b.decide(op, Decision::Allow, None);
    let mut intent = read_intent::tests::intent();
    intent.op = op;
    intent.tool = name.to_owned();
    intent.policy = Seq(2);
    b.append(RecordBody::ToolIntent(intent));
    op
}

fn values(fs: &SimFs) -> Vec<serde_json::Value> {
    String::from_utf8(fs.snapshot()[&layout().segment(1)].clone())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn put(fs: &SimFs, records: &[serde_json::Value]) {
    let mut bytes = Vec::new();
    for record in records {
        serde_json::to_writer(&mut bytes, record).unwrap();
        bytes.push(b'\n');
    }
    fs.put(&layout().segment(1), &bytes);
}

fn interrupted(fs: &SimFs, op: Seq) {
    let mut resumed = try_resume_with(fs, &NoEffects).unwrap();
    assert_eq!(resumed.reconcile, []);
    let tool = &resumed.replay.operations.tools[&op];
    assert_eq!(tool.state(), ToolState::Settled);
    let outcome = tool.outcome.as_ref().unwrap();
    assert_eq!(
        (outcome.status, outcome.reason, outcome.duration_ms),
        (ToolStatus::Interrupted, Some(DenyReason::Resumed), 0)
    );
    assert_eq!(
        outcome.result,
        Spill::Inline("Read interrupted; no result was recorded and nothing was rerun.".to_owned())
    );
    assert_eq!(
        (outcome.error.as_ref(), outcome.exit, outcome.capture),
        (None, None, None)
    );
    assert_eq!(
        (
            &outcome.touched,
            &outcome.process,
            &outcome.edit,
            &outcome.envelope
        ),
        (&None, &None, &None, &None)
    );
    resumed.sync_pending().unwrap();
    drop(resumed);
    assert_eq!(try_resume_with(fs, &NoEffects).unwrap().reconcile, []);
    assert_eq!(
        terminals(&records_of(fs))
            .iter()
            .filter(|r| matches!(&r.body,
        RecordBody::ToolOutcome(outcome) if outcome.op == op))
            .count(),
        1
    );
}

fn uncertain(fs: &SimFs, op: Seq) {
    for _ in 0..2 {
        let resumed = try_resume_with(fs, &NoEffects).unwrap();
        assert_eq!(
            resumed.reconcile,
            [ReconcileEntry {
                session: session_id(),
                op: Some(op),
                kind: ReconcileKind::UncertainEffect,
            }]
        );
        assert!(resumed.replay.operations.tools[&op].outcome.is_none());
    }
}

#[test]
fn complete_original_root_read_admission_settles_exactly_once() {
    for name in ["read_output", "read", "list", "grep"] {
        let (b, op) = prepared(name);
        interrupted(&b.crash(), op);
    }
}

fn field_mutations() -> Vec<(&'static str, &'static str, serde_json::Value)> {
    vec![
        ("header", "parent", json!({"session":CHILD,"op":3})),
        ("tool_intent", "read_execution", json!(null)),
        ("tool_intent", "preimage", json!(null)),
        ("tool_intent", "child", json!(null)),
        ("tool_intent", "child_budget_usd", json!(null)),
        ("tool_intent", "env_policy", json!("a".repeat(64))),
        ("tool_intent", "timeout_ms", json!(0)),
        ("tool_intent", "cwd", json!("/work/proj/")),
        ("tool_intent", "cwd", json!("/work/proj/sub")),
        ("tool_intent", "cwd", json!("/work/Proj")),
        ("tool_intent", "policy", json!(1)),
        ("tool_intent", "args", json!({})),
        ("tool_intent", "observed_absent", json!(["new"])),
        (
            "tool_intent",
            "after",
            json!({"hash":"a".repeat(64),"mode":"100644"}),
        ),
        (
            "tool_intent",
            "sandbox",
            json!({"applied":"none","network":true,"signals_scoped":false}),
        ),
        (
            "tool_intent",
            "sandbox",
            json!({"applied":"landlock","network":false,"signals_scoped":false}),
        ),
        (
            "tool_intent",
            "sandbox",
            json!({"applied":"none","network":false}),
        ),
        ("permission_decided", "decision", json!("deny")),
        ("permission_decided", "decision", json!("ask")),
        ("permission_decided", "rule", json!(null)),
        ("permission_decided", "deny_reason", json!(null)),
        ("permission_decided", "rule", json!({"policy":2,"index":0})),
        (
            "permission_decided",
            "deny_reason",
            json!("secret_exclusion"),
        ),
        ("permission_decided", "policy", json!(1)),
        (
            "permission_decided",
            "live_policy",
            json!({"session":SESSION,"seq":1}),
        ),
        (
            "permission_decided",
            "live_policy",
            json!({"session":CHILD,"seq":2}),
        ),
        ("turn_started", "tools", json!(null)),
        ("turn_started", "tools", json!([])),
        ("turn_started", "tools", json!(["other"])),
        ("turn_started", "policy", json!(1)),
        ("request_reserved", "purpose", json!("title")),
        ("request_reserved", "attempt", json!(0)),
        ("model_output", "partial", json!(true)),
        ("model_output", "attempt", json!(2)),
        ("request_outcome", "attempt", json!(2)),
        ("request_outcome", "status", json!("error")),
        ("request_outcome", "status", json!("cancelled")),
        ("request_outcome", "status", json!("interrupted")),
        ("tool_call", "call_id", json!("another")),
        ("tool_call", "tool", json!("list")),
        ("tool_call", "origin", json!("user")),
        ("tool_call", "origin", json!({"output":1,"index":0})),
        ("tool_call", "origin", json!({"output":6,"index":1})),
    ]
}

#[test]
fn every_required_root_admission_field_is_original_and_complete() {
    for (kind, field, value) in field_mutations() {
        let (b, op) = prepared("read_output");
        let fs = b.crash();
        let mut records = values(&fs);
        let record = records.iter_mut().find(|r| r["type"] == kind).unwrap();
        if value.is_null() {
            assert!(record.as_object_mut().unwrap().remove(field).is_some());
        } else {
            record[field] = value;
        }
        put(&fs, &records);
        uncertain(&fs, op);
    }
}

#[test]
fn completed_read_proof_does_not_revalidate_hash_schema_usage_or_presentation() {
    for digest in ["a", "b"] {
        let (b, op) = prepared("read_output");
        let fs = b.crash();
        let mut records = values(&fs);
        for record in &mut records {
            match record["type"].as_str().unwrap() {
                "tool_intent" => {
                    record["intent_hash"] = json!(digest.repeat(64));
                    record["args"] = json!({"historical_schema":"not revalidated"});
                }
                "model_output" => {
                    record["content"][0]["args"] = json!({"historical_schema":"not revalidated"});
                    record["truncated_output"] = json!(true);
                }
                "request_outcome" => {
                    record["usage"]["reported"] = json!(false);
                    record["accounting"] = json!("uncertain");
                    record["stop_reason"] = json!("max_tokens");
                    record["error"] = json!({"class":"io","message":"diagnostic after Done"});
                }
                _ => {}
            }
        }
        put(&fs, &records);
        interrupted(&fs, op);
    }
}

#[test]
fn owned_original_argument_payloads_are_required_and_missing_is_not_empty() {
    for fault in [
        "none",
        "missing",
        "wrong_owner",
        "different",
        "length",
        "hash",
        "nonobject",
    ] {
        let (b, op) = prepared("read_output");
        let fs = b.crash();
        let mut records = values(&fs);
        for record in &mut records {
            let kind = record["type"].as_str().unwrap();
            if !matches!(kind, "tool_intent" | "model_output") {
                continue;
            }
            let is_intent = kind == "tool_intent";
            let key = format!(
                "{}-{}",
                record["seq"],
                if is_intent { "args" } else { "block-0" }
            );
            let key = if fault == "wrong_owner" && is_intent {
                "1-args".to_owned()
            } else {
                key
            };
            let bytes: &[u8] = match fault {
                "nonobject" => b"[]",
                "different" if is_intent => b"{\"different\":true}",
                _ => b"{}",
            };
            let reference =
                json!({"payload":key,"bytes":bytes.len(),"hash":ContentHash::of(bytes)});
            let args = if is_intent {
                &mut record["args"]
            } else {
                &mut record["content"][0]["args"]
            };
            *args = reference;
            if is_intent && fault == "length" {
                args["bytes"] = json!(3);
            }
            if is_intent && fault == "hash" {
                args["hash"] = json!("a".repeat(64));
            }
            if !(fault == "missing" && is_intent) {
                fs.put(
                    &layout().payload(&PayloadKey::try_from(key).unwrap()),
                    bytes,
                );
            }
        }
        put(&fs, &records);
        if fault == "none" {
            interrupted(&fs, op);
        } else {
            uncertain(&fs, op);
        }
    }
}

#[test]
fn every_rotation_binding_matches_the_first_header_without_path_access() {
    for changed in [false, true] {
        let (mut b, op) = prepared("read_output");
        b.writer.rotate().unwrap();
        let fs = b.crash();
        if changed {
            for segment in [1, 2] {
                let path = layout().segment(segment);
                let mut bytes = Vec::new();
                for line in String::from_utf8(fs.snapshot()[&path].clone())
                    .unwrap()
                    .lines()
                {
                    let mut record: serde_json::Value = serde_json::from_str(line).unwrap();
                    if segment == 2 && record["type"] == "header" {
                        record["worktree"] = json!("/different");
                    }
                    if record["type"] == "segment_closed" {
                        record["next_header"]["worktree"] = json!("/different");
                    }
                    serde_json::to_writer(&mut bytes, &record).unwrap();
                    bytes.push(b'\n');
                }
                fs.put(&path, &bytes);
            }
            uncertain(&fs, op);
        } else {
            interrupted(&fs, op);
        }
    }
}
