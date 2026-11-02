//! Stopping a supervisor before a verdict, and headless reconciliation.

use std::sync::Mutex;

use super::reconcile::{kind, reconciled_of, three_entries};
use super::sweeps::settlements;
use super::*;

/// One live supervisor, under the identity the test builder records, that
/// exits when asked to stop; counts every handle opened.
#[derive(Clone, Default)]
pub(super) struct Supervisor {
    stopped: Arc<Mutex<bool>>,
    opened: Arc<Mutex<usize>>,
}

impl Processes for Supervisor {
    fn open(&self, pid: u32) -> io::Result<Box<dyn ProcessHandle>> {
        *self.opened.lock().unwrap() += 1;
        if pid != 40 || *self.stopped.lock().unwrap() {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(Box::new(self.clone()))
    }
}

impl ProcessHandle for Supervisor {
    fn identity(&self) -> io::Result<ProcessIdentity> {
        Ok(ProcessIdentity {
            pid: 40,
            start_time: 7,
            boot_id: "boot".to_owned(),
        })
    }

    fn stop(&self) -> io::Result<()> {
        *self.stopped.lock().unwrap() = true;
        Ok(())
    }

    fn wait_exit(&self, _: std::time::Duration) -> io::Result<bool> {
        Ok(*self.stopped.lock().unwrap())
    }
}

/// A session a crash cut while an unsandboxed command ran.
fn running_command() -> SimFs {
    let mut b = Builder::new(PermissionMode::Ask);
    let request = b.reserve(Purpose::Turn, "0.1");
    b.settle_request(request, 1, "0.01");
    let output = b.tool_uses(request, &["r"]);
    let op = b.call(output, 0, "r", "shell");
    b.decide(op, Decision::Allow, None);
    b.intent(op, "shell", unsandboxed());
    b.process(op);
    b.crash()
}

#[test]
fn a_running_supervisor_is_probed_stopped_and_its_exit_recorded_on_the_verdict() {
    let fs = running_command();
    let mut resumed = resume_fs(&fs);
    let entry = kind(&resumed, ReconcileKind::UncertainEffect);
    let supervisor = Supervisor::default();
    let Some(Probe::Running(bound)) = resumed.probe(&entry, &supervisor) else {
        panic!("the recorded supervisor is bound");
    };
    let stop = Some(bound.stop());
    assert_eq!(stop, Some(StopObserved::Exited));
    let action = Action::Verdict {
        verdict: Verdict::Failed,
        note: "",
        stop,
    };
    resumed.reconcile(&entry, action).unwrap();
    let outcome = resumed.replay.operations.tools[&entry.op.unwrap()]
        .outcome
        .clone()
        .unwrap();
    assert_eq!(
        outcome.result,
        Spill::Inline(
            "The user settled this as failed. The supervisor was asked to stop at resume and exited."
                .to_owned()
        )
    );
    assert!(
        resumed.probe(&entry, &supervisor).is_none(),
        "a settled entry offers no stop"
    );
}

#[test]
fn only_an_open_uncertain_effect_that_started_a_process_is_probed() {
    let fs = three_entries();
    let resumed = resume_fs(&fs);
    let supervisor = Supervisor::default();
    for entry in &resumed.reconcile {
        assert!(resumed.probe(entry, &supervisor).is_none(), "{entry:?}");
    }
    assert_eq!(*supervisor.opened.lock().unwrap(), 0, "nothing opened");
}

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

#[test]
fn a_crash_after_a_stop_and_before_the_verdict_probes_again_and_records_no_stop() {
    let fs = running_command();
    let supervisor = Supervisor::default();
    let resumed = resume_fs(&fs);
    let entry = kind(&resumed, ReconcileKind::UncertainEffect);
    let Some(Probe::Running(bound)) = resumed.probe(&entry, &supervisor) else {
        panic!("the recorded supervisor is bound");
    };
    assert_eq!(bound.stop(), StopObserved::Exited);
    drop(resumed);
    let fs = fs.crash(0);
    let mut resumed = resume_fs(&fs);
    let entry = kind(&resumed, ReconcileKind::UncertainEffect);
    assert!(matches!(
        resumed.probe(&entry, &supervisor),
        Some(Probe::Unknown(Unbound::Exited))
    ));
    let action = Action::Verdict {
        verdict: Verdict::Done,
        note: "",
        stop: None,
    };
    resumed.reconcile(&entry, action).unwrap();
    resumed.sync_pending().unwrap();
    drop(resumed);
    let [reconciled] = reconciled_of(&fs).try_into().unwrap();
    assert_eq!(reconciled.stop, None);
}
