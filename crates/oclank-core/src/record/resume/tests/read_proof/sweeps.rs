//! Automatic read settlement survives every durable prefix and recovery double fault.

use super::*;

fn settle(fs: &SimFs) {
    if let Ok(mut resumed) = try_resume_with(fs, &NoEffects) {
        drop(resumed.sync_pending());
    }
}

#[test]
fn every_original_prefix_keeps_the_pre_intent_or_proven_read_transition() {
    let (b, op) = prepared("read_output");
    let fs = b.crash();
    let original = values(&fs);
    for count in 1..=original.len() {
        let (b, _) = prepared("read_output");
        let fs = b.crash();
        put(&fs, &original[..count]);
        let mut resumed = try_resume_with(&fs, &NoEffects).unwrap();
        assert_eq!(resumed.reconcile, []);
        if count >= usize::try_from(op.0).unwrap() {
            let status = resumed.replay.operations.tools[&op]
                .outcome
                .as_ref()
                .unwrap()
                .status;
            assert_eq!(
                status,
                if count == original.len() {
                    ToolStatus::Interrupted
                } else {
                    ToolStatus::NotExecuted
                }
            );
        }
        resumed.sync_pending().unwrap();
        drop(resumed);
        assert_eq!(try_resume_with(&fs, &NoEffects).unwrap().reconcile, []);
    }
}

#[test]
fn every_automatic_read_settlement_crash_cut_writes_one_exact_outcome() {
    for at in 0.. {
        let (b, op) = prepared("read_output");
        let fs = b.crash();
        fs.plan(at, Fault::Stop);
        settle(&fs);
        let stopped = fs.is_stopped();
        for keep in [0, usize::MAX] {
            interrupted(&fs.crash(keep), op);
        }
        if !stopped {
            assert!(at > 0);
            return;
        }
    }
}

#[test]
fn every_failed_settlement_then_crash_in_retry_writes_one_exact_outcome() {
    for fail_at in 0.. {
        let (b, _) = prepared("read_output");
        let fs = b.crash();
        fs.plan(fail_at, Fault::Fail);
        settle(&fs);
        if fs.steps() <= fail_at {
            assert!(fail_at > 0);
            return;
        }
        for stop_at in 0.. {
            let (b, op) = prepared("read_output");
            let fs = b.crash();
            fs.plan(fail_at, Fault::Fail);
            settle(&fs);
            fs.plan(stop_at, Fault::Stop);
            settle(&fs);
            interrupted(&fs.crash(0), op);
            if !fs.is_stopped() {
                break;
            }
        }
    }
}
