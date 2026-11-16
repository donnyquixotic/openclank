//! Headless reconciliation.

use super::reconcile::{reconciled_of, three_entries};
use super::sweeps::settlements;
use super::*;

#[test]
fn headless_reconciliation_settles_every_entry_with_the_flag_as_its_note() {
    for (verdict, note) in [
        (Verdict::Done, "--reconcile done"),
        (Verdict::Failed, "--reconcile failed"),
    ] {
        let fs = three_entries();
        let mut resumed = resume_fs(&fs);
        resumed.reconcile_all(verdict).unwrap();
        assert_eq!(resumed.reconcile, []);
        resumed.sync_pending().unwrap();
        drop(resumed);
        let reconciled = reconciled_of(&fs);
        assert_eq!(reconciled.len(), 2);
        assert!(
            reconciled
                .iter()
                .all(|r| r.note == note && r.stop.is_none())
        );
        assert_eq!(reconciled[0].verdict, Some(verdict));
        assert_eq!(resume_fs(&fs).reconcile, []);
    }
}

#[test]
fn a_headless_run_cut_part_way_is_finished_by_the_next() {
    for at in 0.. {
        let fs = three_entries();
        let mut resumed = resume_fs(&fs);
        fs.plan(at, Fault::Stop);
        let finished = resumed.reconcile_all(Verdict::Done).is_ok();
        drop(resumed);
        let fs = fs.crash(0);
        let mut again = resume_fs(&fs);
        let left = again.reconcile.len();
        again.reconcile_all(Verdict::Done).unwrap();
        again.sync_pending().unwrap();
        drop(again);
        assert_eq!(resume_fs(&fs).reconcile, [], "cut at {at}, {left} left");
        let counts = settlements(&records_of(&fs));
        assert!(counts.values().all(|n| *n == 1), "{counts:?}");
        if finished {
            return;
        }
    }
}
