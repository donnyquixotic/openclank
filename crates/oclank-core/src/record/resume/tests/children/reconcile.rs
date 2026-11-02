//! Settling a child's entries through the parent, and acknowledging a child
//! that cannot be read.

use super::super::reconcile::{DONE, SEEN, action_for};
use super::super::stop::Supervisor;
use super::super::sweeps::settlements;
use super::*;

/// A delegate whose child a crash left with an unsandboxed command and,
/// when `owned`, an earlier one whose ownership is unknown. The verdict comes
/// last, so its outcome is the child's last write, which is not synced on
/// its own.
fn child_with_entries(owned: bool) -> (SimFs, Seq) {
    let (root, op) = delegating();
    let mut child = root.child(op);
    child.turn(1);
    let request = child.reserve(Purpose::Turn, "0.2");
    child.settle_request(request, 1, "0.02");
    let output = child.tool_uses(request, &["o", "u"]);
    let other = child.call(output, 0, "o", "shell");
    child.decide(other, Decision::Allow, None);
    child.intent(other, "shell", unsandboxed());
    if owned {
        child.outcome(other, Some(Ownership::Unknown));
    } else {
        child.outcome(other, None);
    }
    let uncertain = child.call(output, 1, "u", "shell");
    child.decide(uncertain, Decision::Allow, None);
    child.intent(uncertain, "shell", unsandboxed());
    (crash_both(root, child), op)
}

fn reconciled_in_child(fs: &SimFs) -> usize {
    child_records_of(fs)
        .iter()
        .filter(|record| matches!(record.body, RecordBody::Reconciled(_)))
        .count()
}

#[test]
fn a_verdict_on_a_child_entry_is_written_in_the_child_and_settles_its_delegate() {
    let (fs, op) = child_with_entries(false);
    let mut resumed = resume_fs(&fs);
    let [entry] = resumed.reconcile.clone().try_into().unwrap();
    assert_eq!(entry.session, child_id());
    resumed.reconcile(&entry, DONE).unwrap();
    assert_eq!(resumed.reconcile, []);
    let delegate = &resumed.replay.operations.tools[&op];
    assert_eq!(delegate.state(), ToolState::Settled);
    let ledger = resumed.replay.ledger;
    assert_eq!(
        (ledger.charged, ledger.uncertain),
        (money("0.03"), Money::ZERO),
        "the child's totals replace the cap"
    );
    drop(resumed);
    assert_eq!(reconciled_in_child(&fs), 1);
    let [outcome] = delegate_outcomes(&fs, op).try_into().unwrap();
    assert_eq!(
        outcome.envelope.map(|e| e.status),
        Some(EnvelopeStatus::Interrupted)
    );
}

#[test]
fn a_delegate_stays_open_until_the_last_entry_of_its_child_is_settled() {
    let (fs, op) = child_with_entries(true);
    let mut resumed = resume_fs(&fs);
    let entries = resumed.reconcile.clone();
    assert_eq!(entries.len(), 2);
    resumed
        .reconcile(&entries[0], action_for(entries[0].kind))
        .unwrap();
    assert_ne!(
        resumed.replay.operations.tools[&op].state(),
        ToolState::Settled
    );
    resumed
        .reconcile(&entries[1], action_for(entries[1].kind))
        .unwrap();
    assert_eq!(
        resumed.replay.operations.tools[&op].state(),
        ToolState::Settled
    );
}

#[test]
fn a_child_still_holding_an_unclosed_answer_keeps_its_delegate_open() {
    let (root, op) = delegating();
    let mut child = root.child(op);
    always_in_child(&mut child);
    let request = child.reserve(Purpose::Turn, "0.1");
    child.settle_request(request, 1, "0.01");
    let output = child.tool_uses(request, &["u"]);
    let uncertain = child.call(output, 0, "u", "shell");
    child.decide(uncertain, Decision::Allow, None);
    child.intent(uncertain, "shell", unsandboxed());
    let fs = crash_both(root, child);
    let mut resumed = resume_fs(&fs);
    let [entry] = resumed.reconcile.clone().try_into().unwrap();
    resumed.reconcile(&entry, DONE).unwrap();
    assert_eq!(resumed.reconcile, []);
    assert_eq!(
        resumed.replay.operations.tools[&op].state(),
        ToolState::Uncertain,
        "waiting for the closure"
    );
    drop(resumed);
    assert_eq!(delegate_outcomes(&fs, op), []);
}

#[test]
fn an_unreadable_child_is_acknowledged_by_its_delegate_outcome_alone() {
    let (root, op) = delegating();
    let fs = root.crash();
    let mut resumed = resume_fs(&fs);
    let [entry] = resumed.reconcile.clone().try_into().unwrap();
    assert!(matches!(
        resumed.reconcile(&entry, DONE),
        Err(ReconcileError::WrongAction(ReconcileKind::Unreadable))
    ));
    let from = resumed.writer().next_seq();
    resumed
        .reconcile(&entry, Action::Acknowledge { note: "gone" })
        .unwrap();
    assert_eq!(resumed.writer().next_seq(), Seq(from.0 + 1), "one record");
    resumed.reconcile(&entry, SEEN).unwrap();
    assert_eq!(
        resumed.writer().next_seq(),
        Seq(from.0 + 1),
        "repeated: nothing"
    );
    resumed.sync_pending().unwrap();
    drop(resumed);
    let [outcome] = delegate_outcomes(&fs, op).try_into().unwrap();
    assert_eq!(
        outcome.result,
        Spill::Inline(
            "The child's records could not be read; the user acknowledged it: gone".to_owned()
        )
    );
    let envelope = outcome.envelope.unwrap();
    assert_eq!(envelope.status, EnvelopeStatus::Unreadable);
    assert_eq!(envelope.cost_usd.uncertain, money("1"));
    let again = resume_fs(&fs);
    assert_eq!(again.reconcile, []);
    assert_eq!(
        again.replay.ledger.uncertain,
        money("1"),
        "kept from the envelope"
    );
}

#[test]
fn a_child_settlement_that_fails_at_any_step_leaves_its_entry_listed() {
    for at in 0.. {
        let (fs, op) = child_with_entries(false);
        let mut resumed = resume_fs(&fs);
        let [entry] = resumed.reconcile.clone().try_into().unwrap();
        fs.plan(at, Fault::Fail);
        if resumed.reconcile(&entry, DONE).is_ok() {
            assert!(at > 0, "the action ran no effects");
            return;
        }
        assert_eq!(resumed.reconcile, [entry], "failed at step {at}");
        assert_ne!(
            resumed.replay.operations.tools[&op].state(),
            ToolState::Settled
        );
    }
}

#[test]
fn an_unreadable_acknowledgement_never_settles_a_readable_child() {
    let (fs, op) = child_with_entries(true);
    let mut resumed = resume_fs(&fs);
    let listed = resumed.reconcile.clone();
    let from = resumed.writer().next_seq();
    let forged = ReconcileEntry {
        session: child_id(),
        op: None,
        kind: ReconcileKind::Unreadable,
    };
    assert!(matches!(
        resumed.reconcile(&forged, SEEN),
        Err(ReconcileError::NotFound)
    ));
    assert_eq!(resumed.writer().next_seq(), from, "nothing written");
    assert_eq!(resumed.reconcile, listed);
    assert_eq!(
        resumed.replay.operations.tools[&op].state(),
        ToolState::Uncertain
    );
}

/// Settles whatever a resume lists, then checks that nothing is listed
/// again and that the child and its delegate were each settled once.
fn settle_all_then_check(fs: &SimFs, op: Seq) {
    let mut resumed = try_resume(fs).unwrap();
    for entry in resumed.reconcile.clone() {
        resumed.reconcile(&entry, action_for(entry.kind)).unwrap();
    }
    resumed.sync_pending().unwrap();
    drop(resumed);
    let again = try_resume(fs).unwrap();
    assert_eq!(again.reconcile, []);
    drop(again);
    assert_eq!(delegate_outcomes(fs, op).len(), 1);
    if settled_as(fs, op) == Some(EnvelopeStatus::Interrupted) {
        assert_eq!(
            reconciled_in_child(fs),
            2,
            "a verdict and an acknowledgement"
        );
    }
    for records in [records_of(fs), child_records_of(fs)] {
        let counts = settlements(&records);
        let twice: Vec<_> = counts.iter().filter(|(_, n)| **n > 1).collect();
        assert!(twice.is_empty(), "settled more than once: {twice:?}");
    }
}

fn act_on_all(fs: &SimFs) {
    let Ok(mut resumed) = try_resume(fs) else {
        return;
    };
    for entry in resumed.reconcile.clone() {
        if resumed.reconcile(&entry, action_for(entry.kind)).is_err() {
            return;
        }
    }
    drop(resumed.sync_pending());
}

/// The status of the delegate's envelope, once its outcome exists.
fn settled_as(fs: &SimFs, op: Seq) -> Option<EnvelopeStatus> {
    let outcome = delegate_outcomes(fs, op).pop()?;
    outcome.envelope.map(|envelope| envelope.status)
}

/// Whatever a cut left durable, a delegate settled from its child has every
/// child settlement before it. A failure while opening the child lists it as
/// unreadable instead, and acknowledging that settles the delegate without
/// reading the child, as the contract says.
fn assert_child_durable_first(fs: &SimFs, op: Seq) {
    if settled_as(fs, op) != Some(EnvelopeStatus::Interrupted) {
        return;
    }
    assert_eq!(reconciled_in_child(fs), 2);
    let records = child_records_of(fs);
    let child = Replay::fold(&records, &Payloads::new(fs, &child_layout())).unwrap();
    let open: Vec<_> = child
        .operations
        .tools
        .values()
        .filter(|tool| tool.state() != ToolState::Settled)
        .map(|tool| (tool.call.call_id.clone(), tool.state()))
        .collect();
    assert_eq!(
        open,
        [],
        "every child operation settled before its delegate"
    );
    assert_eq!(child.open_turn, None);
}

#[test]
fn a_crash_at_any_write_of_a_child_settlement_is_completed_without_asking_again() {
    for at in 0.. {
        let (fs, op) = child_with_entries(true);
        fs.plan(at, Fault::Stop);
        act_on_all(&fs);
        let stopped = fs.is_stopped();
        for keep in [0, usize::MAX] {
            let crashed = fs.crash(keep);
            assert_child_durable_first(&crashed, op);
            settle_all_then_check(&crashed, op);
        }
        if !stopped {
            assert!(at > 0, "the actions ran no effects");
            return;
        }
    }
}

#[test]
fn a_failed_write_then_a_crash_in_the_retry_of_a_child_settlement_settles_once() {
    for fail_at in 0.. {
        let (fs, _) = child_with_entries(true);
        fs.plan(fail_at, Fault::Fail);
        act_on_all(&fs);
        if fs.steps() <= fail_at {
            assert!(fail_at > 0, "the actions ran no effects");
            return;
        }
        for stop_at in 0.. {
            let (fs, op) = child_with_entries(true);
            fs.plan(fail_at, Fault::Fail);
            act_on_all(&fs);
            fs.plan(stop_at, Fault::Stop);
            act_on_all(&fs);
            let crashed = fs.crash(0);
            assert_child_durable_first(&crashed, op);
            settle_all_then_check(&crashed, op);
            if !fs.is_stopped() {
                break;
            }
        }
    }
}

#[test]
fn headless_reconciliation_reaches_the_entries_of_a_child_and_an_unreadable_child() {
    for (verdict, note) in [
        (Verdict::Done, "--reconcile done"),
        (Verdict::Failed, "--reconcile failed"),
    ] {
        let (fs, op) = child_with_entries(true);
        let mut resumed = resume_fs(&fs);
        resumed.reconcile_all(verdict).unwrap();
        assert_eq!(resumed.reconcile, []);
        assert_eq!(
            resumed.replay.operations.tools[&op].state(),
            ToolState::Settled
        );
        drop(resumed);
        let in_child: Vec<(Option<Verdict>, String)> = child_records_of(&fs)
            .into_iter()
            .filter_map(|record| match record.body {
                RecordBody::Reconciled(r) => Some((r.verdict, r.note)),
                _ => None,
            })
            .collect();
        assert_eq!(
            in_child,
            [(None, note.to_owned()), (Some(verdict), note.to_owned())],
            "the acknowledgement, then the verdict, both in the child"
        );
    }

    let (root, op) = delegating();
    let fs = root.crash();
    let mut resumed = resume_fs(&fs);
    resumed.reconcile_all(Verdict::Done).unwrap();
    let outcome = resumed.replay.operations.tools[&op]
        .outcome
        .clone()
        .unwrap();
    assert_eq!(
        outcome.result,
        Spill::Inline(
            "The child's records could not be read; the user acknowledged it: --reconcile done"
                .to_owned()
        )
    );
}

#[test]
fn the_running_supervisor_of_a_child_is_probed_through_the_child() {
    let (root, op) = delegating();
    let mut child = root.child(op);
    let request = child.reserve(Purpose::Turn, "0.1");
    child.settle_request(request, 1, "0.01");
    let output = child.tool_uses(request, &["r"]);
    let call = child.call(output, 0, "r", "shell");
    child.decide(call, Decision::Allow, None);
    child.intent(call, "shell", unsandboxed());
    child.process(call);
    let fs = crash_both(root, child);
    let resumed = resume_fs(&fs);
    let [entry] = resumed.reconcile.clone().try_into().unwrap();
    assert_eq!(entry.session, child_id());
    let found = resumed.probe(&entry, &Supervisor::default());
    assert!(matches!(found, Some(Probe::Running(_))));
}

#[test]
fn a_headless_run_over_a_child_cut_part_way_is_finished_by_the_next() {
    for at in 0.. {
        let (fs, op) = child_with_entries(true);
        let mut resumed = resume_fs(&fs);
        fs.plan(at, Fault::Stop);
        let finished = resumed.reconcile_all(Verdict::Done).is_ok();
        drop(resumed);
        let fs = fs.crash(0);
        assert_child_durable_first(&fs, op);
        let mut again = resume_fs(&fs);
        again.reconcile_all(Verdict::Done).unwrap();
        again.sync_pending().unwrap();
        drop(again);
        assert_eq!(resume_fs(&fs).reconcile, [], "cut at {at}");
        assert_eq!(delegate_outcomes(&fs, op).len(), 1);
        for records in [records_of(&fs), child_records_of(&fs)] {
            let counts = settlements(&records);
            assert!(counts.values().all(|n| *n == 1), "cut at {at}: {counts:?}");
        }
        if finished {
            return;
        }
    }
}
