use super::*;

struct ChildTarget;
impl Inspector for ChildTarget {
    fn inspect(&self, worktree: &str, path: &str) -> Inspected {
        assert_eq!((worktree, path), ("/work/child", "src/lib.rs"));
        Inspected::File {
            hash: ContentHash::of(b"before"),
            mode: Mode::Regular,
        }
    }
}

#[test]
fn a_child_edit_is_inspected_in_its_own_header_worktree() {
    let (root, delegate) = delegating();
    let mut child = root.child(delegate);
    child.turn(1);
    let request = child.reserve(Purpose::Turn, "0.2");
    child.settle_request(request, 1, "0.02");
    let output = child.tool_uses(request, &["edit"]);
    let edit = child.call(output, 0, "edit", "edit");
    child.decide(edit, Decision::Allow, None);
    child.edit(edit, "src/lib.rs");
    drop(child.crash());
    let fs = root.crash();
    let bytes = fs.read(&child_layout().segment(1)).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert_eq!(text.matches("\"worktree\":\"/work/proj\"").count(), 1);
    fs.put(
        &child_layout().segment(1),
        text.replace(
            "\"worktree\":\"/work/proj\"",
            "\"worktree\":\"/work/child\"",
        )
        .as_bytes(),
    );
    drop(try_resume_with(&fs, &ChildTarget).unwrap());
    let records = child_records_of(&fs);
    let outcome = records
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::ToolOutcome(outcome) if outcome.op == edit => Some(outcome),
            _ => None,
        })
        .unwrap();
    assert_eq!(outcome.status, ToolStatus::Interrupted);
    assert_eq!(outcome.touched, None);
    assert!(
        matches!(&outcome.result, Spill::Inline(text) if text.contains("still holds its previous contents"))
    );
    let count = records.len();
    drop(try_resume_with(&fs, &Untouched).unwrap());
    assert_eq!(child_records_of(&fs).len(), count);
}

struct Untouched;
impl Inspector for Untouched {
    fn inspect(&self, _: &str, _: &str) -> Inspected {
        panic!("an already-settled child must not be inspected again")
    }
}
