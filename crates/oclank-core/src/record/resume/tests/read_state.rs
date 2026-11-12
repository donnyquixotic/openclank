//! Original read evidence controls uncertainty, terminal preservation and user actions.

use super::reconcile::{DONE, SEEN, reconciled_of};
use super::*;

mod sweeps;

pub(super) struct NoEffects;

impl Inspector for NoEffects {
    fn inspect(&self, _worktree: &str, _: &str) -> Inspected {
        panic!("read recovery must not inspect");
    }
}

impl Processes for NoEffects {
    fn open(&self, _: u32) -> io::Result<Box<dyn ProcessHandle>> {
        panic!("read recovery must not probe or signal");
    }
}

pub(super) fn open_read(b: &mut Builder, name: &str) -> Seq {
    let op = b.call(Seq(999), 0, "r", name);
    b.intent(op, name, unsandboxed());
    op
}

pub(super) fn terminals(records: &[Record]) -> Vec<Record> {
    records
        .iter()
        .filter(|record| matches!(record.body, RecordBody::ToolOutcome(_)))
        .cloned()
        .collect()
}

fn entry(op: Seq, kind: ReconcileKind) -> ReconcileEntry {
    ReconcileEntry {
        session: session_id(),
        op: Some(op),
        kind,
    }
}

#[test]
fn unproven_read_mentions_cannot_become_confined_or_pre_intent_recovery() {
    for name in ["read_output", "read", "list", "grep", "shell"] {
        for last in ["edit", "shell"] {
            let mut b = Builder::new(PermissionMode::Ask);
            let op = open_read(&mut b, name);
            b.intent(op, last, sandboxed(false));
            b.decide(op, Decision::Deny, Some(PolicyDenial::Rule));
            b.prompt(op);
            b.answer(op, Answer::Expired);
            b.process(op);
            let fs = b.crash();
            if name == "shell" {
                // A foreign marker-only candidate has no read tool name.
                let path = layout().segment(1);
                let bytes = fs.snapshot()[&path].clone();
                let mut marked = Vec::new();
                for line in String::from_utf8(bytes).unwrap().lines() {
                    let mut value: serde_json::Value = serde_json::from_str(line).unwrap();
                    if value["type"] == "tool_intent" {
                        value["read_execution"] = json!("in_process");
                    }
                    serde_json::to_writer(&mut marked, &value).unwrap();
                    marked.push(b'\n');
                }
                fs.put(&path, &marked);
            }
            let mut resumed = try_resume_with(&fs, &NoEffects).unwrap();
            let expected = entry(op, ReconcileKind::UncertainEffect);
            assert_eq!(
                resumed.reconcile,
                std::slice::from_ref(&expected),
                "{name}/{last}"
            );
            assert!(resumed.probe(&expected, &NoEffects).is_none());
            assert!(!resumed.replay.operations.tools[&op].is_confined());
            assert_eq!(terminals(&resumed.session.records), []);
            let from = resumed.writer().next_seq();
            let long = "n".repeat(MAX_NOTE_BYTES + 1);
            for action in [
                SEEN,
                Action::Verdict {
                    verdict: Verdict::Done,
                    note: "",
                    stop: Some(StopObserved::Exited),
                },
                Action::Verdict {
                    verdict: Verdict::Done,
                    note: &long,
                    stop: None,
                },
            ] {
                assert!(resumed.reconcile(&expected, action).is_err());
                assert_eq!(resumed.writer().next_seq(), from);
            }
            resumed.reconcile(&expected, DONE).unwrap();
            resumed.reconcile(&expected, DONE).unwrap();
            resumed.sync_pending().unwrap();
            drop(resumed);
            assert_eq!(try_resume_with(&fs, &NoEffects).unwrap().reconcile, []);
            assert_eq!(terminals(&records_of(&fs)).len(), 1);
            assert_eq!(reconciled_of(&fs).len(), 1);
        }
    }
}

#[test]
fn all_original_outcomes_survive_and_any_unknown_ownership_requires_acknowledgement() {
    for (before_call, later) in [(false, false), (false, true), (true, false), (true, true)] {
        for ownership in [None, Some(Ownership::Known), Some(Ownership::Unknown)] {
            let mut b = Builder::new(PermissionMode::Ask);
            let op = if before_call {
                b.outcome(Seq(4), ownership);
                open_read(&mut b, "read")
            } else {
                let op = open_read(&mut b, "read");
                b.outcome(op, ownership);
                op
            };
            b.intent(op, "edit", sandboxed(false));
            if later {
                b.outcome(op, Some(Ownership::Known));
            }
            let fs = b.crash();
            let original = terminals(&records_of(&fs));
            let mut resumed = try_resume_with(&fs, &NoEffects).unwrap();
            if ownership == Some(Ownership::Unknown) {
                let expected = entry(op, ReconcileKind::Ownership);
                assert_eq!(resumed.reconcile, std::slice::from_ref(&expected));
                let from = resumed.writer().next_seq();
                assert!(resumed.reconcile(&expected, DONE).is_err());
                assert_eq!(resumed.writer().next_seq(), from);
                resumed.reconcile(&expected, SEEN).unwrap();
                resumed.reconcile(&expected, SEEN).unwrap();
            }
            assert_eq!(resumed.reconcile, []);
            resumed.sync_pending().unwrap();
            drop(resumed);
            assert_eq!(try_resume_with(&fs, &NoEffects).unwrap().reconcile, []);
            assert_eq!(terminals(&records_of(&fs)), original);
        }
    }
}

fn reconciliation(b: &mut Builder, op: Seq, verdict: Option<Verdict>, note: &str) {
    b.append(RecordBody::Reconciled(Reconciled {
        op,
        verdict,
        note: note.to_owned(),
        ownership: OwnershipSettled::Resolved,
        stop: verdict.map(|_| StopObserved::NotSignalled),
    }));
}

#[test]
fn first_applicable_verdict_wins_and_existing_outcomes_always_win() {
    for existing in [false, true] {
        let mut b = Builder::new(PermissionMode::Ask);
        reconciliation(&mut b, Seq(4), Some(Verdict::Done), "before opening");
        let op = open_read(&mut b, "grep");
        assert_eq!(op, Seq(4));
        reconciliation(&mut b, op, None, "ack is not a verdict");
        reconciliation(&mut b, op, Some(Verdict::Failed), "first");
        reconciliation(&mut b, op, Some(Verdict::Done), "later");
        if existing {
            b.outcome(op, Some(Ownership::Unknown));
        }
        let fs = b.crash();
        let original = terminals(&records_of(&fs));
        let reconciled = reconciled_of(&fs);
        let resumed = try_resume_with(&fs, &NoEffects).unwrap();
        assert_eq!(resumed.reconcile, []);
        let outcome = resumed.replay.operations.tools[&op]
            .outcome
            .as_ref()
            .unwrap();
        if existing {
            assert_eq!(terminals(&resumed.session.records), original);
        } else {
            assert_eq!(outcome.status, ToolStatus::Reconciled);
            assert_eq!(outcome.result, Spill::Inline(concat!(
                "The user settled this as failed: first",
                " No stop signal was sent, so whether the supervisor exited was not confirmed."
            ).to_owned()));
        }
        drop(resumed);
        assert_eq!(try_resume_with(&fs, &NoEffects).unwrap().reconcile, []);
        assert_eq!(reconciled_of(&fs), reconciled);
        assert_eq!(terminals(&records_of(&fs)).len(), 1);
    }
}

#[test]
fn acknowledgement_without_verdict_and_nullable_omissions_remain_actionable() {
    let mut b = Builder::new(PermissionMode::Ask);
    reconciliation(&mut b, Seq(4), Some(Verdict::Done), "too early");
    let op = open_read(&mut b, "list");
    reconciliation(&mut b, op, None, "not a verdict");
    let fs = b.crash();
    let path = layout().segment(1);
    let bytes = fs.snapshot()[&path].clone();
    let text = String::from_utf8(bytes).unwrap();
    let text = ["read_execution", "preimage", "child", "child_budget_usd"]
        .iter()
        .fold(text, |text, field| {
            text.replace(&format!(",\"{field}\":null"), "")
        });
    fs.put(&path, text.as_bytes());
    let mut resumed = try_resume_with(&fs, &NoEffects).unwrap();
    assert_eq!(
        resumed.reconcile,
        [entry(op, ReconcileKind::UncertainEffect)]
    );
    resumed.reconcile_all(Verdict::Failed).unwrap();
    resumed.sync_pending().unwrap();
    drop(resumed);
    let reconciled = reconciled_of(&fs);
    assert_eq!(reconciled.len(), 3);
    assert_eq!(reconciled[2].note, "--reconcile failed");
    assert_eq!(reconciled[2].stop, None);
    assert_eq!(try_resume_with(&fs, &NoEffects).unwrap().reconcile, []);
}

#[test]
fn a_read_call_without_intent_keeps_the_existing_pre_intent_transition() {
    let mut b = Builder::new(PermissionMode::Ask);
    let op = b.call(Seq(999), 0, "r", "read");
    let fs = b.crash();
    let resumed = try_resume_with(&fs, &NoEffects).unwrap();
    assert_eq!(resumed.reconcile, []);
    assert_eq!(
        resumed.replay.operations.tools[&op]
            .outcome
            .as_ref()
            .unwrap()
            .status,
        ToolStatus::NotExecuted
    );
}
