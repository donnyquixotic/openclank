//! Faults in read reconciliation retain the first durable verdict and original outcomes.

use super::*;

fn entries() -> SimFs {
    let mut b = Builder::new(PermissionMode::Ask);
    let uncertain = open_read(&mut b, "read");
    b.intent(uncertain, "edit", sandboxed(false));
    let owned = open_read(&mut b, "list");
    b.outcome(owned, Some(Ownership::Unknown));
    b.outcome(owned, Some(Ownership::Known));
    b.crash()
}

fn act(fs: &SimFs) {
    if let Ok(mut resumed) = try_resume_with(fs, &NoEffects) {
        drop(resumed.reconcile_all(Verdict::Failed));
        drop(resumed.sync_pending());
    }
}

fn check(fs: &SimFs) {
    let mut resumed = try_resume_with(fs, &NoEffects).unwrap();
    resumed.reconcile_all(Verdict::Failed).unwrap();
    resumed.sync_pending().unwrap();
    drop(resumed);
    assert_eq!(try_resume_with(fs, &NoEffects).unwrap().reconcile, []);
    let reconciled = reconciled_of(fs);
    assert_eq!(reconciled.len(), 2, "one verdict and one acknowledgement");
    assert_eq!(reconciled[0].verdict, Some(Verdict::Failed));
    assert_eq!(reconciled[1].verdict, None);
    assert!(
        reconciled
            .iter()
            .all(|r| r.note == "--reconcile failed" && r.stop.is_none())
    );
    let outcomes = terminals(&records_of(fs));
    assert_eq!(
        outcomes.len(),
        3,
        "two original outcomes and one new outcome"
    );
    assert_eq!(
        outcomes
            .iter()
            .filter(|r| matches!(&r.body,
        RecordBody::ToolOutcome(o) if o.status == ToolStatus::Reconciled))
            .count(),
        1
    );
}

#[test]
fn every_crash_cut_completes_read_verdict_and_acknowledgement_once() {
    for at in 0.. {
        let fs = entries();
        fs.plan(at, Fault::Stop);
        act(&fs);
        let stopped = fs.is_stopped();
        for keep in [0, usize::MAX] {
            check(&fs.crash(keep));
        }
        if !stopped {
            assert!(at > 0);
            return;
        }
    }
}

#[test]
fn every_failed_write_then_crash_in_retry_completes_read_actions_once() {
    for fail_at in 0.. {
        let fs = entries();
        fs.plan(fail_at, Fault::Fail);
        act(&fs);
        if fs.steps() <= fail_at {
            assert!(fail_at > 0);
            return;
        }
        for stop_at in 0.. {
            let fs = entries();
            fs.plan(fail_at, Fault::Fail);
            act(&fs);
            fs.plan(stop_at, Fault::Stop);
            act(&fs);
            check(&fs.crash(0));
            if !fs.is_stopped() {
                break;
            }
        }
    }
}
