use super::*;
use crate::frontend::{Command, Submission};
use crate::record::sim::Fault;
use crate::record::{
    Answer, ApprovalAnswered, ApprovalRequested, Decision, Origin, PermissionDecided, Rule,
    SessionId, SessionSeq, ToolCall,
};
use crate::session::{admit::Ran, step::Next, turn::Stop};
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::task::Poll;
use tokio::sync::mpsc;

mod recovery;
mod transaction;

pub(in crate::session) fn pending(session: &mut Session) -> (Seq, Seq) {
    pending_rule(
        session,
        Rule(serde_json::from_value(json!({"executable":"/usr/bin/cargo"})).unwrap()),
    )
}

fn pending_rule(session: &mut Session, rule: Rule) -> (Seq, Seq) {
    let input = session.submit("first".into(), InputSource::Tui).unwrap();
    session.start_turn(1, vec![input]).unwrap();
    let op = session.writer.next_seq();
    session
        .append(RecordBody::ToolCall(ToolCall {
            op,
            call_id: String::new(),
            tool: "shell".into(),
            args_display: String::new(),
            origin: Origin::User,
        }))
        .unwrap();
    session
        .append(RecordBody::PermissionDecided(PermissionDecided {
            op,
            decision: Decision::Ask,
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
    let hash = ContentHash::of(b"fixture intent");
    session
        .append(RecordBody::ApprovalRequested(ApprovalRequested {
            op,
            intent_hash: hash.clone(),
            display: "fixture command".into(),
            for_session: None,
        }))
        .unwrap();
    let answer = session
        .append(RecordBody::ApprovalAnswered(ApprovalAnswered {
            op,
            intent_hash: hash,
            answer: Answer::Always,
            rule: Some(rule),
        }))
        .unwrap();
    (op, answer)
}

fn close(session: &mut Session, answer: Seq, owner: SessionId, declined: bool) {
    let mut policy = policy();
    policy.source = ConfigSource::AlwaysAnswer;
    policy.from_answer = Some(SessionSeq {
        session: owner,
        seq: answer,
    });
    if declined {
        policy.declined = Some(crate::record::GrantDecline::NoRoom);
    }
    session.publish_policy(policy).unwrap();
}

fn finish(session: &mut Session, ran: Ran, cancel: &CancellationToken) {
    let Next::End(reason) = session.after_calls(Next::Continue, ran, cancel.is_cancelled()) else {
        panic!("failed grant must stop the output")
    };
    assert!(matches!(reason, Stop::Finished(TurnEnd::Error)));
    assert_eq!(
        block_on(session.finish_turn(1, Totals::default(), reason, cancel))
            .unwrap()
            .reason,
        TurnEnd::Error
    );
}

fn bodies(fs: &SimFs) -> Vec<RecordBody> {
    lines_of(fs)
        .iter()
        .map(|line| serde_json::from_str::<Record>(line).unwrap().body)
        .collect()
}

#[test]
fn failed_grant_keeps_creating_call_unrun_and_error_priority_after_cancel() {
    for cancelled in [false, true] {
        let mut h = harness(Vec::new());
        let (op, answer) = pending(&mut h.session);
        let cancel = CancellationToken::new();
        if cancelled {
            cancel.cancel();
        }
        let ran = h.session.fail_grant(answer, "fixture cause").unwrap();
        finish(&mut h.session, ran, &cancel);
        let entries = h.bodies();
        assert!(entries.iter().any(|body| matches!(body, RecordBody::Error(error) if error.class == "grant" && error.op == Some(op) && error.message == format!("The always rule could not be saved: fixture cause. Quit and run oclank --resume {} to finish.",h.session.writer.session()))));
        assert!(
            !entries
                .iter()
                .any(|body| matches!(body, RecordBody::ToolIntent(_) | RecordBody::ToolOutcome(_)))
        );
        let input = h.session.submit("queued".into(), InputSource::Tui).unwrap();
        let before = h.session.writer.next_seq();
        assert!(matches!(
            block_on(h.session.run_turn(&cancel)),
            Err(SessionError::GrantPending)
        ));
        assert_eq!(h.session.writer.next_seq(), before);
        assert_eq!(h.session.fold().unwrap().queued_inputs, [input]);
        assert!(h.bodies().iter().any(
            |body| matches!(body, RecordBody::UserInput(input) if input.state == InputState::Queued)
        ));
    }
}

#[test]
fn closure_identity_and_permanent_latch_are_distinct() {
    for declined in [false, true] {
        let mut h = harness(Vec::new());
        let (_, answer) = pending(&mut h.session);
        let root = h.session.writer.session();
        let child = serde_json::from_str("\"019a6d0e-7c00-7000-8000-000000000002\"").unwrap();
        close(&mut h.session, answer, child, declined);
        assert!(h.session.grant_pending());
        close(&mut h.session, answer, root, declined);
        assert!(!h.session.grant_pending());
        let before = h.session.writer.next_seq();
        assert!(
            matches!(h.session.fail_grant(answer,"closed"), Err(SessionError::GrantAnswer(seq)) if seq==answer)
        );
        assert_eq!(h.session.writer.next_seq(), before);
        assert_eq!(h.session.failed_grant, None);
    }
    let mut h = harness(Vec::new());
    assert!(matches!(
        h.session.fail_grant(Seq(0), "missing"),
        Err(SessionError::GrantAnswer(Seq(0)))
    ));
    let (_, answer) = pending(&mut h.session);
    h.session.fail_grant(answer, "failed").unwrap();
    let root = h.session.writer.session();
    close(&mut h.session, answer, root, false);
    for command in [
        Command::Cancel,
        Command::ReloadPermissions,
        Command::SetMode(PermissionMode::Ask),
    ] {
        h.session
            .handle(inbox::Inbound::Command(command), None)
            .unwrap();
        assert!(h.session.grant_pending());
    }
}

#[test]
fn long_screened_cause_preserves_reopen_instruction() {
    let mut h = harness(Vec::new());
    let (_, answer) = pending(&mut h.session);
    h.session
        .fail_grant(
            answer,
            &format!("{KNOWN}{}", "cause".repeat(MAX_ERROR_BYTES)),
        )
        .unwrap();
    let error = h
        .bodies()
        .into_iter()
        .find_map(|body| match body {
            RecordBody::Error(error) if error.class == "grant" => Some(error),
            _ => None,
        })
        .unwrap();
    assert!(!error.message.contains(KNOWN));
    assert!(error.message.ends_with(&format!(
        ". Quit and run oclank --resume {} to finish.",
        h.session.writer.session()
    )));
    assert!(error.message.len() <= MAX_ERROR_BYTES);
}

#[test]
fn exec_failed_grant_returns_without_waiting_for_input_even_after_cancel() {
    for cancelled in [false, true] {
        let mut h = harness(Vec::new());
        let (_, answer) = pending(&mut h.session);
        let quit = CancellationToken::new();
        if cancelled {
            quit.cancel();
        }
        let ran = h.session.fail_grant(answer, "failed").unwrap();
        finish(&mut h.session, ran, &quit);
        let queued = h.session.submit("queued".into(), InputSource::Tui).unwrap();
        let id = h.session.writer.session();
        let (_sender, commands) = mpsc::channel(4);
        let mut run = pin!(h.session.run(commands, Ending::Exec, quit));
        let result = block_on(poll_fn(|cx| {
            let Poll::Ready(result) = run.as_mut().poll(cx) else {
                panic!("failed grant waited for input")
            };
            Poll::Ready(result)
        }));
        assert_eq!(result.unwrap(), RunCompletion::NeedsReopen(id));
        let entries = bodies(&h.fs.crash(0));
        assert!(matches!(
            entries.last(),
            Some(RecordBody::Shutdown(crate::record::Shutdown {
                reason: crate::record::ShutdownReason::ExecDone
            }))
        ));
        assert!(!entries.iter().any(
            |body| matches!(body,RecordBody::TurnStarted(turn) if turn.inputs.contains(&queued))
        ));
    }
}

#[test]
fn interactive_hold_records_submissions_as_queued_and_keeps_serving_controls() {
    let mut h = harness(vec![reply("must not run")]);
    let (_, answer) = pending(&mut h.session);
    let ran = h.session.fail_grant(answer, "failed").unwrap();
    finish(&mut h.session, ran, &CancellationToken::new());
    let root = h.session.writer.session();
    close(&mut h.session, answer, root, false);
    let fs = h.fs.clone();
    let provider = Arc::clone(&h.provider);
    let (sender, commands) = mpsc::channel(8);
    sender.try_send(Command::Cancel).unwrap();
    sender.try_send(Command::ReloadPermissions).unwrap();
    sender
        .try_send(Command::Submit(Submission {
            text: "during hold".into(),
            attachments: Vec::new(),
            images: Vec::new(),
            source: InputSource::Tui,
        }))
        .unwrap();
    let mut run = pin!(
        h.session
            .run(commands, Ending::Interactive, CancellationToken::new())
    );
    let poll = block_on(poll_fn(|cx| Poll::Ready(run.as_mut().poll(cx))));
    assert!(poll.is_pending());
    assert!(provider.requests.lock().unwrap().is_empty());
    assert!(bodies(&fs).iter().any(
        |body| matches!(body,RecordBody::UserInput(input) if input.state==InputState::Queued)
    ));
    sender.try_send(Command::Quit).unwrap();
    assert_eq!(block_on(run).unwrap(), RunCompletion::Completed(None));
}

#[test]
fn grant_error_and_shutdown_writer_failures_take_precedence() {
    for step in [0, 1] {
        let mut h = harness(Vec::new());
        let (_, answer) = pending(&mut h.session);
        h.fs.plan(step, Fault::Fail);
        assert!(matches!(
            h.session.fail_grant(answer, "failed"),
            Err(SessionError::Write(_))
        ));
        assert_eq!(h.session.failed_grant, Some(answer));
        assert!(!h.bodies().iter().any(|body| matches!(
            body,
            RecordBody::ToolOutcome(_) | RecordBody::TurnFinished(_)
        )));
    }
    for step in [0, 1, 2] {
        let mut h = harness(Vec::new());
        let (_, answer) = pending(&mut h.session);
        let ran = h.session.fail_grant(answer, "failed").unwrap();
        finish(&mut h.session, ran, &CancellationToken::new());
        let (_sender, commands) = mpsc::channel(4);
        h.fs.plan(step, Fault::Fail);
        assert!(matches!(
            block_on(
                h.session
                    .run(commands, Ending::Exec, CancellationToken::new())
            ),
            Err(SessionError::Write(_))
        ));
    }
}

#[test]
fn cancellation_after_result_selection_does_not_change_grant_error() {
    let mut h = harness(Vec::new());
    let (_, answer) = pending(&mut h.session);
    let ran = h.session.fail_grant(answer, "failed").unwrap();
    let Next::End(reason) = h.session.after_calls(Next::Continue, ran, false) else {
        panic!("failed grant must stop")
    };
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert_eq!(
        block_on(h.session.finish_turn(1, Totals::default(), reason, &cancel))
            .unwrap()
            .reason,
        TurnEnd::Error
    );
}

#[test]
fn failed_grant_finalization_write_size_and_sync_failures_emit_no_finish() {
    for step in [0, 1, 2] {
        let mut h = harness(Vec::new());
        let (_, answer) = pending(&mut h.session);
        let ran = h.session.fail_grant(answer, "failed").unwrap();
        let Next::End(reason) = h.session.after_calls(Next::Continue, ran, false) else {
            panic!("failed grant must stop")
        };
        h.fs.plan(step, Fault::Fail);
        assert!(matches!(
            block_on(h.session.finish_turn(
                1,
                Totals::default(),
                reason,
                &CancellationToken::new()
            )),
            Err(SessionError::Write(_))
        ));
        assert!(!h.events.lock().unwrap().iter().any(|event| matches!(&event.kind, EventKind::Record(appended) if matches!(appended.record.body, RecordBody::TurnFinished(_)))));
    }
}

#[test]
fn grant_hold_stops_offered_calls_before_preparation_and_propagates_writer_damage() {
    use crate::record::ToolStatus;
    use crate::session::calls::{Called, tool_uses};
    for fault in [None, Some(0), Some(1), Some(2), Some(3)] {
        let mut h = harness(Vec::new());
        let root = crate::scratch::Scratch::new();
        root.file("later", "never read");
        let workspace = crate::workspace::Workspace::open(&root, &[]).unwrap();
        h.session.files = Some(Arc::new(FileTools::new(
            workspace,
            None,
            &crate::permissions::SecretExclusions::default(),
        )));
        let (_, answer) = pending(&mut h.session);
        h.session.fail_grant(answer, "failed").unwrap();
        let content = [ContentBlock::ToolUse {
            id: "later".into(),
            name: "read".into(),
            disposition: crate::provider::Disposition::Executable,
            args: serde_json::from_value(json!({"path":"later"})).unwrap(),
            display: None,
        }];
        let called = Called {
            output: Seq(0),
            uses: tool_uses(&content, h.session.offering.as_ref(), false),
        };
        if let Some(step) = fault {
            h.fs.plan(step, Fault::Fail);
        }
        let result = block_on(h.session.answer(called, false, &CancellationToken::new()));
        if fault.is_some() {
            assert!(matches!(result, Err(SessionError::Write(_))));
        } else {
            result.unwrap();
            assert!(h.bodies().iter().any(|body| matches!(body,RecordBody::ToolOutcome(outcome) if outcome.status == ToolStatus::NotExecuted && matches!(&outcome.result, crate::record::Spill::Inline(result) if result == admit::STOPPING))));
        }
    }
}
