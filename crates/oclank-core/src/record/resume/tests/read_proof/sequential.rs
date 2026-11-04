//! Earlier blocks terminate in order before the candidate's admission.

use super::order::renumber;
use super::*;

fn predecessors() -> (SimFs, Seq, Vec<serde_json::Value>) {
    let (b, op) = prepared("read_output");
    let fs = b.crash();
    let mut records = values(&fs);
    let mut before = Vec::new();
    let mut blocks = Vec::new();
    for index in 0..2 {
        let mut block = records[5]["content"][0].clone();
        block["id"] = json!(format!("p{index}"));
        block["name"] = json!("historical_unknown");
        block["args"] = json!({"no_schema_is_replayed":true});
        blocks.push(block.clone());
        let mut call = records[7].clone();
        let seq = 11 + index * 2;
        call["seq"] = json!(seq);
        call["op"] = json!(seq);
        call["call_id"] = block["id"].clone();
        call["tool"] = block["name"].clone();
        call["origin"]["index"] = json!(index);
        let outcome = json!({"seq":seq+1,"at":records[0]["at"],"type":"tool_outcome",
            "op":seq,"status":"error","reason":null,"error":{"class":"pre_execution","message":"historical"},
            "exit":null,"duration_ms":0,"result":"historical","capture":null,"touched":null,
            "process":null,"edit":null,"envelope":null});
        before.extend([call, outcome]);
    }
    blocks.push(records[5]["content"][0].clone());
    records[5]["content"] = json!(blocks);
    records[7]["origin"]["index"] = json!(2);
    records.splice(7..7, before);
    (fs, op, records)
}

#[test]
fn only_continuing_predecessor_terminals_prove_admission_without_revalidation() {
    for (status, reason, accepted) in [
        ("ok", None, true),
        ("error", None, true),
        ("denied", None, true),
        ("not_executed", Some("disposition"), true),
        ("not_executed", Some("not_offered"), true),
        ("not_executed", None, false),
        ("not_executed", Some("resumed"), false),
        ("not_executed", Some("expired"), false),
        ("cancelled", None, false),
        ("timeout", None, false),
        ("interrupted", None, false),
        ("reconciled", None, false),
    ] {
        let (fs, op, mut records) = predecessors();
        records[8]["status"] = json!(status);
        records[8]["reason"] = json!(reason);
        if reason == Some("disposition") {
            records[5]["content"][0]["disposition"] = json!({"not_executable":"duplicate"});
        }
        let op = renumber(&mut records, op);
        put(&fs, &records);
        if accepted {
            interrupted(&fs, op);
        } else {
            uncertain(&fs, op);
        }
    }
}

#[test]
fn prior_blocks_need_unique_ordered_calls_and_outcomes_and_later_calls_wait() {
    for case in [
        "missing_call",
        "missing_outcome",
        "duplicate_outcome",
        "crossed",
        "wrong_id",
        "later_early",
        "later_after",
    ] {
        let (fs, op, mut records) = predecessors();
        match case {
            "missing_call" => {
                records.remove(7);
                records[7]["op"] = json!(999);
            }
            "missing_outcome" => {
                records.remove(8);
            }
            "duplicate_outcome" => {
                let mut duplicate = records[8].clone();
                duplicate["seq"] = json!(15);
                records.push(duplicate);
            }
            "crossed" => records.swap(8, 9),
            "wrong_id" => records[7]["call_id"] = json!("other"),
            "later_early" | "later_after" => {
                let mut block = records[5]["content"][2].clone();
                block["id"] = json!("later");
                records[5]["content"].as_array_mut().unwrap().push(block);
                let mut later = records[11].clone();
                later["seq"] = json!(15);
                later["op"] = json!(15);
                later["call_id"] = json!("later");
                later["origin"]["index"] = json!(3);
                let position = if case == "later_early" {
                    11
                } else {
                    records.len()
                };
                records.insert(position, later);
            }
            _ => unreachable!(),
        }
        let op = renumber(&mut records, op);
        put(&fs, &records);
        if case == "later_after" {
            interrupted(&fs, op);
        } else {
            uncertain(&fs, op);
        }
    }
}
