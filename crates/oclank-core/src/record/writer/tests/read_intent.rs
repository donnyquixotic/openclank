//! Invalid fixed read fields are refused without damaging the record writer.

use super::*;
use crate::record::read_intent::tests::intent;

#[test]
fn only_fixed_builtin_read_intents_are_published() {
    for name in ["read_output", "read", "list", "grep"] {
        let fs = new_fs();
        let mut writer = create(&fs);
        let mut original = intent();
        original.tool = name.to_owned();
        writer
            .append(RecordBody::ToolCall(ToolCall {
                op: original.op,
                call_id: "read-call".to_owned(),
                tool: name.to_owned(),
                args_display: String::new(),
                origin: Origin::User,
            }))
            .unwrap();
        let appended = writer
            .append(RecordBody::ToolIntent(original.clone()))
            .unwrap();
        let opened = open(Arc::new(fs.crash(0)), Arc::new(Redactor::new()), layout()).unwrap();
        assert!(opened.records.contains(&appended.record));
        let replay = Replay::fold(&opened.records, &opened.writer.payloads()).unwrap();
        assert!(!replay.operations.tools[&original.op].is_confined());
        assert_eq!(appended.record.body, RecordBody::ToolIntent(original));
    }
}

#[test]
fn every_invalid_fixed_read_field_refuses_before_io() {
    let changes: &[fn(&mut ToolIntent)] = &[
        |value| value.tool = "shell".to_owned(),
        |value| value.preimage = None,
        |value| value.child = None,
        |value| value.child_budget_usd = None,
        |value| value.sandbox.signals_scoped = None,
        |value| {
            value.preimage = Some(Some(Preimage {
                path: "/work/proj/f".to_owned(),
                hash: ContentHash::of(b"before"),
                mode: Some(Mode::Regular),
            }));
        },
        |value| {
            value.after = Some(AfterImage {
                hash: ContentHash::of(b"after"),
                mode: Some(Mode::Regular),
            });
        },
        |value| value.observed_absent.push("/work/proj/f".to_owned()),
        |value| value.sandbox.applied = SandboxKind::Landlock,
        |value| value.sandbox.network = true,
        |value| value.sandbox.signals_scoped = Some(true),
        |value| value.env_policy = ContentHash::of(b"wrong environment"),
        |value| value.timeout_ms = 0,
        |value| value.child = Some(Some(new_session().id)),
        |value| value.child_budget_usd = Some(Some("0.1".parse().unwrap())),
    ];
    for change in changes {
        let fs = new_fs();
        let mut writer = create(&fs);
        let mut invalid = intent();
        change(&mut invalid);
        let decoded: ToolIntent =
            serde_json::from_value(serde_json::to_value(&invalid).unwrap()).unwrap();
        assert_eq!(decoded, invalid);
        assert!(!decoded.has_read_shape());
        let before = fs.snapshot();
        let steps = fs.steps();
        let next = writer.next_seq();
        assert!(matches!(
            writer.append(RecordBody::ToolIntent(invalid)),
            Err(WriteError::InvalidReadIntent)
        ));
        assert_eq!(fs.snapshot(), before);
        assert_eq!(fs.steps(), steps);
        assert_eq!(writer.next_seq(), next);
        assert!(writer.damage().is_none());
        writer.append(RecordBody::ToolIntent(intent())).unwrap();
    }
}

#[test]
fn unmarked_old_intents_keep_their_historical_shape() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let mut old = intent();
    old.tool = "shell".to_owned();
    old.read_execution = None;
    let appended = writer.append(RecordBody::ToolIntent(old.clone())).unwrap();
    let encoded: Value = serde_json::from_str(&appended.line).unwrap();
    assert!(encoded.get("read_execution").is_none());
    assert!(encoded.get("after").is_none());
    assert_eq!(appended.record.body, RecordBody::ToolIntent(old));
}
