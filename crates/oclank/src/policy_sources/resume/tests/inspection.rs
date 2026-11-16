use super::*;

fn interrupted_edit(f: &Fixture) {
    f.uncertain();
    let text = fs::read_to_string(f.layout.segment(1)).unwrap();
    let mut records: Vec<Record> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for record in &mut records {
        match &mut record.body {
            RecordBody::ToolCall(call) => call.tool = "edit".into(),
            RecordBody::ToolIntent(intent) => {
                intent.tool = "edit".into();
                intent.args =
                    Spill::Inline(serde_json::from_value(json!({"path":"decoy"})).unwrap());
                intent.preimage = Some(Some(Preimage {
                    path: "file".into(),
                    hash: ContentHash::of(b"before"),
                    mode: Some(Mode::Regular),
                }));
                intent.after = Some(AfterImage {
                    hash: ContentHash::of(b"after"),
                    mode: Some(Mode::Regular),
                });
            }
            _ => {}
        }
    }
    let bytes = records
        .iter()
        .map(|record| serde_json::to_string(record).unwrap() + "\n")
        .collect::<String>();
    fs::write(f.layout.segment(1), bytes).unwrap();
}

#[test]
fn native_recovery_compares_the_stored_target_and_settles_it_once() {
    use std::os::unix::fs::PermissionsExt;

    for bytes in [b"after".as_slice(), b"before", b"other"] {
        let f = Fixture::new(PermissionMode::AutoEdit, &[]);
        fs::write(f.work.join("file"), bytes).unwrap();
        fs::set_permissions(f.work.join("file"), fs::Permissions::from_mode(0o644)).unwrap();
        fs::write(f.work.join("decoy"), b"after").unwrap();
        interrupted_edit(&f);
        let recovered = f.recover(|_| panic!("no relaxation"));
        let outcomes: Vec<_> = recovered
            .records()
            .iter()
            .filter_map(|record| match &record.body {
                RecordBody::ToolOutcome(outcome) => Some(outcome.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].status, ToolStatus::Interrupted);
        assert_eq!(outcomes[0].touched.is_some(), bytes == b"after");
        drop(recovered);
        fs::write(f.work.join("file"), b"changed since recovery").unwrap();
        let again = f.recover(|_| panic!("no relaxation"));
        let repeated: Vec<_> = again
            .records()
            .iter()
            .filter_map(|record| match &record.body {
                RecordBody::ToolOutcome(outcome) => Some(outcome.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(repeated, outcomes);
    }
}

#[test]
fn an_unavailable_native_target_does_not_abort_record_recovery() {
    let f = Fixture::new(PermissionMode::AutoEdit, &[]);
    std::os::unix::fs::symlink("missing", f.work.join("file")).unwrap();
    interrupted_edit(&f);
    let recovered = f.recover(|_| panic!("no relaxation"));
    assert!(recovered.records().iter().any(|record| matches!(&record.body,
        RecordBody::ToolOutcome(outcome) if outcome.status == ToolStatus::Interrupted
            && outcome.touched.is_none()
            && matches!(&outcome.result, Spill::Inline(text) if text.contains("could not be inspected")))));
}
