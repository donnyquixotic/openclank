//! The reconcile actions on a root session's entries.

use std::sync::Mutex;

use super::sweeps::settlements;
use super::*;

/// A session a crash left with one entry of each root kind: an unsandboxed
/// command with no outcome, one whose outcome left ownership unknown, and
/// an undo cut part way.
fn three_entries() -> SimFs {
    let mut b = Builder::new(PermissionMode::Ask);
    b.turn(1);
    let request = b.reserve(Purpose::Turn, "0.1");
    b.settle_request(request, 1, "0.01");
    let output = b.tool_uses(request, &["u", "o"]);
    let uncertain = b.call(output, 0, "u", "shell");
    b.decide(uncertain, Decision::Allow, None);
    b.intent(uncertain, "shell", unsandboxed());
    let owned = b.call(output, 1, "o", "shell");
    b.decide(owned, Decision::Allow, None);
    b.intent(owned, "shell", unsandboxed());
    b.outcome(owned, Some(Ownership::Unknown));
    b.undo();
    b.crash()
}

fn kind(resumed: &ResumedSession, kind: ReconcileKind) -> ReconcileEntry {
    resumed
        .reconcile
        .iter()
        .find(|entry| entry.kind == kind)
        .cloned()
        .expect("the entry is listed")
}

fn reconciled_of(fs: &SimFs) -> Vec<Reconciled> {
    records_of(fs)
        .into_iter()
        .filter_map(|record| match record.body {
            RecordBody::Reconciled(reconciled) => Some(reconciled),
            _ => None,
        })
        .collect()
}

pub(super) const DONE: Action<'static> = Action::Verdict {
    verdict: Verdict::Done,
    note: "it ran",
    stop: None,
};

pub(super) const SEEN: Action<'static> = Action::Acknowledge { note: "" };

/// The action that settles an entry of `kind`.
pub(super) const fn action_for(kind: ReconcileKind) -> Action<'static> {
    match kind {
        ReconcileKind::UncertainEffect => DONE,
        ReconcileKind::Ownership | ReconcileKind::Unreadable => SEEN,
        ReconcileKind::Undo => Action::Abandon,
    }
}

#[test]
fn a_verdict_settles_an_uncertain_effect_with_its_note_as_the_result() {
    let fs = three_entries();
    let mut resumed = resume_fs(&fs);
    let entry = kind(&resumed, ReconcileKind::UncertainEffect);
    let from = Seq(resumed.writer().next_seq().0 - 1);
    resumed.reconcile(&entry, DONE).unwrap();
    assert!(!resumed.reconcile.contains(&entry));
    every_tool_use_is_answered(&resumed.replay);
    let op = entry.op.unwrap();
    assert_eq!(
        resumed.replay.operations.tools[&op].state(),
        ToolState::Settled
    );
    resumed.sync_pending().unwrap();
    drop(resumed);
    let written = written_after(&fs, from);
    let [
        RecordBody::Reconciled(reconciled),
        RecordBody::ToolOutcome(outcome),
    ] = &written[..]
    else {
        panic!("a verdict, then its outcome: {written:?}");
    };
    assert_eq!(
        (
            reconciled.verdict,
            reconciled.note.as_str(),
            reconciled.stop
        ),
        (Some(Verdict::Done), "it ran", None)
    );
    assert_eq!(outcome.status, ToolStatus::Reconciled);
    assert_eq!(
        outcome.result,
        Spill::Inline("The user settled this as done: it ran".to_owned())
    );
}

#[test]
fn a_stop_observation_and_an_empty_note_compose_the_result() {
    let cases = [
        (
            StopObserved::Exited,
            " The supervisor was asked to stop at resume and exited.",
        ),
        (
            StopObserved::Running,
            " The supervisor was asked to stop at resume and was still running ten seconds later.",
        ),
        (
            StopObserved::NotSignalled,
            " No stop signal was sent, so whether the supervisor exited was not confirmed.",
        ),
    ];
    for (stop, sentence) in cases {
        let fs = three_entries();
        let mut resumed = resume_fs(&fs);
        let entry = kind(&resumed, ReconcileKind::UncertainEffect);
        let action = Action::Verdict {
            verdict: Verdict::Failed,
            note: "",
            stop: Some(stop),
        };
        resumed.reconcile(&entry, action).unwrap();
        let outcome = resumed.replay.operations.tools[&entry.op.unwrap()]
            .outcome
            .clone()
            .unwrap();
        let expected = format!("The user settled this as failed.{sentence}");
        assert_eq!(outcome.result, Spill::Inline(expected));
    }
}

#[test]
fn an_acknowledgement_writes_a_reconciled_without_a_verdict_and_nothing_after_it() {
    let fs = three_entries();
    let mut resumed = resume_fs(&fs);
    let entry = kind(&resumed, ReconcileKind::Ownership);
    let from = Seq(resumed.writer().next_seq().0 - 1);
    resumed
        .reconcile(&entry, Action::Acknowledge { note: "killed it" })
        .unwrap();
    drop(resumed);
    let written = written_after(&fs, from);
    let [RecordBody::Reconciled(reconciled)] = &written[..] else {
        panic!("one acknowledgement: {written:?}");
    };
    assert_eq!(
        (reconciled.verdict, reconciled.note.as_str()),
        (None, "killed it")
    );
    let again = resume_fs(&fs);
    assert!(!again.reconcile.contains(&entry), "never asked again");
}

#[test]
fn abandoning_an_undo_writes_an_empty_abandoned_outcome() {
    let fs = three_entries();
    let mut resumed = resume_fs(&fs);
    let entry = kind(&resumed, ReconcileKind::Undo);
    let from = Seq(resumed.writer().next_seq().0 - 1);
    resumed.reconcile(&entry, Action::Abandon).unwrap();
    drop(resumed);
    let written = written_after(&fs, from);
    assert_eq!(
        written,
        [RecordBody::UndoOutcome(UndoOutcome {
            op: entry.op.unwrap(),
            status: UndoStatus::Abandoned,
            restored: Vec::new(),
            deleted: Vec::new(),
            refused: Vec::new(),
        })]
    );
}

#[test]
fn a_refused_action_writes_nothing() {
    let fs = three_entries();
    let mut resumed = resume_fs(&fs);
    let entry = kind(&resumed, ReconcileKind::UncertainEffect);
    let from = resumed.writer().next_seq();
    let long = "n".repeat(MAX_NOTE_BYTES + 1);
    let refusals = [
        resumed.reconcile(&entry, Action::Abandon),
        resumed.reconcile(&entry, SEEN),
        resumed.reconcile(&kind(&resumed, ReconcileKind::Undo), DONE),
        resumed.reconcile(&entry, Action::Acknowledge { note: &long }),
        resumed.reconcile(
            &ReconcileEntry {
                session: child_id(),
                ..entry.clone()
            },
            DONE,
        ),
    ];
    assert!(matches!(
        refusals,
        [
            Err(ReconcileError::WrongAction(ReconcileKind::UncertainEffect)),
            Err(ReconcileError::WrongAction(ReconcileKind::UncertainEffect)),
            Err(ReconcileError::WrongAction(ReconcileKind::Undo)),
            Err(ReconcileError::NoteTooLong),
            Err(ReconcileError::NotFound),
        ]
    ));
    assert_eq!(resumed.writer().next_seq(), from);
    assert!(resumed.reconcile.contains(&entry));
    let longest = "n".repeat(MAX_NOTE_BYTES);
    let verdict = Action::Verdict {
        verdict: Verdict::Done,
        note: &longest,
        stop: None,
    };
    resumed.reconcile(&entry, verdict).unwrap();
}

#[test]
fn the_same_action_repeated_writes_nothing() {
    let fs = three_entries();
    let mut resumed = resume_fs(&fs);
    let entries = resumed.reconcile.clone();
    for entry in &entries {
        resumed.reconcile(entry, action_for(entry.kind)).unwrap();
    }
    assert_eq!(resumed.reconcile, []);
    let from = resumed.writer().next_seq();
    for entry in &entries {
        resumed.reconcile(entry, action_for(entry.kind)).unwrap();
    }
    assert_eq!(resumed.writer().next_seq(), from);
}

/// Settles whatever a resume of `fs` lists, then checks that nothing is
/// listed again, nothing was settled twice, and every `reconciled` counts.
fn settle_all_then_check(fs: &SimFs) {
    let mut resumed = try_resume(fs).unwrap();
    let entries = resumed.reconcile.clone();
    for entry in &entries {
        resumed.reconcile(entry, action_for(entry.kind)).unwrap();
    }
    resumed.sync_pending().unwrap();
    drop(resumed);
    let again = try_resume(fs).unwrap();
    assert_eq!(again.reconcile, []);
    drop(again);
    let records = records_of(fs);
    let counts = settlements(&records);
    let twice: Vec<_> = counts.iter().filter(|(_, n)| **n > 1).collect();
    assert!(twice.is_empty(), "settled more than once: {twice:?}");
    let reconciled = reconciled_of(fs);
    assert_eq!(
        reconciled.len(),
        2,
        "one per settled operation: {reconciled:?}"
    );
    let undos = records
        .iter()
        .filter(|record| matches!(record.body, RecordBody::UndoOutcome(_)))
        .count();
    assert_eq!(undos, 1);
}

/// Runs every action on a fresh resume of `fs`, ignoring failures.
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

/// Every step counts from the resume that lists the entries, so the cuts
/// fall in that resume and in every write of the actions after it.
#[test]
fn a_crash_at_any_write_of_the_actions_is_completed_without_asking_again() {
    for at in 0.. {
        let fs = three_entries();
        fs.plan(at, Fault::Stop);
        act_on_all(&fs);
        let stopped = fs.is_stopped();
        for keep in [0, usize::MAX] {
            settle_all_then_check(&fs.crash(keep));
        }
        if !stopped {
            assert!(at > 0, "the actions ran no effects");
            return;
        }
    }
}

#[test]
fn a_failed_write_then_a_crash_at_any_step_of_the_retry_settles_once() {
    for fail_at in 0.. {
        let fs = three_entries();
        fs.plan(fail_at, Fault::Fail);
        act_on_all(&fs);
        if fs.steps() <= fail_at {
            assert!(fail_at > 0, "the actions ran no effects");
            return;
        }
        for stop_at in 0.. {
            let fs = three_entries();
            fs.plan(fail_at, Fault::Fail);
            act_on_all(&fs);
            fs.plan(stop_at, Fault::Stop);
            act_on_all(&fs);
            settle_all_then_check(&fs.crash(0));
            if !fs.is_stopped() {
                break;
            }
        }
    }
}

#[test]
fn a_foreign_acknowledgement_of_an_open_effect_never_suppresses_the_verdict() {
    let mut b = Builder::new(PermissionMode::Ask);
    let request = b.reserve(Purpose::Turn, "0.1");
    b.settle_request(request, 1, "0.01");
    let output = b.tool_uses(request, &["u"]);
    let op = b.call(output, 0, "u", "shell");
    b.decide(op, Decision::Allow, None);
    b.intent(op, "shell", unsandboxed());
    b.append(RecordBody::Reconciled(Reconciled {
        op,
        verdict: None,
        note: "hand-written".to_owned(),
        ownership: OwnershipSettled::Resolved,
        stop: None,
    }));
    let fs = b.crash();
    let mut resumed = resume_fs(&fs);
    let entry = kind(&resumed, ReconcileKind::UncertainEffect);
    assert_eq!(entry.op, Some(op), "listed again");
    fs.plan(1, Fault::Stop);
    drop(resumed.reconcile(&entry, DONE));
    let fs = fs.crash(usize::MAX);
    let again = try_resume(&fs).unwrap();
    assert_eq!(again.reconcile, [], "the durable verdict settles it");
    drop(again);
    let verdicts: Vec<_> = reconciled_of(&fs).iter().map(|r| r.verdict).collect();
    assert_eq!(verdicts, [None, Some(Verdict::Done)]);
    let outcomes = outcomes(&written_after(&fs, Seq(0))).len();
    assert_eq!(outcomes, 1);
}

/// A note whose redaction runs to the end of the text it is in.
const KEY_NOTE: &str = concat!("-----BEGIN ", "PRIVATE KEY-----\nabc");

#[test]
fn a_redacted_note_composes_the_same_result_whether_or_not_a_crash_cut_the_action() {
    let stop = Some(StopObserved::Running);
    let fs = three_entries();
    let mut resumed = resume_fs(&fs);
    let entry = kind(&resumed, ReconcileKind::UncertainEffect);
    let op = entry.op.unwrap();
    let action = Action::Verdict {
        verdict: Verdict::Failed,
        note: KEY_NOTE,
        stop,
    };
    resumed.reconcile(&entry, action).unwrap();
    let uninterrupted = resumed.replay.operations.tools[&op]
        .outcome
        .clone()
        .unwrap();

    let mut b = Builder::new(PermissionMode::Ask);
    let request = b.reserve(Purpose::Turn, "0.1");
    b.settle_request(request, 1, "0.01");
    let output = b.tool_uses(request, &["u"]);
    let cut = b.call(output, 0, "u", "shell");
    b.decide(cut, Decision::Allow, None);
    b.intent(cut, "shell", unsandboxed());
    b.append(RecordBody::Reconciled(Reconciled {
        op: cut,
        verdict: Some(Verdict::Failed),
        note: KEY_NOTE.to_owned(),
        ownership: OwnershipSettled::Resolved,
        stop,
    }));
    let recovered = resume_fs(&b.crash()).replay.operations.tools[&cut]
        .outcome
        .clone()
        .unwrap();
    assert_eq!(uninterrupted.result, recovered.result);
    let Spill::Inline(result) = &uninterrupted.result else {
        panic!("a short result stays inline");
    };
    assert!(!result.contains("abc"), "{result}");
    assert!(
        result.ends_with("still running ten seconds later."),
        "{result}"
    );
}

#[test]
fn a_record_appended_between_actions_is_in_the_replay_and_seen_by_the_next_action() {
    let fs = three_entries();
    let mut resumed = resume_fs(&fs);
    let entry = kind(&resumed, ReconcileKind::UncertainEffect);
    let input = resumed
        .append(RecordBody::UserInput(UserInput {
            text: "later".to_owned(),
            attachments: Vec::new(),
            images: Vec::new(),
            source: InputSource::Tui,
            state: InputState::Queued,
        }))
        .unwrap();
    assert_eq!(resumed.replay.queued_inputs.last(), Some(&input));
    let op = entry.op.unwrap();
    resumed
        .append(RecordBody::ToolOutcome(ToolOutcome {
            op,
            status: ToolStatus::Reconciled,
            reason: None,
            error: None,
            exit: None,
            duration_ms: 0,
            result: Spill::Inline("settled elsewhere".to_owned()),
            capture: None,
            touched: None,
            process: None,
            edit: None,
            envelope: None,
        }))
        .unwrap();
    let from = resumed.writer().next_seq();
    resumed.reconcile(&entry, DONE).unwrap();
    assert_eq!(resumed.writer().next_seq(), from, "already settled");
    assert_eq!(resumed.replay.queued_inputs.last(), Some(&input));
}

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
