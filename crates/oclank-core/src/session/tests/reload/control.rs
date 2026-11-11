use super::*;

pub(super) struct SerialSource {
    replies: Mutex<VecDeque<SourceFuture>>,
    pub(super) requests: Mutex<Vec<Request>>,
    active: Arc<Mutex<bool>>,
}
struct SerialFuture {
    future: SourceFuture,
    active: Arc<Mutex<bool>>,
}
impl Future for SerialFuture {
    type Output = Result<Attempt, SourceError>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.future.as_mut().poll(cx)
    }
}
impl Drop for SerialFuture {
    fn drop(&mut self) {
        *self.active.lock().unwrap() = false;
    }
}
impl PolicySource for SerialSource {
    fn attempt(&self, request: Request) -> SourceFuture {
        let mut active = self.active.lock().unwrap();
        assert!(!*active, "source attempts overlap");
        *active = true;
        self.requests.lock().unwrap().push(request);
        Box::pin(SerialFuture {
            future: self.replies.lock().unwrap().pop_front().unwrap(),
            active: Arc::clone(&self.active),
        })
    }
}
pub(super) fn serial(replies: Vec<SourceFuture>) -> Arc<SerialSource> {
    Arc::new(SerialSource {
        replies: Mutex::new(replies.into()),
        requests: Mutex::new(Vec::new()),
        active: Arc::new(Mutex::new(false)),
    })
}
pub(super) fn immediate(policy: Policy, cap: PermissionMode) -> SourceFuture {
    Box::pin(std::future::ready(Ok(ready(policy, cap))))
}

#[test]
fn repeated_reload_coalesces_after_the_first_owner_drains() {
    let fs = SimFs::new();
    let (sender, receiver) = oneshot::channel();
    let mut discarded = policy();
    discarded.protected_paths.push("discarded".into());
    let mut fresh = policy();
    fresh.protected_paths.push("fresh".into());
    let source = serial(vec![
        Box::pin(async move { receiver.await.unwrap() }),
        immediate(fresh.clone(), PermissionMode::Ask),
    ]);
    let mut session = with_sources(&fs, source.clone());
    for _ in 0..4 {
        session.reload_permissions().unwrap();
    }
    assert_eq!(source.requests.lock().unwrap().len(), 1);
    assert!(
        sender
            .send(Ok(ready(discarded, PermissionMode::FullAuto)))
            .is_ok()
    );
    block_on(session.wait_reload(&CancellationToken::new(), true)).unwrap();
    assert_eq!(source.requests.lock().unwrap().len(), 2);
    assert!(!*source.active.lock().unwrap());
    assert_eq!(*session.live.policy, fresh);
    assert_eq!(session.max_mode, PermissionMode::Ask);
    assert_eq!(
        bodies_of(&fs)
            .iter()
            .filter(|b| matches!(b, RecordBody::Policy(_)))
            .count(),
        2
    );
}

#[test]
fn cancel_discards_a_started_result_and_its_coalesced_repeat() {
    let fs = SimFs::new();
    let (sender, receiver) = oneshot::channel();
    let source = serial(vec![Box::pin(async move { receiver.await.unwrap() })]);
    let mut session = with_sources(&fs, source.clone());
    let old_seq = session.live.seq;
    let old_policy = Arc::clone(&session.live.policy);
    session.reload_permissions().unwrap();
    session.reload_permissions().unwrap();
    session.cancel_reload();
    let mut candidate = policy();
    candidate.protected_paths.push("cancelled-result".into());
    assert!(
        sender
            .send(Ok(ready(candidate, PermissionMode::Ask)))
            .is_ok()
    );
    block_on(session.wait_reload(&CancellationToken::new(), true)).unwrap();
    assert_eq!(source.requests.lock().unwrap().len(), 1);
    assert!(!*source.active.lock().unwrap());
    assert_eq!(session.live.seq, old_seq);
    assert_eq!(*session.live.policy, *old_policy);
    assert_eq!(session.max_mode, PermissionMode::FullAuto);
}

#[test]
fn stale_policy_cap_or_activity_recollects_without_publishing_the_old_result() {
    for change in 0..3 {
        let fs = SimFs::new();
        let (sender, receiver) = oneshot::channel();
        let mut stale = policy();
        stale.protected_paths.push("stale".into());
        let source = serial(vec![
            Box::pin(async move { receiver.await.unwrap() }),
            immediate(policy(), PermissionMode::FullAuto),
        ]);
        let mut session = with_sources(&fs, source.clone());
        session.reload_permissions().unwrap();
        match change {
            0 => {
                let mut next = policy();
                next.protected_paths.push("new-live".into());
                session.publish_policy(next).unwrap();
            }
            1 => session.max_mode = PermissionMode::Ask,
            2 => session.set_source_activity(Activity::Active),
            _ => unreachable!(),
        }
        let before = session.live.seq;
        assert!(sender.send(Ok(ready(stale, PermissionMode::Ask))).is_ok());
        block_on(session.wait_reload(&CancellationToken::new(), true)).unwrap();
        let requests = source.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[1].max_mode,
            if change == 1 {
                PermissionMode::Ask
            } else {
                PermissionMode::FullAuto
            }
        );
        assert_eq!(
            requests[1].activity,
            if change == 2 {
                Activity::Active
            } else {
                Activity::SafeBoundary
            }
        );
        if change == 0 {
            assert_eq!(requests[1].current.protected_paths, ["new-live"]);
        }
        assert_eq!(*session.live.policy, policy());
        assert_eq!(session.live.seq > before, change == 0);
        assert!(
            !bodies_of(&fs)
                .iter()
                .any(|b| matches!(b, RecordBody::Policy(p) if p.protected_paths == ["stale"]))
        );
    }
}

#[test]
fn policy_write_and_sync_failure_emit_no_applied_event_and_keep_live_authority() {
    use crate::record::sim::Fault;
    for step in [0, 1] {
        let fs = SimFs::new();
        let mut candidate = policy();
        candidate.protected_paths.push("new".into());
        let source = Script::new(vec![Ok(ready(candidate, PermissionMode::Ask))]);
        let mut session = with_sources(&fs, source);
        let initial_seq = session.live.seq;
        let initial_policy = Arc::clone(&session.live.policy);
        let events: Arc<Mutex<Vec<Event>>> = Arc::default();
        let captured = Arc::clone(&events);
        session.events = Box::new(move |event| captured.lock().unwrap().push(event));
        session.reload_permissions().unwrap();
        fs.plan(step, Fault::Fail);
        assert!(matches!(
            block_on(session.wait_reload(&CancellationToken::new(), true)),
            Err(SessionError::Write(_))
        ));
        assert_eq!(session.live.seq, initial_seq);
        assert_eq!(*session.live.policy, *initial_policy);
        assert_eq!(session.max_mode, PermissionMode::FullAuto);
        assert!(!events.lock().unwrap().iter().any(|e| matches!(
            e.kind,
            EventKind::Permissions(PermissionEvent::Applied { .. })
        )));
    }
}

#[test]
fn root_finish_waits_for_pending_source_io_and_retains_active_version_until_it_drains() {
    use std::sync::mpsc as sync;
    use std::time::Duration;

    let fs = SimFs::new();
    let (release, receiver) = oneshot::channel();
    let dropped = Arc::new(Mutex::new(false));
    let source = Arc::new(HeldSource {
        receiver: Mutex::new(Some(receiver)),
        fs: fs.clone(),
        dropped: Arc::clone(&dropped),
    });
    let mut config = setup(Arc::new(FakeProvider::new(vec![reply("done")])), &PLAIN);
    config.sources = Some(source);
    let (sender, commands) = mpsc::channel(8);
    let (output, shown) = sync::channel();
    let mut session = Session::start(
        writer(&fs),
        config,
        Box::new(move |event| {
            if let EventKind::Record(appended) = event.kind {
                match appended.record.body {
                    RecordBody::TurnStarted(_) => {
                        sender.try_send(Command::ReloadPermissions).unwrap();
                    }
                    RecordBody::ModelOutput(_) => output.send(()).unwrap(),
                    _ => {}
                }
            }
        }),
    )
    .unwrap();
    session.inbox = Some(commands);
    session.submit("go".into(), InputSource::ExecArg).unwrap();
    let (finished, ended) = sync::channel();
    let worker = thread::spawn(move || {
        let result = block_on(session.run_turn(&CancellationToken::new())).unwrap();
        finished.send(result.reason).unwrap();
    });
    shown.recv_timeout(Duration::from_secs(10)).unwrap();
    let premature = ended.recv_timeout(Duration::from_millis(100));
    let delivered = release
        .send(Ok(ready(policy(), PermissionMode::Ask)))
        .is_ok();
    worker.join().unwrap();
    assert!(
        matches!(premature, Err(sync::RecvTimeoutError::Timeout)),
        "root ended before IO drained"
    );
    assert!(delivered);
    assert!(*dropped.lock().unwrap());
    assert!(
        bodies_of(&fs)
            .iter()
            .any(|b| matches!(b, RecordBody::TurnFinished(_)))
    );
}

#[test]
fn signalled_quit_discards_completions_during_a_worker_drain_without_repeating() {
    for (repeat, restart) in [(false, false), (true, false), (false, true)] {
        let fs = SimFs::new();
        let (source_send, source_recv) = oneshot::channel();
        let (worker_send, mut worker_recv) = oneshot::channel();
        let source = serial(vec![Box::pin(async move {
            let result = source_recv.await.unwrap();
            worker_send.send(37).unwrap();
            result
        })]);
        let mut session = with_sources(&fs, source.clone());
        let quit = CancellationToken::new();
        let turn = quit.child_token();
        session.quit = Some(quit.clone());
        let old_seq = session.live.seq;
        let old_policy = Arc::clone(&session.live.policy);
        let events: Arc<Mutex<Vec<PermissionEvent>>> = Arc::default();
        let seen = Arc::clone(&events);
        session.events = Box::new(move |event| {
            if let EventKind::Permissions(progress) = event.kind {
                seen.lock().unwrap().push(progress);
            }
        });
        session.reload_permissions().unwrap();
        if repeat {
            session.reload_permissions().unwrap();
        }
        quit.cancel();
        let mut candidate = policy();
        candidate
            .protected_paths
            .push("discarded-after-quit".into());
        assert!(
            source_send
                .send(if restart {
                    Ok(Attempt::Restart)
                } else {
                    Ok(ready(candidate, PermissionMode::Ask))
                })
                .is_ok()
        );
        assert_eq!(
            block_on(session.wait_for(&turn, &mut worker_recv)).unwrap(),
            37
        );
        assert_eq!(session.live.seq, old_seq);
        assert_eq!(*session.live.policy, *old_policy);
        assert_eq!(session.max_mode, PermissionMode::FullAuto);
        assert!(session.quitting);
        assert!(
            !events
                .lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, PermissionEvent::Applied { .. }))
        );
        session.reload_permissions().unwrap();
        assert_eq!(source.requests.lock().unwrap().len(), 1);
    }
}

#[test]
fn a_signalled_quit_does_not_start_a_fresh_load_or_an_answered_recollection() {
    let fs = SimFs::new();
    let mut held = policy();
    held.secret_exclusions = Some(excluded(&["held/**"]));
    let asked = comparison(&held, &[], Activity::SafeBoundary);
    let source = Script::new(vec![Ok(Attempt::Question(asked))]);
    let mut session = with_sources(&fs, source.clone());
    let quit = CancellationToken::new();
    session.quit = Some(quit.clone());
    let (_sender, commands) = mpsc::channel(4);
    session.inbox = Some(commands);
    session.reload_permissions().unwrap();
    block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
    quit.cancel();
    session
        .answer_permissions(crate::frontend::PermissionPromptId(1), true)
        .unwrap();
    session.reload_permissions().unwrap();
    assert_eq!(source.requests.lock().unwrap().len(), 1);
    assert!(session.quitting);
}
