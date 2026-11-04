//! A recovered delegate never outruns its child's durable interrupted-read outcome.

use super::*;

fn settle(fs: &SimFs) {
    if let Ok(mut resumed) = try_resume_with(fs, &NoEffects) {
        drop(resumed.sync_pending());
    }
}

fn check(fs: &SimFs, parent: Seq, op: Seq) {
    if !delegate_outcomes(fs, parent).is_empty() {
        assert_eq!(
            child_outcomes(fs, op).len(),
            1,
            "child durable before delegate"
        );
    }
    let mut resumed = try_resume_with(fs, &NoEffects).unwrap();
    if !resumed.reconcile.is_empty() {
        assert!(
            resumed
                .reconcile
                .iter()
                .all(|e| e.kind == ReconcileKind::Unreadable)
        );
        resumed.reconcile_all(Verdict::Failed).unwrap();
    }
    resumed.sync_pending().unwrap();
    drop(resumed);
    assert_eq!(try_resume_with(fs, &NoEffects).unwrap().reconcile, []);
    let [outcome] = delegate_outcomes(fs, parent).try_into().unwrap();
    if outcome.envelope.as_ref().unwrap().status == EnvelopeStatus::Interrupted {
        let [read] = child_outcomes(fs, op).try_into().unwrap();
        assert_eq!(read.status, ToolStatus::Interrupted);
    }
}

#[test]
fn every_child_proof_recovery_crash_cut_preserves_child_before_delegate() {
    for at in 0.. {
        let (fs, parent, op) = prepared();
        fs.plan(at, Fault::Stop);
        settle(&fs);
        let stopped = fs.is_stopped();
        for keep in [0, usize::MAX] {
            check(&fs.crash(keep), parent, op);
        }
        if !stopped {
            assert!(at > 0);
            return;
        }
    }
}

#[test]
fn every_child_proof_failure_then_crash_in_retry_settles_once() {
    for fail_at in 0.. {
        let (fs, _, _) = prepared();
        fs.plan(fail_at, Fault::Fail);
        settle(&fs);
        if fs.steps() <= fail_at {
            assert!(fail_at > 0);
            return;
        }
        for stop_at in 0.. {
            let (fs, parent, op) = prepared();
            fs.plan(fail_at, Fault::Fail);
            settle(&fs);
            fs.plan(stop_at, Fault::Stop);
            settle(&fs);
            check(&fs.crash(0), parent, op);
            if !fs.is_stopped() {
                break;
            }
        }
    }
}
