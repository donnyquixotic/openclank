//! An unreaped supervisor leaves a durable unsettled command for verdict-only recovery.

use super::*;
use crate::frontend::{Command, Submission};
use crate::provider::Disposition;
use crate::record::TurnStarted;
use crate::record::sim::Fault;
use crate::record::{
    Accounting, ContextSummary, Effects, ModelOutput, OfferedTools, Origin, ProcessIdentity,
    ProcessStarted, Purpose, RequestOutcome, RequestReserved, RequestStatus, Role, Spill,
    StopReason, StoredBlock,
};
use crate::session::supervisor::Cause;

fn tool_use(id: &str) -> StoredBlock {
    StoredBlock::ToolUse {
        id: id.into(),
        name: "shell".into(),
        disposition: Disposition::Executable,
        args: Spill::Inline(serde_json::from_value(json!({"argv":["sleep","1"]})).unwrap()),
        display: None,
    }
}

fn model_output(session: &mut Session) -> Seq {
    let op = session.writer.next_seq();
    session
        .append(RecordBody::RequestReserved(RequestReserved {
            op,
            attempt: 1,
            purpose: Purpose::Turn,
            role: Role::Implementer,
            endpoint: session.active.model.endpoint.to_string(),
            model: session.active.model.model.to_string(),
            reservation_usd: Money::ZERO,
            budget_remaining_usd: None,
            prefix_hash: ContentHash::of(b"fixture prefix"),
            output_limit: 4096,
        }))
        .unwrap();
    session
        .append(RecordBody::RequestOutcome(RequestOutcome {
            op,
            attempt: 1,
            status: RequestStatus::Completed,
            error: None,
            usage: Usage::default(),
            accounting: Accounting::Uncertain,
            cost_usd: Cost::default(),
            stop_reason: Some(StopReason::ToolUse),
        }))
        .unwrap();
    session
        .append(RecordBody::ModelOutput(ModelOutput {
            op,
            attempt: 1,
            content: vec![tool_use("first"), tool_use("later")],
            partial: false,
            truncated_output: false,
        }))
        .unwrap()
}

fn pending(session: &mut Session, started: bool) -> (Seq, Seq) {
    let input = session.submit("first".into(), InputSource::Tui).unwrap();
    session
        .append(RecordBody::TurnStarted(TurnStarted {
            turn: 1,
            inputs: vec![input],
            policy: session.live.seq,
            bindings: session.bindings,
            depth: 0,
            context: ContextSummary {
                prefix_hash: ContentHash::of(b"fixture prefix"),
                estimated_tokens: 0,
            },
            tools: Some(OfferedTools::new(vec!["shell".into()]).unwrap()),
        }))
        .unwrap();
    let output = model_output(session);
    let op = ownership::operation_from(
        session,
        Origin::Model { output, index: 0 },
        format!("first@{}", output.0),
    );
    if started {
        session
            .append(RecordBody::ProcessStarted(ProcessStarted {
                op,
                supervisor: ProcessIdentity {
                    pid: 41,
                    start_time: 9,
                    boot_id: "fixture boot".into(),
                },
                pgid: 42,
            }))
            .unwrap();
    }
    session
        .handle(
            inbox::Inbound::Command(Command::Submit(Submission {
                text: "queued".into(),
                attachments: Vec::new(),
                images: Vec::new(),
                source: InputSource::Tui,
            })),
            Some(&CancellationToken::new()),
        )
        .unwrap();
    let queued = Seq(session.writer.next_seq().0 - 1);
    (op, queued)
}

fn records(fs: &SimFs) -> Vec<Record> {
    lines_of(fs)
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn halt_syncs_its_exact_error_and_leaves_all_work_unsettled() {
    for started in [false, true] {
        for cause in [
            Cause::Wait(std::io::ErrorKind::PermissionDenied),
            Cause::NoExitAfterKill,
        ] {
            let mut h = harness(Vec::new());
            let (op, queued) = pending(&mut h.session, started);
            let session = h.session.writer.session();
            let before = h.session.writer.next_seq();
            let error = h.session.halt_supervisor(op, cause).unwrap_err();
            assert_eq!(h.session.writer.next_seq(), Seq(before.0 + 1));
            assert!(matches!(error,SessionError::SupervisorHalt(id) if id==session));
            let durable = h.fs.crash(0);
            let entries = records(&durable);
            assert!(
                matches!(&entries.last().unwrap().body,RecordBody::Error(error) if error.class=="supervisor" && error.op==Some(op) && error.message==format!("OpenClank could not confirm that this command's supervisor stopped: {cause}. The command is not settled and this session stops here. Run oclank --resume {session} to settle it."))
            );
            assert!(!entries.iter().any(|record| matches!(
                record.body,
                RecordBody::ToolOutcome(_) | RecordBody::TurnFinished(_) | RecordBody::Shutdown(_)
            )));
            assert_eq!(
                entries
                    .iter()
                    .filter(|record| matches!(record.body, RecordBody::ToolCall(_)))
                    .count(),
                1
            );
            let replay = Replay::fold(&entries, &h.session.writer.payloads()).unwrap();
            assert_eq!(replay.queued_inputs, [queued]);
            assert_eq!(replay.open_turn, Some(1));
        }
    }
}

#[test]
fn halt_write_size_and_sync_failure_is_not_a_fatal_marker() {
    for step in [0, 1, 2] {
        let mut h = harness(Vec::new());
        let (op, _) = pending(&mut h.session, false);
        h.fs.plan(step, Fault::Fail);
        assert!(matches!(
            h.session.halt_supervisor(op, Cause::NoExitAfterKill),
            Err(SessionError::Write(_))
        ));
        let emitted=h.events.lock().unwrap().iter().filter(|event| matches!(&event.kind,EventKind::Record(appended) if matches!(&appended.record.body,RecordBody::Error(error) if error.class=="supervisor"))).count();
        assert_eq!(emitted, usize::from(step == 2));
        assert!(!h.bodies().iter().any(|body| matches!(
            body,
            RecordBody::ToolOutcome(_) | RecordBody::TurnFinished(_) | RecordBody::Shutdown(_)
        )));
    }
}

struct NoEffects;
impl crate::record::Inspector for NoEffects {
    fn inspect(&self, _: &str, _: &str) -> crate::record::Inspected {
        panic!("a command is never inspected")
    }
}
impl crate::record::Grants for NoEffects {
    fn store(&self, _: &crate::record::Rule) -> std::io::Result<crate::record::Stored> {
        panic!("a halted command has no grant")
    }
}

#[test]
fn halt_recovery_requires_verdict_and_closes_later_calls_and_turn_only_once() {
    use crate::record::{Action, DenyReason, ReconcileError, ReconcileKind, ToolStatus, Verdict};
    for started in [false, true] {
        let mut h = harness(Vec::new());
        let (op, queued) = pending(&mut h.session, started);
        assert!(matches!(
            h.session.halt_supervisor(op, Cause::NoExitAfterKill),
            Err(SessionError::SupervisorHalt(_))
        ));
        let fs = h.fs.crash(0);
        drop(h.session);
        let effects: Arc<dyn Effects> = Arc::new(fs.clone());
        let layout = Layout::new(PathBuf::from("/data/sessions/s"));
        let redactor = Arc::new(Redactor::new());
        let mut resumed =
            crate::record::resume(&effects, &redactor, &layout, &NoEffects, &NoEffects).unwrap();
        assert_eq!(resumed.reconcile.len(), 1);
        let entry = resumed.reconcile[0].clone();
        assert_eq!(
            (entry.op, entry.kind),
            (Some(op), ReconcileKind::UncertainEffect)
        );
        assert!(matches!(
            resumed.reconcile(&entry, Action::Acknowledge { note: "" }),
            Err(ReconcileError::WrongAction(ReconcileKind::UncertainEffect))
        ));
        resumed
            .reconcile(
                &entry,
                Action::Verdict {
                    verdict: Verdict::Done,
                    note: "",
                    stop: None,
                },
            )
            .unwrap();
        drop(resumed);
        let again =
            crate::record::resume(&effects, &redactor, &layout, &NoEffects, &NoEffects).unwrap();
        assert_eq!(again.reconcile, []);
        assert_eq!(again.replay.queued_inputs, [queued]);
        let entries = records(&fs);
        let outcomes: Vec<_> = entries
            .iter()
            .filter_map(|record| match &record.body {
                RecordBody::ToolOutcome(outcome) => Some(outcome),
                _ => None,
            })
            .collect();
        assert_eq!(outcomes.len(), 2);
        let first = outcomes.iter().find(|outcome| outcome.op == op).unwrap();
        assert_eq!(first.status, ToolStatus::Reconciled);
        assert_eq!(
            (&first.exit, &first.capture, &first.process),
            (&None, &None, &None)
        );
        assert_eq!(
            outcomes
                .iter()
                .filter(|outcome| outcome.status == ToolStatus::NotExecuted
                    && outcome.reason == Some(DenyReason::Resumed))
                .count(),
            1
        );
        assert_eq!(entries.iter().filter(|record| matches!(&record.body,RecordBody::TurnFinished(turn) if turn.reason==TurnEnd::Interrupted)).count(),1);
    }
}

#[test]
fn supervisor_error_is_screened_before_it_is_emitted() {
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(Vec::new()));
    let mut session = Session::start(
        writer_knowing(&fs, &["PermissionDenied"]),
        setup(provider, &PLAIN),
        Box::new(|_| {}),
    )
    .unwrap();
    let (op, _) = pending(&mut session, false);
    assert!(matches!(
        session.halt_supervisor(op, Cause::Wait(std::io::ErrorKind::PermissionDenied)),
        Err(SessionError::SupervisorHalt(_))
    ));
    let RecordBody::Error(error) = &session.records.last().unwrap().body else {
        panic!("halt must end in its error")
    };
    assert!(!error.message.contains("PermissionDenied"));
    assert!(error.message.contains("[REDACTED:credential]"));
}
