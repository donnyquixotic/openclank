use super::*;

#[test]
fn colliding_operations_and_payload_keys_use_their_owning_session() {
    let (mut root, delegate) = delegating();
    let mut child = root.child(delegate);
    while child.writer.next_seq() < root.writer.next_seq() {
        child.input("padding", InputState::Queued);
    }
    let key = PayloadKey::of_field(Seq(99), "args").unwrap();
    let mut ops = Vec::new();
    for (builder, layout, word) in [
        (&mut root, layout(), "/root"),
        (&mut child, child_layout(), "/child"),
    ] {
        let bytes = serde_json::to_vec(&json!({"argv":[word]})).unwrap();
        builder.fs.put(&layout.payload(&key), &bytes);
        ops.push(super::super::details::command(
            builder,
            word,
            Spill::Spilled(PayloadRef {
                payload: key.clone(),
                bytes: bytes.len() as u64,
                hash: ContentHash::of(&bytes),
            }),
        ));
    }
    assert_eq!(ops[0], ops[1]);
    drop(child.crash());
    let fs = root.crash();
    let mut recovered = resume_fs(&fs);
    assert_eq!(recovered.reconcile.len(), 2);
    for entry in &recovered.reconcile {
        let expected = if entry.session == session_id() {
            "/root"
        } else {
            "/child"
        };
        let details = recovered.reconcile_details(entry).unwrap();
        assert_eq!(details.operation.intent.as_ref().unwrap().cwd, expected);
        assert_eq!(details.arguments.unwrap()["argv"], json!([expected]));
        assert_eq!(
            details.operation.process.as_ref().unwrap().pgid,
            if expected == "/root" { 41 } else { 91 }
        );
    }
    assert_eq!(recovered.automatic_closures(), 0);
    recovered.reconcile_all(Verdict::Failed).unwrap();
    assert_eq!(recovered.automatic_closures(), 0);
    drop(recovered);
    let again = resume_fs(&fs);
    assert_eq!(again.reconcile, []);
    assert_eq!(again.automatic_closures(), 0);
    assert_eq!(again.records().iter().filter(|record| matches!(&record.body, RecordBody::ToolOutcome(outcome) if outcome.op == delegate)).count(), 1);
}

#[test]
fn automatic_counts_include_a_completed_child_before_it_is_released() {
    let (root, delegate) = delegating();
    let mut child = root.child(delegate);
    let request = child.reserve(Purpose::Turn, "0.1");
    drop(child.crash());
    let fs = root.crash();
    let recovered = resume_fs(&fs);
    assert_eq!(recovered.automatic_closures(), 2);
    assert_eq!(recovered.reconcile, []);
    assert!(child_records_of(&fs).iter().any(|record| matches!(&record.body, RecordBody::RequestOutcome(outcome) if outcome.op == request)));
    drop(recovered);
    assert_eq!(resume_fs(&fs).automatic_closures(), 0);
}
