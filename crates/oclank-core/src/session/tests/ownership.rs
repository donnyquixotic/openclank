use super::*;
use crate::frontend::{Command, Submission};
use crate::record::sim::Fault;
use crate::record::{
    AppliedSandbox, Decision, Origin, Ownership, PermissionDecided, ProcessOutcome, SessionSeq,
    Spill, ToolCall, ToolIntent, ToolOutcome, ToolStatus,
};
use tokio::sync::mpsc;

pub(in crate::session) fn operation(session: &mut Session, ownership: Option<Ownership>) -> Seq {
    let op = operation_from(session, Origin::User, String::new());
    if let Some(ownership) = ownership {
        session
            .append(RecordBody::ToolOutcome(outcome(op, ownership)))
            .unwrap();
    }
    op
}

pub(in crate::session) fn operation_from(
    session: &mut Session,
    origin: Origin,
    call_id: String,
) -> Seq {
    let op = session.writer.next_seq();
    session
        .append(RecordBody::ToolCall(ToolCall {
            op,
            call_id,
            tool: "shell".into(),
            args_display: String::new(),
            origin,
        }))
        .unwrap();
    session
        .append(RecordBody::PermissionDecided(PermissionDecided {
            op,
            decision: Decision::Allow,
            rule: Some(None),
            reason: String::new(),
            deny_reason: Some(None),
            policy: session.live.seq,
            live_policy: SessionSeq {
                session: session.writer.session(),
                seq: session.live.seq,
            },
        }))
        .unwrap();
    session
        .append(RecordBody::ToolIntent(ToolIntent {
            op,
            tool: "shell".into(),
            args: Spill::Inline(serde_json::from_value(json!({"argv":["sleep","1"]})).unwrap()),
            intent_hash: ContentHash::of(b"fixture"),
            cwd: "/work/proj".into(),
            preimage: Some(None),
            observed_absent: Vec::new(),
            sandbox: AppliedSandbox {
                applied: SandboxKind::None,
                network: true,
                signals_scoped: Some(false),
            },
            env_policy: ContentHash::of(b"fixture environment"),
            timeout_ms: 1000,
            policy: session.live.seq,
            child: Some(None),
            child_budget_usd: Some(None),
            after: None,
            read_execution: None,
        }))
        .unwrap();
    op
}

fn handle(session: &mut Session, command: Command) -> Result<(), SessionError> {
    session.handle(inbox::Inbound::Command(command), None)
}

fn records(fs: &SimFs) -> Vec<Record> {
    lines_of(fs)
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn reconciled(records: &[Record]) -> usize {
    records
        .iter()
        .filter(|record| matches!(record.body, RecordBody::Reconciled(_)))
        .count()
}

#[test]
fn ownership_acknowledgement_syncs_before_releasing_queued_input_once() {
    let mut h = harness(vec![reply("after acknowledgement")]);
    let op = operation(&mut h.session, Some(Ownership::Unknown));
    let input = h
        .session
        .submit("waiting".into(), InputSource::Tui)
        .unwrap();
    let before = h.session.writer.next_seq();
    assert!(matches!(
        block_on(h.session.run_turn(&CancellationToken::new())),
        Err(SessionError::OwnershipAcknowledgement(actual)) if actual == op
    ));
    assert_eq!(h.session.writer.next_seq(), before);
    handle(&mut h.session, Command::Cancel).unwrap();
    assert!(!h.session.ready().unwrap());
    assert_eq!(h.session.fold().unwrap().queued_inputs, [input]);
    let fs = h.fs.clone();
    let events = Arc::clone(&h.events);
    h.session.events = Box::new(move |event| {
        if matches!(
            &event.kind,
            EventKind::Record(appended) if matches!(appended.record.body, RecordBody::Reconciled(_))
        ) {
            assert_eq!(reconciled(&records(&fs.crash(0))), 1);
        }
        events.lock().unwrap().push(event);
    });
    handle(&mut h.session, Command::Acknowledge { op }).unwrap();
    assert!(h.session.ready().unwrap());
    let records = records(&h.fs.crash(0));
    assert_eq!(reconciled(&records), 1);
    let RecordBody::Reconciled(answer) = &records.last().unwrap().body else {
        panic!("durable acknowledgement")
    };
    assert_eq!(answer.op, op);
    assert_eq!(answer.verdict, None);
    assert_eq!(answer.stop, None);
    assert_eq!(answer.note, "");
    assert_eq!(answer.ownership, crate::record::OwnershipSettled::Resolved);
    handle(&mut h.session, Command::Acknowledge { op }).unwrap();
    assert_eq!(reconciled(&h.records()), 1);
    block_on(h.session.run_turn(&CancellationToken::new())).unwrap();
    assert_eq!(h.provider.requests.lock().unwrap().len(), 1);
    assert_eq!(h.session.fold().unwrap().queued_inputs, []);
}

#[test]
fn acknowledgement_refuses_missing_known_and_uncertain_operations() {
    let mut h = harness(Vec::new());
    let known = operation(&mut h.session, Some(Ownership::Known));
    let uncertain = operation(&mut h.session, None);
    for op in [Seq(0), known, uncertain] {
        handle(&mut h.session, Command::Acknowledge { op }).unwrap();
    }
    assert_eq!(reconciled(&h.records()), 0);
    assert_eq!(
        h.bodies()
            .iter()
            .filter(|body| matches!(body, RecordBody::Error(error) if error.class == "answer"))
            .count(),
        3
    );
}

#[test]
fn interactive_session_keeps_barrier_through_unrelated_commands() {
    let mut h = harness(Vec::new());
    operation(&mut h.session, Some(Ownership::Unknown));
    h.session.submit("first".into(), InputSource::Tui).unwrap();
    let (sender, commands) = mpsc::channel(8);
    for command in [
        Command::Cancel,
        Command::Acknowledge { op: Seq(0) },
        Command::Submit(Submission {
            text: "second".into(),
            attachments: Vec::new(),
            images: Vec::new(),
            source: InputSource::Stdin,
        }),
    ] {
        sender.try_send(command).unwrap();
    }
    drop(sender);
    block_on(
        h.session
            .run(commands, Ending::Interactive, CancellationToken::new()),
    )
    .unwrap();
    assert_eq!(h.provider.requests.lock().unwrap().len(), 0);
    let bodies: Vec<RecordBody> = lines_of(&h.fs)
        .iter()
        .map(|line| serde_json::from_str::<Record>(line).unwrap().body)
        .collect();
    assert!(
        !bodies
            .iter()
            .any(|body| matches!(body, RecordBody::TurnStarted(_)))
    );
    let queued: Vec<_> = bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::UserInput(input) => Some(input.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(queued, ["first", "second"]);
}

#[test]
fn failed_acknowledgement_write_or_sync_never_releases_or_emits_reconciliation() {
    for step in [0, 1, 2] {
        let mut h = harness(Vec::new());
        let op = operation(&mut h.session, Some(Ownership::Unknown));
        h.session
            .submit("waiting".into(), InputSource::Tui)
            .unwrap();
        h.fs.plan(step, Fault::Fail);
        assert!(matches!(
            handle(&mut h.session, Command::Acknowledge { op }),
            Err(SessionError::Write(_))
        ));
        assert!(!h.session.ready().unwrap());
        assert_eq!(reconciled(&h.records()), usize::from(step > 0));
        assert!(!h.events.lock().unwrap().iter().any(|event| matches!(
            &event.kind,
            EventKind::Record(appended) if matches!(appended.record.body, RecordBody::Reconciled(_))
        )));
        let durable = records(&h.fs.crash(0));
        assert_eq!(reconciled(&durable), 0);
        assert!(matches!(
            handle(&mut h.session, Command::Acknowledge { op }),
            Err(SessionError::Write(_))
        ));
    }
}

#[test]
fn each_unknown_root_operation_requires_its_own_acknowledgement() {
    let mut h = harness(Vec::new());
    let first = operation(&mut h.session, Some(Ownership::Unknown));
    let second = operation(&mut h.session, Some(Ownership::Unknown));
    h.session
        .submit("waiting".into(), InputSource::Tui)
        .unwrap();
    handle(&mut h.session, Command::Acknowledge { op: second }).unwrap();
    assert!(!h.session.ready().unwrap());
    assert!(matches!(
        block_on(h.session.run_turn(&CancellationToken::new())),
        Err(SessionError::OwnershipAcknowledgement(op)) if op == first
    ));
    handle(&mut h.session, Command::Acknowledge { op: first }).unwrap();
    assert!(h.session.ready().unwrap());
    assert_eq!(reconciled(&h.records()), 2);
}

/// A released command's report for the ownership transition tests.
pub(in crate::session) fn outcome(op: Seq, ownership: Ownership) -> ToolOutcome {
    ToolOutcome {
        op,
        status: ToolStatus::Error,
        reason: None,
        error: None,
        exit: None,
        duration_ms: 0,
        result: Spill::Inline(String::new()),
        capture: None,
        touched: None,
        process: Some(ProcessOutcome {
            pgid: Some(7),
            reaped: ownership == Ownership::Known,
            ownership,
        }),
        edit: None,
        envelope: None,
    }
}

mod finalization;

mod headless;
