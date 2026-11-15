use super::*;
use crate::permissions::source_load::{PolicySource, Request, SourceFuture};

struct Immediate(Mutex<Option<Attempt>>);
impl PolicySource for Immediate {
    fn attempt(&self, _: Request) -> SourceFuture {
        let ready = self.0.lock().unwrap().take().unwrap();
        Box::pin(async move { Ok(ready) })
    }
}

fn source(session: &mut Session, policy: Policy, commands: CommandRules) {
    session.reload = Some(crate::session::reload::Reload::new(Arc::new(Immediate(
        Mutex::new(Some(Attempt::Ready(Ready {
            loaded: Loaded {
                policy,
                commands,
                max_mode: PermissionMode::FullAuto,
                diagnostics: vec![],
            },
            deferred: None,
        }))),
    ))));
}

#[test]
fn queued_reload_at_intent_waits_until_the_native_spawn_handshake() {
    let fs = SimFs::new();
    let mut session = started(&fs, false);
    let mut policy = (*session.live.policy).clone();
    policy.protected_paths.push("published-after-spawn".into());
    source(&mut session, policy, CommandRules::default());
    let (sender, receiver) = tokio::sync::mpsc::channel(4);
    session.inbox = Some(receiver);
    let queued = Arc::new(AtomicUsize::new(0));
    let queued_sink = Arc::clone(&queued);
    session.events = Box::new(move |event| {
        if matches!(&event.kind,EventKind::Record(appended) if matches!(appended.record.body,RecordBody::ToolIntent(_)))
        {
            sender.try_send(Command::ReloadPermissions).unwrap();
            queued_sink.store(1, Ordering::SeqCst);
        }
    });
    let spawned = Arc::new(AtomicUsize::new(0));
    let (worker, prepared) = prepare(&mut session, &fs, 0, &spawned);
    let op = call(&mut session);
    session
        .decide_shell(op, prepared.command().facts().view())
        .unwrap();
    approve(&mut session, op);
    block_on(session.launch_shell(
        worker,
        prepared,
        op,
        args(),
        &CancellationToken::new(),
        LaunchApproval::Yes,
    ))
    .unwrap();
    assert_eq!(queued.load(Ordering::SeqCst), 1);
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
    assert!(
        session
            .live
            .policy
            .protected_paths
            .iter()
            .any(|path| path == "published-after-spawn")
    );
    let intent = session
        .records
        .iter()
        .position(|record| matches!(record.body, RecordBody::ToolIntent(_)))
        .unwrap();
    let policy = session
        .records
        .iter()
        .rposition(|record| matches!(record.body, RecordBody::Policy(_)))
        .unwrap();
    assert!(intent < policy);
    // Prepared::run checks the durable log before its spawn hook: the intent is still last there.
    assert_eq!(decision(&session, op).decision, Decision::Ask);
}

#[test]
fn preparation_serves_queued_input_and_same_sequence_source_refresh_without_resolving_again() {
    let fs = SimFs::new();
    let mut session = started(&fs, false);
    let (policy, commands) = current(true);
    source(&mut session, policy, commands);
    let (sender, receiver) = tokio::sync::mpsc::channel(4);
    session.inbox = Some(receiver);
    let spawned = Arc::new(AtomicUsize::new(0));
    let cancel = CancellationToken::new();
    let backend = Arc::new(Backend {
        fs,
        spawned: Arc::clone(&spawned),
        result: 0,
        during_prepare: Some(sender),
    });
    let (worker, prepared) = block_on(session.prepare_shell(
        backend,
        ShellCall::validate(&args()).unwrap().into(),
        Stop::new(cancel.clone(), Instant::now() + Duration::from_secs(5)),
        &cancel,
    ))
    .unwrap();
    let prepared = prepared.unwrap();
    assert_eq!(session.snapshot.seq, session.live.seq);
    assert!(session.snapshot.commands.denies()[0].selector.is_none());
    assert!(session.live.commands.denies()[0].selector.is_some());
    assert!(session.records.iter().any(|record|matches!(&record.body,RecordBody::UserInput(input) if input.text=="queued during metadata" && input.state==InputState::Queued)));
    let op = call(&mut session);
    assert!(matches!(
        session
            .decide_shell(op, prepared.command().facts().view())
            .unwrap(),
        Admission::Settled
    ));
    worker.finish();
    assert_eq!(spawned.load(Ordering::SeqCst), 0);
}

#[test]
fn spawn_failure_settles_but_worker_disconnect_leaves_the_synced_intent_unsettled() {
    for result in [4, 5] {
        let fs = SimFs::new();
        let mut session = started(&fs, false);
        let spawned = Arc::new(AtomicUsize::new(0));
        let (worker, prepared) = prepare(&mut session, &fs, result, &spawned);
        let op = call(&mut session);
        session
            .decide_shell(op, prepared.command().facts().view())
            .unwrap();
        approve(&mut session, op);
        let launched = block_on(session.launch_shell(
            worker,
            prepared,
            op,
            args(),
            &CancellationToken::new(),
            LaunchApproval::Yes,
        ));
        assert_eq!(spawned.load(Ordering::SeqCst), 0);
        if result == 4 {
            assert_eq!(launched.unwrap(), admit::Ran::Finished);
            assert!(
                matches!(&session.records.last().unwrap().body,RecordBody::ToolOutcome(outcome) if outcome.error.as_ref().unwrap().class==crate::record::ErrorClass::Io && outcome.capture.is_none() && outcome.process.is_none())
            );
        } else {
            assert!(matches!(launched, Err(SessionError::ToolWorker)));
            assert!(matches!(
                durable_records(&fs.crash(0)).last().unwrap().body,
                RecordBody::ToolIntent(_)
            ));
            assert!(!session.records.iter().any(|record| matches!(
                record.body,
                RecordBody::ToolOutcome(_) | RecordBody::TurnFinished(_) | RecordBody::Shutdown(_)
            )));
        }
    }
}

#[test]
fn cancellation_after_intent_sync_never_dispatches_the_worker() {
    let fs = SimFs::new();
    let mut session = started(&fs, false);
    let cancel = CancellationToken::new();
    let sink_cancel = cancel.clone();
    session.events = Box::new(move |event| {
        if matches!(&event.kind,EventKind::Record(appended) if matches!(appended.record.body,RecordBody::ToolIntent(_)))
        {
            sink_cancel.cancel();
        }
    });
    let spawned = Arc::new(AtomicUsize::new(0));
    let (worker, prepared) = prepare(&mut session, &fs, 0, &spawned);
    let op = call(&mut session);
    session
        .decide_shell(op, prepared.command().facts().view())
        .unwrap();
    approve(&mut session, op);
    assert_eq!(
        block_on(session.launch_shell(worker, prepared, op, args(), &cancel, LaunchApproval::Yes))
            .unwrap(),
        admit::Ran::Stopped
    );
    assert_eq!(spawned.load(Ordering::SeqCst), 0);
    assert!(
        matches!(&session.records.last().unwrap().body,RecordBody::ToolOutcome(outcome) if outcome.status==ToolStatus::Cancelled)
    );
}

#[test]
fn released_unknown_ownership_publishes_capture_then_holds_the_session() {
    let fs = SimFs::new();
    let mut session = started(&fs, false);
    let spawned = Arc::new(AtomicUsize::new(0));
    let (worker, prepared) = prepare(&mut session, &fs, 3, &spawned);
    let op = call(&mut session);
    session
        .decide_shell(op, prepared.command().facts().view())
        .unwrap();
    approve(&mut session, op);
    assert_eq!(
        block_on(session.launch_shell(
            worker,
            prepared,
            op,
            args(),
            &CancellationToken::new(),
            LaunchApproval::Yes
        ))
        .unwrap(),
        admit::Ran::Ownership
    );
    assert!(
        matches!(&session.records.last().unwrap().body,RecordBody::Error(error) if error.class=="ownership")
    );
    assert!(session.records.iter().any(|record|matches!(&record.body,RecordBody::ToolOutcome(outcome) if outcome.capture.is_some() && !outcome.process.unwrap().reaped)));
}

#[test]
fn failed_capture_preparation_preserves_the_released_account_and_other_stream() {
    let fs = SimFs::new();
    let mut session = started(&fs, false);
    let spawned = Arc::new(AtomicUsize::new(0));
    let (worker, prepared) = prepare(&mut session, &fs, 6, &spawned);
    let op = call(&mut session);
    session
        .decide_shell(op, prepared.command().facts().view())
        .unwrap();
    approve(&mut session, op);
    block_on(session.launch_shell(
        worker,
        prepared,
        op,
        args(),
        &CancellationToken::new(),
        LaunchApproval::Yes,
    ))
    .unwrap();
    let RecordBody::ToolOutcome(outcome) = &session.records.last().unwrap().body else {
        panic!("outcome missing")
    };
    assert_eq!(outcome.status, ToolStatus::Ok);
    assert_eq!(outcome.exit, Some(crate::record::Exit::Code(0)));
    assert!(outcome.process.unwrap().reaped);
    let capture = outcome.capture.unwrap();
    assert_eq!(capture.stdout.state, crate::record::CaptureState::Failed);
    assert_eq!(capture.stderr.state, crate::record::CaptureState::Complete);
    assert_eq!(capture.stderr.bytes_total, 3);
    assert!(
        matches!(&outcome.result, Spill::Inline(text) if text.contains("stdout capture preparation failed"))
    );
}

#[test]
fn intent_arguments_cannot_differ_from_the_prepared_words_or_timeout() {
    for fields in [
        json!({"argv":["different"],"timeout_s":5}),
        json!({"argv":["native"],"timeout_s":6}),
    ] {
        let fs = SimFs::new();
        let mut session = started(&fs, false);
        let spawned = Arc::new(AtomicUsize::new(0));
        let (worker, prepared) = prepare(&mut session, &fs, 0, &spawned);
        let op = call(&mut session);
        session
            .decide_shell(op, prepared.command().facts().view())
            .unwrap();
        approve(&mut session, op);
        assert!(matches!(
            block_on(session.launch_shell(
                worker,
                prepared,
                op,
                serde_json::from_value(fields).unwrap(),
                &CancellationToken::new(),
                LaunchApproval::Yes,
            )),
            Err(SessionError::PreparedCommandMismatch)
        ));
        assert_eq!(spawned.load(Ordering::SeqCst), 0);
        assert!(!session.records.iter().any(|record| matches!(
            record.body,
            RecordBody::ToolIntent(_) | RecordBody::ToolOutcome(_)
        )));
    }
}

#[test]
fn native_words_must_match_the_expected_execution_for_every_request_form() {
    use crate::tools::shell::request::ShellInput;
    for fields in [
        json!({"argv":["native"],"timeout_s":5}),
        json!({"script":"'native'","timeout_s":5}),
        json!({"script":"native; native","timeout_s":5}),
    ] {
        let fs = SimFs::new();
        let mut session = started(&fs, false);
        let spawned = Arc::new(AtomicUsize::new(0));
        let cancel = CancellationToken::new();
        let args = serde_json::from_value(fields).unwrap();
        let input = ShellInput::validate(&args).unwrap();
        let backend = Arc::new(Backend {
            fs: fs.clone(),
            spawned: Arc::clone(&spawned),
            result: 15,
            during_prepare: None,
        });
        let (worker, prepared) = block_on(session.prepare_shell(
            backend,
            input,
            Stop::new(cancel.clone(), Instant::now() + Duration::from_secs(5)),
            &cancel,
        ))
        .unwrap();
        let prepared = prepared.unwrap();
        let op = call(&mut session);
        if prepared.script().is_some() {
            session.decide_script(op, &prepared).unwrap().unwrap();
        } else {
            session
                .decide_shell(op, prepared.command().facts().view())
                .unwrap();
        }
        approve(&mut session, op);
        assert!(matches!(
            block_on(session.launch_shell(
                worker,
                prepared,
                op,
                args,
                &cancel,
                LaunchApproval::Yes
            )),
            Err(SessionError::PreparedCommandMismatch)
        ));
        assert_eq!(spawned.load(Ordering::SeqCst), 0);
        assert!(!session.records.iter().any(|record| matches!(
            record.body,
            RecordBody::ToolIntent(_) | RecordBody::ProcessStarted(_) | RecordBody::ToolOutcome(_)
        )));
    }
}
