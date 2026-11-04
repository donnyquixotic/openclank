//! Request uniqueness, turn boundaries and sequential admission use original sequences.

use std::collections::BTreeMap;

use super::*;

pub(super) fn renumber(records: &mut [serde_json::Value], op: Seq) -> Seq {
    let map: BTreeMap<_, _> = records
        .iter()
        .zip(1u64..)
        .map(|(record, seq)| (record["seq"].as_u64().unwrap(), seq))
        .collect();
    let remap = |value: &mut serde_json::Value| {
        if let Some(seq) = value.as_u64().and_then(|seq| map.get(&seq)) {
            *value = json!(seq);
        }
    };
    for record in records {
        for field in ["seq", "op", "policy", "bindings", "first_seq"] {
            if let Some(value) = record.get_mut(field) {
                remap(value);
            }
        }
        for (field, key) in [("origin", "output"), ("live_policy", "seq")] {
            if let Some(value) = record.get_mut(field).and_then(|value| value.get_mut(key)) {
                remap(value);
            }
        }
        if let Some(inputs) = record
            .get_mut("inputs")
            .and_then(serde_json::Value::as_array_mut)
        {
            for input in inputs {
                remap(input);
            }
        }
    }

    Seq(map[&op.0])
}

#[test]
fn missing_duplicate_and_out_of_order_links_cannot_be_repaired_by_resume() {
    for kind in [
        "policy",
        "request_reserved",
        "model_output",
        "request_outcome",
        "permission_decided",
        "tool_intent",
    ] {
        for duplicate in [false, true] {
            let (b, op) = prepared("read_output");
            let fs = b.crash();
            let mut records = values(&fs);
            let position = records.iter().position(|r| r["type"] == kind).unwrap();
            if duplicate {
                if kind == "policy" {
                    continue;
                }
                let mut other = records[position].clone();
                other["seq"] = json!(records.len() + 1);
                records.push(other);
            } else {
                if kind == "tool_intent" {
                    continue;
                }
                records.remove(position);
            }
            let op = renumber(&mut records, op);
            put(&fs, &records);
            uncertain(&fs, op);
        }
    }
    for (left, right) in [(4, 5), (5, 6), (7, 8), (8, 9)] {
        let (b, op) = prepared("read_output");
        let fs = b.crash();
        let mut records = values(&fs);
        records.swap(left, right);
        let op = renumber(&mut records, op);
        put(&fs, &records);
        uncertain(&fs, op);
    }
}

#[test]
fn original_terminals_verdicts_and_unexpected_process_or_approval_evidence_win() {
    for kind in [
        "process", "prompt", "answer", "verdict", "outcome", "unknown",
    ] {
        let (mut b, op) = prepared("read_output");
        match kind {
            "process" => b.process(op),
            "prompt" => b.prompt(op),
            "answer" => {
                b.answer(op, Answer::Yes);
            }
            "verdict" => b.reconcile(op, "stored verdict"),
            "outcome" => b.outcome(op, None),
            "unknown" => b.outcome(op, Some(Ownership::Unknown)),
            _ => unreachable!(),
        }
        let fs = b.crash();
        let resumed = try_resume_with(&fs, &NoEffects).unwrap();
        let tool = &resumed.replay.operations.tools[&op];
        match kind {
            "process" | "prompt" | "answer" => assert_eq!(tool.state(), ToolState::Uncertain),
            "verdict" => {
                let outcome = tool.outcome.as_ref().unwrap();
                assert_eq!(outcome.status, ToolStatus::Reconciled);
                assert_eq!(
                    outcome.result,
                    Spill::Inline("The user settled this as failed: stored verdict".to_owned())
                );
            }
            "outcome" => assert_eq!(tool.outcome.as_ref().unwrap().status, ToolStatus::Ok),
            "unknown" => {
                assert_eq!(tool.state(), ToolState::OwnershipUnknown);
                assert_eq!(resumed.reconcile[0].kind, ReconcileKind::Ownership);
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn turn_boundaries_and_latest_policy_references_are_required() {
    for case in [
        "next_turn",
        "finished",
        "snapshot",
        "stale_live",
        "current_live",
        "between",
    ] {
        let (b, op) = prepared("read_output");
        let fs = b.crash();
        let mut records = values(&fs);
        let next = records.len() + 1;
        let (mut added, position) = match case {
            "next_turn" => (records[3].clone(), 8),
            "finished" => (
                json!({"seq":next,"at":records[0]["at"],"type":"turn_finished",
                "turn":1,"reason":"cancelled","steps":0,"usage":{"input":0,"output":0,
                "cache_read":0,"cache_write":0,"reported":false},
                "cost_usd":{"charged":"0","uncertain":"0"}}),
                7,
            ),
            "snapshot" => (records[1].clone(), 3),
            "stale_live" | "current_live" => (records[1].clone(), 8),
            "between" => (records[1].clone(), 9),
            _ => unreachable!(),
        };
        added["seq"] = json!(next);
        if case == "current_live" {
            records[8]["live_policy"]["seq"] = json!(next);
        }
        records.insert(position, added);
        let op = renumber(&mut records, op);
        put(&fs, &records);
        if case == "current_live" {
            interrupted(&fs, op);
        } else {
            uncertain(&fs, op);
        }
    }
}

#[test]
fn origin_and_executable_id_are_unique_but_rejected_duplicates_are_historical() {
    for case in [
        "origin",
        "id",
        "rejected",
        "block_name",
        "block_disposition",
        "intent_name",
    ] {
        let (b, op) = prepared("read_output");
        let fs = b.crash();
        let mut records = values(&fs);
        if case == "origin" {
            let mut call = records[7].clone();
            call["seq"] = json!(records.len() + 1);
            call["op"] = call["seq"].clone();
            records.push(call);
        } else if matches!(case, "id" | "rejected") {
            let mut block = records[5]["content"][0].clone();
            if case == "rejected" {
                block["disposition"] = json!({"not_executable":"duplicate"});
            }
            records[5]["content"].as_array_mut().unwrap().push(block);
        } else if case == "intent_name" {
            records[9]["tool"] = json!("list");
            records[3]["tools"] = json!(["list", "read_output"]);
        } else if case == "block_name" {
            records[5]["content"][0]["name"] = json!("read");
        } else {
            records[5]["content"][0]["disposition"] = json!({"not_executable":"duplicate"});
        }
        put(&fs, &records);
        if case == "rejected" {
            interrupted(&fs, op);
        } else {
            uncertain(&fs, op);
        }
    }
}

#[test]
fn a_completed_retry_requires_its_original_turn_opener_and_order() {
    for case in [
        "complete",
        "wrong_purpose",
        "wrong_retry_purpose",
        "missing_opener",
        "late_opener",
        "different_turn",
    ] {
        let (b, op) = prepared("read_output");
        let fs = b.crash();
        let mut records = values(&fs);
        records[5]["attempt"] = json!(2);
        records[6]["attempt"] = json!(2);
        let mut failed = records[6].clone();
        failed["seq"] = json!(11);
        failed["attempt"] = json!(1);
        failed["status"] = json!("error");
        let mut retry = records[4].clone();
        retry["seq"] = json!(12);
        retry["attempt"] = json!(2);
        records.splice(5..5, [failed, retry]);
        match case {
            "wrong_purpose" => records[4]["purpose"] = json!("compaction"),
            "wrong_retry_purpose" => records[6]["purpose"] = json!("title"),
            "missing_opener" => {
                records.remove(4);
            }
            "late_opener" => records.swap(4, 6),
            "different_turn" => {
                let mut next = records[3].clone();
                next["seq"] = json!(13);
                records.insert(6, next);
            }
            "complete" => {}
            _ => unreachable!(),
        }
        let op = renumber(&mut records, op);
        put(&fs, &records);
        if case == "complete" {
            interrupted(&fs, op);
        } else {
            uncertain(&fs, op);
        }
    }
}
