//! Alternate encodings cannot become canonical read-recovery evidence.

use super::*;
use crate::provider::{Disposition, RejectReason};
use serde_json::Value;

fn malformed_fields(body: &RecordBody) -> Vec<(String, Value)> {
    let pairs: Vec<(&str, Value)> = match body {
        RecordBody::Header(_) => vec![(
            "/parent",
            json!(["019a6d0e-7c00-7000-8000-000000000001", 1]),
        )],
        RecordBody::Policy(_) => vec![
            ("/mode", json!({"ask":null})),
            ("/source", json!({"parent_update":null})),
            ("/sandbox/kind", json!({"none":null})),
            ("/sandbox", json!([true, "none", null])),
        ],
        RecordBody::PermissionDecided(_) => vec![
            ("/decision", json!({"allow":null})),
            (
                "/live_policy",
                json!(["019a6d0e-7c00-7000-8000-000000000001", 1]),
            ),
        ],
        RecordBody::ToolIntent(_) => vec![
            ("/sandbox", json!(["none", false, false])),
            ("/sandbox/applied", json!({"none":null})),
            ("/args", json!(["2-args", 2, "a".repeat(64)])),
        ],
        RecordBody::RequestReserved(_) => vec![("/purpose", json!({"turn":null}))],
        RecordBody::RequestOutcome(_) => vec![("/status", json!({"completed":null}))],
        RecordBody::ModelOutput(output) => {
            return output
                .content
                .iter()
                .enumerate()
                .filter_map(|(index, block)| {
                    matches!(block, StoredBlock::ToolUse { .. }).then_some(index)
                })
                .flat_map(|index| {
                    [
                        ("disposition", json!({"executable":null})),
                        ("disposition", json!({"not_executable":{"incomplete":null}})),
                        (
                            "disposition",
                            json!({"not_executable":"incomplete","extra":null}),
                        ),
                        ("disposition", json!("not_executable")),
                        ("args", json!(["2-block-0", 2, "a".repeat(64)])),
                    ]
                    .map(|(field, value)| (format!("/content/{index}/{field}"), value))
                })
                .collect();
        }
        _ => Vec::new(),
    };
    pairs
        .into_iter()
        .map(|(path, value)| (path.to_owned(), value))
        .collect()
}

pub(crate) fn malformed_evidence() -> Vec<Vec<u8>> {
    let mut cases = Vec::new();
    for record in sample_records() {
        let mut valid = serde_json::to_value(&record).unwrap();
        if !matches!(record.body, RecordBody::Header(_)) {
            valid["seq"] = json!(2);
        }
        for (path, value) in malformed_fields(&record.body) {
            let mut changed = valid.clone();
            *changed.pointer_mut(&path).unwrap() = value;
            cases.push(serde_json::to_vec(&changed).unwrap());
        }
    }
    cases
}

#[test]
fn alternate_read_evidence_shapes_are_refused() {
    let cases = malformed_evidence();
    assert!(cases.len() >= 12);
    for raw in cases {
        assert!(
            serde_json::from_slice::<Record>(&raw).is_err(),
            "{}",
            String::from_utf8_lossy(&raw)
        );
    }
}

#[test]
fn canonical_dispositions_keep_executable_and_all_rejected_forms() {
    for disposition in [
        Disposition::Executable,
        Disposition::NotExecutable(RejectReason::Unparsed),
        Disposition::NotExecutable(RejectReason::Incomplete),
        Disposition::NotExecutable(RejectReason::Credential),
        Disposition::NotExecutable(RejectReason::Duplicate),
    ] {
        let block = StoredBlock::ToolUse {
            id: "call_1".to_owned(),
            name: "read".to_owned(),
            disposition,
            args: Spill::Inline(JsonObject::new()),
            display: None,
        };
        let bytes = serde_json::to_vec(&block).unwrap();
        assert_eq!(
            serde_json::from_slice::<StoredBlock>(&bytes).unwrap(),
            block
        );
        let mut value: Value = serde_json::from_slice(&bytes).unwrap();
        value.as_object_mut().unwrap().remove("disposition");
        assert!(serde_json::from_value::<StoredBlock>(value).is_err());
    }
}

#[test]
fn canonical_evidence_strings_keep_all_valid_variants() {
    for record in sample_records() {
        let fields: &[(&str, &[&str])] = match &record.body {
            RecordBody::Policy(_) => &[
                ("/mode", &["read-only", "ask", "auto-edit", "full-auto"]),
                (
                    "/source",
                    &[
                        "initial",
                        "command",
                        "always_answer",
                        "rules_file",
                        "parent",
                        "parent_update",
                        "resume",
                    ],
                ),
                ("/sandbox/kind", &["none", "landlock", "seatbelt"]),
            ],
            RecordBody::PermissionDecided(_) => &[("/decision", &["allow", "ask", "deny"])],
            RecordBody::ToolIntent(_) => &[("/sandbox/applied", &["none", "landlock", "seatbelt"])],
            RecordBody::RequestReserved(_) => &[("/purpose", &["turn", "compaction", "title"])],
            RecordBody::RequestOutcome(_) => &[(
                "/status",
                &["completed", "cancelled", "error", "interrupted"],
            )],
            _ => &[],
        };
        for (path, strings) in fields {
            for string in *strings {
                let mut value = serde_json::to_value(&record).unwrap();
                *value.pointer_mut(path).unwrap() = json!(string);
                let raw = serde_json::to_vec(&value).unwrap();
                let decoded: Record = serde_json::from_slice(&raw).unwrap();
                assert_eq!(serde_json::to_value(decoded).unwrap(), value);
            }
        }
    }
}

#[test]
fn evidence_objects_preserve_unknown_field_and_duplicate_field_rules() {
    let sandbox: AppliedSandbox =
        serde_json::from_slice(br#"{"applied":"none","network":false,"future":true}"#).unwrap();
    assert_eq!(sandbox.signals_scoped, None);
    let reference: SessionSeq = serde_json::from_slice(
        br#"{"session":"019a6d0e-7c00-7000-8000-000000000001","seq":1,"future":true}"#,
    )
    .unwrap();
    assert_eq!(reference.seq, Seq(1));
    let parent: ParentRef = serde_json::from_slice(
        br#"{"session":"019a6d0e-7c00-7000-8000-000000000001","op":1,"future":true}"#,
    )
    .unwrap();
    assert_eq!(parent.op, Seq(1));
    assert!(
        serde_json::from_slice::<AppliedSandbox>(
            br#"{"applied":"none","applied":"landlock","network":false}"#,
        )
        .is_err()
    );
    assert!(
        serde_json::from_slice::<SessionSeq>(
            br#"{"session":"019a6d0e-7c00-7000-8000-000000000001","seq":1,"seq":2}"#,
        )
        .is_err()
    );
    assert!(
        serde_json::from_slice::<ParentRef>(
            br#"{"session":"019a6d0e-7c00-7000-8000-000000000001","op":1,"op":2}"#,
        )
        .is_err()
    );
}

#[test]
fn argument_objects_keep_inline_and_spilled_forms() {
    for args in [
        json!({"path":"f"}),
        json!({"payload":"3-args","bytes":2,"hash":"a".repeat(64)}),
    ] {
        let mut intent = read_intent::tests::intent();
        intent.read_execution = None;
        let expected: Spill<JsonObject> = serde_json::from_value(args.clone()).unwrap();
        intent.args = expected.clone();
        let mut raw = serde_json::to_value(&intent).unwrap();
        if matches!(expected, Spill::Spilled(_)) {
            raw["args"]["future"] = json!(true);
        }
        assert_eq!(
            serde_json::from_slice::<ToolIntent>(&serde_json::to_vec(&raw).unwrap()).unwrap(),
            intent
        );
        let block = StoredBlock::ToolUse {
            id: "call_1".to_owned(),
            name: "read".to_owned(),
            disposition: Disposition::Executable,
            args: expected,
            display: None,
        };
        let mut raw = serde_json::to_value(&block).unwrap();
        raw["args"] = args;
        assert_eq!(
            serde_json::from_slice::<StoredBlock>(&serde_json::to_vec(&raw).unwrap()).unwrap(),
            block
        );
    }
}
