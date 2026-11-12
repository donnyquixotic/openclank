use super::*;
use std::borrow::Cow;

pub(super) fn command(builder: &mut Builder, word: &str, args: Spill<JsonObject>) -> Seq {
    let op = builder.writer.next_seq();
    builder.append(RecordBody::ToolCall(ToolCall {
        op,
        call_id: String::new(),
        tool: "shell".into(),
        args_display: "stale display".into(),
        origin: Origin::User,
    }));
    builder.decide(op, Decision::Allow, None);
    builder.append(RecordBody::ToolIntent(ToolIntent {
        op,
        tool: "shell".into(),
        args,
        intent_hash: hash(),
        cwd: word.into(),
        preimage: Some(None),
        after: None,
        observed_absent: Vec::new(),
        sandbox: unsandboxed(),
        read_execution: None,
        env_policy: hash(),
        timeout_ms: 10,
        policy: Seq(2),
        child: Some(None),
        child_budget_usd: Some(None),
    }));
    builder.append(RecordBody::ProcessStarted(ProcessStarted {
        op,
        supervisor: ProcessIdentity {
            pid: 40,
            start_time: 7,
            boot_id: "boot".into(),
        },
        pgid: if word == "/child" { 91 } else { 41 },
    }));
    op
}

#[test]
fn details_borrow_inline_arguments_and_reject_unlisted_entries() {
    let mut builder = Builder::new(PermissionMode::Ask);
    command(
        &mut builder,
        "/root",
        Spill::Inline(serde_json::from_value(json!({"argv":["root"]})).unwrap()),
    );
    let fs = builder.crash();
    let mut recovered = resume_fs(&fs);
    let entry = recovered.reconcile[0].clone();
    let details = recovered.reconcile_details(&entry).unwrap();
    assert!(matches!(details.arguments, Some(Cow::Borrowed(_))));
    assert_eq!(details.operation.intent.as_ref().unwrap().cwd, "/root");
    let mut unrelated = entry.clone();
    unrelated.session = child_id();
    assert!(recovered.reconcile_details(&unrelated).is_none());
    unrelated = entry.clone();
    unrelated.op = Some(Seq(999));
    assert!(recovered.reconcile_details(&unrelated).is_none());
    recovered
        .reconcile(
            &entry,
            Action::Verdict {
                verdict: Verdict::Done,
                note: "",
                stop: None,
            },
        )
        .unwrap();
    assert!(recovered.reconcile_details(&entry).is_none());
}

#[test]
fn spilled_arguments_are_validated_without_losing_the_tool_fallback() {
    for bytes in [
        Some(&b"{\"argv\":[\"ok\"]}"[..]),
        None,
        Some(&b"{\"argv\":[\"ok\"]"[..]),
        Some(&b"{\"argv\":[\"bad\"]}"[..]),
        Some(&b"{\"argv\":[\"ok\"]} "[..]),
    ] {
        let mut builder = Builder::new(PermissionMode::Ask);
        let key = PayloadKey::of_field(Seq(5), "args").unwrap();
        let original = b"{\"argv\":[\"ok\"]}";
        if let Some(bytes) = bytes {
            builder.fs.put(&layout().payload(&key), bytes);
        }
        command(
            &mut builder,
            "/root",
            Spill::Spilled(PayloadRef {
                payload: key,
                bytes: original.len() as u64,
                hash: ContentHash::of(original),
            }),
        );
        let fs = builder.crash();
        let recovered = resume_fs(&fs);
        let details = recovered
            .reconcile_details(&recovered.reconcile[0])
            .unwrap();
        assert_eq!(details.operation.call.tool, "shell");
        assert_eq!(details.arguments.is_some(), bytes == Some(&original[..]));
        if details.arguments.is_some() {
            assert!(matches!(details.arguments, Some(Cow::Owned(_))));
        }
    }
    let mut builder = Builder::new(PermissionMode::Ask);
    let key = PayloadKey::of_field(Seq(5), "args").unwrap();
    builder.fs.put(&layout().payload(&key), b"[]");
    command(
        &mut builder,
        "/root",
        Spill::Spilled(PayloadRef {
            payload: key,
            bytes: 2,
            hash: ContentHash::of(b"[]"),
        }),
    );
    let fs = builder.crash();
    let recovered = resume_fs(&fs);
    assert!(
        recovered
            .reconcile_details(&recovered.reconcile[0])
            .unwrap()
            .arguments
            .is_none()
    );
}
