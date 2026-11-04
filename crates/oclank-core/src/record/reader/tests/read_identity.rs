//! Read identity failures precede tail repair, rotation and payload collection.

use super::*;
use crate::record::read_intent::tests::intent;

type Invalid = (Vec<RecordBody>, Op, ReadIdentityErrorKind);

fn call(op: u64, tool: &str) -> RecordBody {
    RecordBody::ToolCall(ToolCall {
        op: Seq(op),
        call_id: "call_1".to_owned(),
        tool: tool.to_owned(),
        args_display: String::new(),
        origin: Origin::User,
    })
}

fn opening_kinds() -> Vec<RecordBody> {
    [
        json!({"type":"request_reserved","op":2,"attempt":1,"purpose":"turn",
            "role":"implementer","endpoint":"local","model":"m","reservation_usd":"0",
            "budget_remaining_usd":null,"prefix_hash":"a".repeat(64),"output_limit":10}),
        json!({"type":"undo_intent","op":2,"checkpoint":1,"paths":[]}),
        json!({"type":"compaction_started","op":2,"turn":1,"trigger":"manual",
            "episode":2,"attempt":1,"request_op":9}),
    ]
    .into_iter()
    .map(|value| serde_json::from_value(value).unwrap())
    .collect()
}

fn orphans() -> Vec<Invalid> {
    let mut cases = Vec::new();
    for op in [0, 1, 2, 9] {
        let mut orphan = intent();
        orphan.op = Seq(op);
        cases.push((
            vec![title("no opening"), RecordBody::ToolIntent(orphan)],
            Seq(op),
            ReadIdentityErrorKind::MissingOpening,
        ));
    }
    for name in ["read_output", "read", "list", "grep"] {
        let mut old = intent();
        old.tool = name.to_owned();
        old.read_execution = None;
        cases.push((
            vec![title("no opening"), RecordBody::ToolIntent(old)],
            Seq(2),
            ReadIdentityErrorKind::MissingOpening,
        ));
    }
    cases
}

fn broken() -> Vec<Invalid> {
    use ReadIdentityErrorKind::{
        ConflictingOpening, DelegationClaim, IntentBeforeOpening, MissingOpening,
        OtherOperationKind,
    };
    let mut cases = orphans();
    cases.push((
        vec![
            call(2, "read"),
            RecordBody::ToolIntent(intent()),
            call(2, "shell"),
        ],
        Seq(2),
        ConflictingOpening,
    ));
    let mut changed = intent();
    changed.op = Seq(3);
    cases.push((
        vec![call(3, "read"), RecordBody::ToolIntent(changed.clone())],
        Seq(3),
        ConflictingOpening,
    ));
    cases.push((
        vec![RecordBody::ToolIntent(changed), call(3, "read")],
        Seq(3),
        IntentBeforeOpening,
    ));
    for opening in opening_kinds() {
        cases.push((
            vec![call(2, "read"), RecordBody::ToolIntent(intent()), opening],
            Seq(2),
            OtherOperationKind,
        ));
    }
    let mut child = intent();
    child.child = Some(Some(SessionId::generate()));
    let mut budget = intent();
    budget.child_budget_usd = Some(Some("0.1".parse().unwrap()));
    for changed in [child.clone(), budget] {
        cases.push((
            vec![call(2, "read"), RecordBody::ToolIntent(changed)],
            Seq(2),
            DelegationClaim,
        ));
    }
    child.op = Seq(9);
    cases.push((
        vec![title("no opening"), RecordBody::ToolIntent(child)],
        Seq(9),
        MissingOpening,
    ));
    cases
}

fn install(bodies: &[RecordBody]) -> SimFs {
    let fs = session(0);
    let mut bytes = file(&fs, 1);
    for (index, body) in bodies.iter().enumerate() {
        let record = Record {
            seq: Seq(u64::try_from(index).unwrap() + 2),
            at: "t".to_owned(),
            body: body.clone(),
            redacted: false,
        };
        bytes.extend(serde_json::to_vec(&record).unwrap());
        bytes.push(b'\n');
    }
    fs.put(&layout().segment(1), &bytes);
    fs
}

fn assert_identity_refused(fs: &SimFs, expected_op: Op, expected_kind: ReadIdentityErrorKind) {
    let expected_session: SessionId =
        serde_json::from_value(json!("019a6d0e-7c00-7000-8000-000000000001")).unwrap();
    assert_refused_unchanged(fs, |error| {
        let message = error.to_string();
        assert!(message.contains("read operation"));
        assert!(!message.contains("/work/proj"));
        matches!(error, OpenError::InconsistentRead { session, op, kind }
            if *session == expected_session && *op == expected_op && *kind == expected_kind)
    });
}

#[test]
fn read_identity_refuses_before_torn_tail_repair_and_gc() {
    for (bodies, op, kind) in broken() {
        let fs = install(&bodies);
        let mut bytes = file(&fs, 1);
        bytes.extend_from_slice(br#"{"seq":"#);
        fs.put(&layout().segment(1), &bytes);
        fs.put(&layout().repair_marker_tmp(), b"leftover");
        fs.put(
            &layout().payload(&PayloadKey::try_from("99-result".to_owned()).unwrap()),
            b"orphan",
        );
        assert_identity_refused(&fs, op, kind);
    }
}

#[test]
fn read_identity_refuses_before_interrupted_rotation_completes() {
    let fs = new_fs();
    let mut writer = start(&fs).unwrap();
    writer.append(call(2, "read_output")).unwrap();
    writer.append(RecordBody::ToolIntent(intent())).unwrap();
    writer.rotate().unwrap();
    drop(writer);
    fs.remove(&layout().segment(2)).unwrap();
    let text = String::from_utf8(file(&fs, 1)).unwrap();
    let mut records: Vec<Record> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    records[1].body = title("no opening");
    let bytes: Vec<u8> = records
        .iter()
        .flat_map(|record| {
            let mut line = serde_json::to_vec(record).unwrap();
            line.push(b'\n');
            line
        })
        .collect();
    fs.put(&layout().segment(1), &bytes);
    assert_identity_refused(&fs, Seq(2), ReadIdentityErrorKind::MissingOpening);
}

#[test]
fn readable_missing_evidence_and_non_read_records_keep_their_shape() {
    for name in ["read_output", "read", "list", "grep", "shell"] {
        let mut old = intent();
        old.tool = name.to_owned();
        old.read_execution = None;
        old.preimage = None;
        old.child = None;
        old.child_budget_usd = None;
        old.sandbox.signals_scoped = None;
        let bodies = vec![call(2, name), RecordBody::ToolIntent(old)];
        let fs = install(&bodies);
        let opened = reopen(&fs);
        assert_eq!(
            opened.records[1..]
                .iter()
                .map(|record| record.body.clone())
                .collect::<Vec<_>>(),
            bodies
        );
    }
    let mut legacy = intent();
    legacy.tool = "shell".to_owned();
    legacy.read_execution = None;
    let fs = install(&[title("not an opening"), RecordBody::ToolIntent(legacy)]);
    assert!(try_open(&fs).is_ok());
    assert!(
        try_open(&install(&[call(0, "read")])).is_ok(),
        "no intent is the unchanged pre-intent path"
    );
}

#[test]
fn candidate_membership_uses_original_mentions_and_marker() {
    let mut marked = intent();
    marked.tool = "shell".to_owned();
    marked.child = Some(Some(SessionId::generate()));
    assert_identity_refused(
        &install(&[call(2, "shell"), RecordBody::ToolIntent(marked)]),
        Seq(2),
        ReadIdentityErrorKind::DelegationClaim,
    );
    let mut renamed = intent();
    renamed.tool = "shell".to_owned();
    renamed.read_execution = None;
    renamed.child_budget_usd = Some(Some("0.1".parse().unwrap()));
    assert_identity_refused(
        &install(&[call(2, "read"), RecordBody::ToolIntent(renamed)]),
        Seq(2),
        ReadIdentityErrorKind::DelegationClaim,
    );
    let mut first = intent();
    first.child = Some(Some(SessionId::generate()));
    let mut later = intent();
    later.tool = "shell".to_owned();
    later.read_execution = None;
    assert_identity_refused(
        &install(&[
            call(2, "shell"),
            RecordBody::ToolIntent(first),
            RecordBody::ToolIntent(later),
        ]),
        Seq(2),
        ReadIdentityErrorKind::DelegationClaim,
    );
    let mut later_budget = intent();
    later_budget.tool = "shell".to_owned();
    later_budget.read_execution = None;
    later_budget.child_budget_usd = Some(Some("0.1".parse().unwrap()));
    assert_identity_refused(
        &install(&[
            call(2, "shell"),
            RecordBody::ToolIntent(intent()),
            RecordBody::ToolIntent(later_budget),
        ]),
        Seq(2),
        ReadIdentityErrorKind::DelegationClaim,
    );
}

#[test]
fn repeated_intents_and_other_admission_disagreements_remain_readable() {
    let mut later = intent();
    later.tool = "shell".to_owned();
    later.read_execution = None;
    let bodies = vec![
        call(2, "read"),
        RecordBody::ToolIntent(intent()),
        RecordBody::ToolIntent(later),
    ];
    let fs = install(&bodies);
    let opened = reopen(&fs);
    assert_eq!(opened.records.len(), 4);
    assert_eq!(opened.records[3].body, bodies[2]);
}
