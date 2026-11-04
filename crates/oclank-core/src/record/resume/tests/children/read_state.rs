//! Original read state remains a child barrier until its action is durable.

use super::super::read_state::{NoEffects, open_read, terminals};
use super::*;

fn child_entries() -> (SimFs, Seq) {
    let (root, parent) = delegating();
    let mut child = root.child(parent);
    let owned = open_read(&mut child, "read");
    child.outcome(owned, Some(Ownership::Unknown));
    child.intent(owned, "edit", sandboxed(false));
    child.outcome(owned, Some(Ownership::Known));
    let uncertain = open_read(&mut child, "grep");
    child.intent(uncertain, "shell", sandboxed(false));
    child.process(uncertain);
    (crash_both(root, child), parent)
}

fn act(fs: &SimFs) {
    if let Ok(mut resumed) = try_resume_with(fs, &NoEffects) {
        drop(resumed.reconcile_all(Verdict::Failed));
        drop(resumed.sync_pending());
    }
}

fn assert_child_durable(fs: &SimFs, parent: Seq) {
    let outcomes = delegate_outcomes(fs, parent);
    if outcomes
        .first()
        .and_then(|o| o.envelope.as_ref())
        .map(|e| e.status)
        != Some(EnvelopeStatus::Interrupted)
    {
        return;
    }
    let records = child_records_of(fs);
    let child = Replay::fold(&records, &Payloads::new(fs, &child_layout())).unwrap();
    assert!(
        child
            .operations
            .tools
            .values()
            .all(|t| t.state() == ToolState::Settled)
    );
    assert_eq!(terminals(&records).len(), 3);
    assert_eq!(
        records
            .iter()
            .filter(|r| matches!(r.body, RecordBody::Reconciled(_)))
            .count(),
        2
    );
}

fn check(fs: &SimFs, parent: Seq) {
    assert_child_durable(fs, parent);
    let mut resumed = try_resume_with(fs, &NoEffects).unwrap();
    resumed.reconcile_all(Verdict::Failed).unwrap();
    resumed.sync_pending().unwrap();
    drop(resumed);
    assert_eq!(try_resume_with(fs, &NoEffects).unwrap().reconcile, []);
    assert_eq!(delegate_outcomes(fs, parent).len(), 1);
    assert_child_durable(fs, parent);
}

#[test]
fn child_read_actions_preserve_original_outcomes_and_settle_delegate_only_when_clean() {
    let (fs, parent) = child_entries();
    let original = terminals(&child_records_of(&fs));
    let mut resumed = try_resume_with(&fs, &NoEffects).unwrap();
    let entries = resumed.reconcile.clone();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].kind, ReconcileKind::Ownership);
    assert_eq!(entries[1].kind, ReconcileKind::UncertainEffect);
    assert!(entries.iter().all(|e| e.session == child_id()));
    assert_eq!(resumed.replay.ledger.uncertain, money("1"));
    assert!(resumed.probe(&entries[1], &NoEffects).is_none());
    resumed
        .reconcile(&entries[0], Action::Acknowledge { note: "seen" })
        .unwrap();
    assert_eq!(
        terminals(&resumed.children[&child_id()].session.records),
        original
    );
    assert!(resumed.replay.operations.tools[&parent].outcome.is_none());
    resumed.reconcile_all(Verdict::Failed).unwrap();
    resumed.sync_pending().unwrap();
    drop(resumed);
    check(&fs, parent);
    assert_eq!(resumed_originals(&fs), original);
}

fn resumed_originals(fs: &SimFs) -> Vec<Record> {
    terminals(&child_records_of(fs))
        .into_iter()
        .filter(|r| {
            matches!(&r.body,
        RecordBody::ToolOutcome(o) if o.status == ToolStatus::Ok)
        })
        .collect()
}

#[test]
fn every_child_action_crash_cut_preserves_child_before_parent_completion() {
    for at in 0.. {
        let (fs, parent) = child_entries();
        fs.plan(at, Fault::Stop);
        act(&fs);
        let stopped = fs.is_stopped();
        for keep in [0, usize::MAX] {
            check(&fs.crash(keep), parent);
        }
        if !stopped {
            assert!(at > 0);
            return;
        }
    }
}

#[test]
fn every_child_action_failure_then_crash_in_retry_settles_once() {
    for fail_at in 0.. {
        let (fs, _) = child_entries();
        fs.plan(fail_at, Fault::Fail);
        act(&fs);
        if fs.steps() <= fail_at {
            assert!(fail_at > 0);
            return;
        }
        for stop_at in 0.. {
            let (fs, parent) = child_entries();
            fs.plan(fail_at, Fault::Fail);
            act(&fs);
            fs.plan(stop_at, Fault::Stop);
            act(&fs);
            check(&fs.crash(0), parent);
            if !fs.is_stopped() {
                break;
            }
        }
    }
}
