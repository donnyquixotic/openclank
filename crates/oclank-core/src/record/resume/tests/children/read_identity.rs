//! An unreadable read identity leaves the child untouched and its cap uncertain.

use super::*;

struct NoInspection;

impl Inspector for NoInspection {
    fn inspect(&self, _worktree: &str, _: &str) -> Inspected {
        panic!("a refused child must not be inspected");
    }
}

#[test]
fn broken_read_identity_in_child_preserves_bytes_and_parent_accounting() {
    let (root, parent_op) = delegating();
    let mut child = root.child(parent_op);
    let op = child.writer.next_seq();
    child.append(RecordBody::ToolCall(ToolCall {
        op,
        call_id: "read".to_owned(),
        tool: "read_output".to_owned(),
        args_display: String::new(),
        origin: Origin::User,
    }));
    let mut intent = read_intent::tests::intent();
    intent.op = op;
    intent.policy = Seq(2);
    child.append(RecordBody::ToolIntent(intent));
    let fs = crash_both(root, child);
    let mut records = child_records_of(&fs);
    records
        .iter_mut()
        .find(|record| record.seq == op)
        .unwrap()
        .body = RecordBody::Title(Title {
        text: "no opening".to_owned(),
    });
    let mut bytes = Vec::new();
    for record in records {
        bytes.extend(serde_json::to_vec(&record).unwrap());
        bytes.push(b'\n');
    }
    fs.put(&child_layout().segment(1), &bytes);
    fs.put(&child_layout().repair_marker_tmp(), b"leftover");
    fs.put(
        &child_layout().payload(&PayloadKey::try_from("99-result".to_owned()).unwrap()),
        b"orphan",
    );
    let child_files = || {
        fs.snapshot()
            .into_iter()
            .filter(|(path, _)| {
                path.starts_with(child_layout().dir()) && *path != child_layout().lock()
            })
            .collect::<BTreeMap<_, _>>()
    };
    let before = child_files();
    let mut resumed = try_resume_with(&fs, &NoInspection).unwrap();
    assert_eq!(resumed.reconcile, [unreadable()]);
    assert_eq!(resumed.replay.ledger.uncertain, money("1"));
    assert_eq!(child_files(), before);
    resumed
        .reconcile(
            &unreadable(),
            Action::Acknowledge {
                note: "records damaged",
            },
        )
        .unwrap();
    resumed.sync_pending().unwrap();
    drop(resumed);
    assert_eq!(child_files(), before);
    let outcomes = delegate_outcomes(&fs, parent_op);
    assert_eq!(outcomes.len(), 1);
    let envelope = outcomes[0].envelope.as_ref().unwrap();
    assert_eq!(envelope.status, EnvelopeStatus::Unreadable);
    assert_eq!(envelope.cost_usd.uncertain, money("1"));
    let again = try_resume_with(&fs, &NoInspection).unwrap();
    assert_eq!(again.reconcile, []);
    assert_eq!(child_files(), before);
}
