//! Sessions that must be refused with nothing changed.

use super::recovery::torn_session;
use super::*;

fn marker(segment: u32, offset: u64, expected_seq: u64) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "segment": segment,
        "offset": offset,
        "dropped_bytes": 5,
        "dropped_prefix": "torn",
        "expected_seq": expected_seq,
    }))
    .unwrap()
}

fn corrupt_first_input(fs: &SimFs) {
    let text = String::from_utf8(file(fs, 1)).unwrap();
    let mut lines: Vec<&str> = text.lines().collect();
    lines[1] = "not json";
    let mut bytes = lines.join("\n");
    if text.ends_with('\n') {
        bytes.push('\n');
    }
    fs.put(&layout().segment(1), bytes.as_bytes());
}

#[test]
fn a_pending_repair_does_not_touch_a_corrupt_session() {
    let fs = torn_session(5);
    let offset = file(&session(2), 1).len() as u64 - 40;
    corrupt_first_input(&fs);
    fs.put(&layout().repair_marker(), &marker(1, offset, 3));
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_leftover_marker_tmp_stays_in_a_corrupt_session() {
    let fs = session(2);
    corrupt_first_input(&fs);
    fs.put(&layout().repair_marker_tmp(), b"{\"segme");
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_marker_over_a_finished_repair_stays_in_a_corrupt_session() {
    let fs = session(2);
    let offset = file(&fs, 1).len() as u64;
    let line = serde_json::to_string(&Record {
        seq: Seq(4),
        at: "2026-11-03T09:00:00.000Z".to_owned(),
        body: RecordBody::Repair(Repair {
            dropped_bytes: 5,
            dropped_prefix: "torn".to_owned(),
        }),
        redacted: false,
    })
    .unwrap();
    let bytes = [file(&fs, 1), line.into_bytes(), b"\n".to_vec()].concat();
    fs.put(&layout().segment(1), &bytes);
    fs.put(&layout().repair_marker(), &marker(1, offset, 4));
    corrupt_first_input(&fs);
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_marker_inside_a_line_is_corruption() {
    let fs = torn_session(5);
    let offset = file(&session(2), 1).len() as u64 - 40;
    fs.put(&layout().repair_marker(), &marker(1, offset, 3));
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_marker_whose_seq_does_not_follow_is_corruption() {
    let fs = session(1);
    let offset = file(&fs, 1).len() as u64;
    let bytes = [file(&fs, 1), b"{\"torn".to_vec()].concat();
    fs.put(&layout().segment(1), &bytes);
    fs.put(&layout().repair_marker(), &marker(1, offset, 9));
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_marker_on_an_earlier_segment_is_corruption() {
    let fs = rotated_session();
    let offset = file(&fs, 1).len() as u64;
    fs.put(&layout().repair_marker(), &marker(1, offset, 9));
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn a_marker_after_a_closing_record_is_corruption() {
    let fs = rotated_session();
    fs.remove_for_test(&layout().segment(2));
    let offset = file(&fs, 1).len() as u64;
    let bytes = [file(&fs, 1), b"{\"torn".to_vec()].concat();
    fs.put(&layout().segment(1), &bytes);
    fs.put(&layout().repair_marker(), &marker(1, offset, 4));
    assert_refused_unchanged(&fs, is_corrupt);
}

#[test]
fn bytes_after_a_closing_record_are_refused() {
    let fs = rotated_session();
    fs.remove_for_test(&layout().segment(2));
    let bytes = [file(&fs, 1), b"{\"seq\":4".to_vec()].concat();
    fs.put(&layout().segment(1), &bytes);
    assert_refused_unchanged(&fs, is_corrupt);
}

fn with_forged_successor(find: &str, replace: &str) -> SimFs {
    let fs = rotated_session();
    fs.remove_for_test(&layout().segment(2));
    let text = String::from_utf8(file(&fs, 1)).unwrap();
    let last = text.lines().last().unwrap();
    let forged = last.replacen(find, replace, 1);
    assert_ne!(forged, last, "{find} is not in the closing record");
    fs.put(&layout().segment(1), text.replace(last, &forged).as_bytes());
    fs
}

#[test]
fn a_closing_record_that_describes_another_segment_is_refused() {
    let session_id = "019a6d0e-7c00-7000-8000-000000000001";
    let other_id = "019a6d0e-7c00-7000-8000-000000000002";
    for (find, replace) in [
        ("\"segment\":2", "\"segment\":1"),
        ("\"segment\":2", "\"segment\":3"),
        ("\"first_seq\":4", "\"first_seq\":9"),
        ("\"previous\":\"records-000001.jsonl\"", "\"previous\":null"),
        (session_id, other_id),
        ("\"next_header\":{\"seq\":4", "\"next_header\":{\"seq\":9"),
        (
            "\"next\":\"records-000002.jsonl\"",
            "\"next\":\"records-000009.jsonl\"",
        ),
    ] {
        let fs = with_forged_successor(find, replace);
        assert_refused_unchanged(&fs, is_corrupt);
    }
}

#[test]
fn malformed_present_offerings_are_corrupt_before_repairs_or_gc() {
    for tools in [
        json!(null),
        json!(true),
        json!([3]),
        json!([""]),
        json!(["read", "read"]),
        json!(["read", "list"]),
        json!(["user_shell"]),
        json!(["x".repeat(257)]),
        json!(
            (0..1000)
                .map(|n| format!("{n:04}{}", "x".repeat(252)))
                .collect::<Vec<_>>()
        ),
    ] {
        let fs = session(1);
        let header = String::from_utf8(file(&fs, 1))
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .to_owned();
        let turn = json!({"seq":2,"at":"t","type":"turn_started","turn":1,"inputs":[],"tools":tools,"policy":1,"bindings":1,"depth":0,"context":{"prefix_hash":"a".repeat(64),"estimated_tokens":0}});
        fs.put(
            &layout().segment(1),
            format!("{header}\n{turn}\n").as_bytes(),
        );
        fs.put(&layout().repair_marker_tmp(), b"leftover");
        fs.put(
            &layout().payload(&PayloadKey::try_from("99-result".to_owned()).unwrap()),
            b"orphan",
        );
        assert_refused_unchanged(&fs, is_corrupt);
    }
}

#[test]
fn malformed_read_markers_or_intended_state_refuse_before_mutation() {
    use crate::record::read_intent::tests::intent;
    for (field, value) in [
        ("read_execution", json!(null)),
        ("read_execution", json!("unknown")),
        ("read_execution", json!({"in_process":null})),
        ("after", json!(null)),
        ("after", json!({})),
        ("after", json!({"hash":"a".repeat(64),"mode":"unsupported"})),
        ("after", json!(["a".repeat(64), "100644"])),
        (
            "after",
            json!({"hash":"a".repeat(64),"mode":{"100644":null}}),
        ),
    ] {
        let fs = session(1);
        let header = String::from_utf8(file(&fs, 1))
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .to_owned();
        let mut record = serde_json::to_value(Record {
            seq: Seq(2),
            at: "t".to_owned(),
            body: RecordBody::ToolIntent(intent()),
            redacted: false,
        })
        .unwrap();
        record[field] = value;
        fs.put(
            &layout().segment(1),
            format!("{header}\n{record}\n").as_bytes(),
        );
        fs.put(&layout().repair_marker_tmp(), b"leftover");
        fs.put(
            &layout().payload(&PayloadKey::try_from("99-result".to_owned()).unwrap()),
            b"orphan",
        );
        assert_refused_unchanged(&fs, is_corrupt);
    }
}

#[test]
fn present_null_signal_evidence_refuses_before_repairs_or_gc() {
    for marker in [None, Some(ReadExecution::InProcess)] {
        let fs = session(1);
        let header = String::from_utf8(file(&fs, 1)).unwrap();
        let header = header.lines().next().unwrap();
        let mut intent = read_intent::tests::intent();
        intent.read_execution = marker;
        let mut record = serde_json::to_value(Record {
            seq: Seq(2),
            at: "t".to_owned(),
            body: RecordBody::ToolIntent(intent),
            redacted: false,
        })
        .unwrap();
        record["sandbox"]["signals_scoped"] = json!(null);
        fs.put(
            &layout().segment(1),
            format!("{header}\n{record}\n").as_bytes(),
        );
        fs.put(&layout().repair_marker_tmp(), b"leftover");
        fs.put(
            &layout().payload(&PayloadKey::try_from("99-result".to_owned()).unwrap()),
            b"orphan",
        );
        assert_refused_unchanged(&fs, is_corrupt);
    }
}

#[test]
fn alternate_evidence_shapes_refuse_before_repairs_or_gc() {
    for raw in tests::canonical::malformed_evidence() {
        let fs = session(1);
        let header = String::from_utf8(file(&fs, 1)).unwrap();
        let header = header.lines().next().unwrap();
        let raw = String::from_utf8(raw).unwrap();
        let content =
            if serde_json::from_str::<serde_json::Value>(&raw).unwrap()["type"] == "header" {
                format!("{raw}\n")
            } else {
                format!("{header}\n{raw}\n")
            };
        fs.put(&layout().segment(1), content.as_bytes());
        fs.put(&layout().repair_marker_tmp(), b"leftover");
        fs.put(
            &layout().payload(&PayloadKey::try_from("99-result".to_owned()).unwrap()),
            b"orphan",
        );
        assert_refused_unchanged(&fs, is_corrupt);
    }
}
