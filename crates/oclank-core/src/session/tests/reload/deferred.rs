use super::*;

pub(super) fn active_ready(question: &Question, held: Policy) -> Attempt {
    Attempt::Ready(Ready {
        loaded: Loaded {
            commands: crate::permissions::CommandRules::default(),
            policy: held,
            max_mode: PermissionMode::FullAuto,
            diagnostics: Vec::new(),
        },
        deferred: question.deferred(),
    })
}
fn holding(fs: &SimFs, source: Arc<dyn PolicySource>, held: Policy) -> Session {
    let mut session = with_sources(fs, source);
    session.publish_policy(held).unwrap();
    session.set_source_activity(Activity::Active);
    session
}
pub(super) fn answer(session: &mut Session, id: u64) {
    session.reload_permissions().unwrap();
    block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
    session
        .answer_permissions(crate::frontend::PermissionPromptId(id), true)
        .unwrap();
    block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
}

#[test]
fn accepted_removal_waits_for_a_fresh_safe_load_even_when_active_policy_is_a_noop() {
    for cancel_without_request in [false, true] {
        let fs = SimFs::new();
        let mut held = policy();
        held.secret_exclusions = Some(excluded(&["held/**"]));
        let asked = comparison(&held, &[], Activity::Active);
        let mut target = policy();
        target.secret_exclusions = Some(excluded(&[]));
        let source = Script::new(vec![
            Ok(Attempt::Question(asked.clone())),
            Ok(active_ready(&asked, held.clone())),
            Ok(ready(target.clone(), PermissionMode::Ask)),
        ]);
        let mut session = holding(&fs, source.clone(), held.clone());
        let (_sender, commands) = mpsc::channel(4);
        session.inbox = Some(commands);
        let initial = session.live.seq;
        answer(&mut session, 1);
        assert_eq!(session.live.seq, initial);
        assert_eq!(*session.live.policy, held);
        if cancel_without_request {
            session.cancel_reload();
        }
        session.set_source_activity(Activity::SafeBoundary);
        block_on(session.source_boundary(false, &CancellationToken::new())).unwrap();
        assert_eq!(*session.live.policy, target);
        let requests = source.requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[2].activity, Activity::SafeBoundary);
        assert_eq!(requests[2].deferred, asked.deferred());
    }
}

#[test]
fn cancel_does_not_restore_invalidated_deferred_even_after_sources_revert() {
    let fs = SimFs::new();
    let mut held = policy();
    held.secret_exclusions = Some(excluded(&["held/**"]));
    let a = comparison(&held, &[], Activity::Active);
    let b = comparison(&held, &["other/**"], Activity::Active);
    let source = Script::new(vec![
        Ok(Attempt::Question(a.clone())),
        Ok(active_ready(&a, held.clone())),
        Ok(Attempt::Question(b.clone())),
        Ok(active_ready(&b, held.clone())),
        Ok(Attempt::Question(a)),
    ]);
    let mut session = holding(&fs, source.clone(), held.clone());
    let (_sender, commands) = mpsc::channel(4);
    session.inbox = Some(commands);
    answer(&mut session, 1);
    session.reload_permissions().unwrap();
    block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
    session
        .answer_permissions(crate::frontend::PermissionPromptId(2), true)
        .unwrap();
    session.cancel_reload();
    block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
    session.set_source_activity(Activity::SafeBoundary);
    block_on(session.source_boundary(false, &CancellationToken::new())).unwrap();
    assert_eq!(
        source.requests.lock().unwrap().len(),
        4,
        "old consent never completes"
    );
    session.reload_permissions().unwrap();
    block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
    assert_eq!(source.requests.lock().unwrap().len(), 5);
    assert!(source.requests.lock().unwrap()[4].deferred.is_none());
    session
        .answer_permissions(crate::frontend::PermissionPromptId(3), false)
        .unwrap();
    assert_eq!(*session.live.policy, held);
}

#[test]
fn refusal_of_a_later_question_revokes_earlier_deferred() {
    let fs = SimFs::new();
    let mut held = policy();
    held.secret_exclusions = Some(excluded(&["held/**"]));
    let a = comparison(&held, &[], Activity::Active);
    let source = Script::new(vec![
        Ok(Attempt::Question(a.clone())),
        Ok(active_ready(&a, held.clone())),
        Ok(Attempt::Question(a)),
    ]);
    let mut session = holding(&fs, source.clone(), held.clone());
    let (_sender, commands) = mpsc::channel(4);
    session.inbox = Some(commands);
    answer(&mut session, 1);
    session.reload_permissions().unwrap();
    block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
    session
        .answer_permissions(crate::frontend::PermissionPromptId(2), false)
        .unwrap();
    session.set_source_activity(Activity::SafeBoundary);
    block_on(session.source_boundary(false, &CancellationToken::new())).unwrap();
    assert_eq!(source.requests.lock().unwrap().len(), 3);
    assert_eq!(*session.live.policy, held);
}

#[test]
fn an_unanswered_active_question_is_recollected_at_the_safe_root_with_a_fresh_token() {
    let fs = SimFs::new();
    let mut held = policy();
    held.secret_exclusions = Some(excluded(&["held/**"]));
    let active = comparison(&held, &[], Activity::Active);
    let safe = comparison(&held, &[], Activity::SafeBoundary);
    let source = Script::new(vec![
        Ok(Attempt::Question(active)),
        Ok(Attempt::Question(safe)),
    ]);
    let mut session = holding(&fs, source.clone(), held);
    let (_sender, commands) = mpsc::channel(4);
    session.inbox = Some(commands);
    session.reload_permissions().unwrap();
    block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
    session.set_source_activity(Activity::SafeBoundary);
    block_on(session.source_boundary(false, &CancellationToken::new())).unwrap();
    assert_eq!(
        source.requests.lock().unwrap().len(),
        2,
        "recollect before any answer"
    );
    assert_eq!(
        source.requests.lock().unwrap()[1].activity,
        Activity::SafeBoundary
    );
    session
        .answer_permissions(crate::frontend::PermissionPromptId(1), true)
        .unwrap();
    session
        .answer_permissions(crate::frontend::PermissionPromptId(2), false)
        .unwrap();
    assert_eq!(source.requests.lock().unwrap().len(), 2);
    assert!(
        bodies_of(&fs)
            .iter()
            .any(|b| matches!(b, RecordBody::Error(e) if e.class == "answer"))
    );
}

#[test]
fn cancelling_a_user_load_preserves_prior_valid_consent_but_a_boundary_load_revokes_it() {
    use super::control::{immediate, serial};
    for boundary in [false, true] {
        let fs = SimFs::new();
        let mut held = policy();
        held.secret_exclusions = Some(excluded(&["held/**"]));
        let asked = comparison(&held, &[], Activity::Active);
        let mut target = policy();
        target.secret_exclusions = Some(excluded(&[]));
        let (release, receiver) = oneshot::channel();
        let mut replies: Vec<SourceFuture> = vec![
            Box::pin(std::future::ready(Ok(Attempt::Question(asked.clone())))),
            Box::pin(std::future::ready(Ok(active_ready(&asked, held.clone())))),
            Box::pin(async move { receiver.await.unwrap() }),
        ];
        if !boundary {
            replies.push(immediate(target.clone(), PermissionMode::Ask));
        }
        let source = serial(replies);
        let mut session = holding(&fs, source.clone(), held.clone());
        let (sender, commands) = mpsc::channel(4);
        session.inbox = Some(commands);
        answer(&mut session, 1);
        if boundary {
            session.set_source_activity(Activity::SafeBoundary);
            sender.try_send(Command::Cancel).unwrap();
            assert!(release.send(Ok(ready(target, PermissionMode::Ask))).is_ok());
            block_on(session.source_boundary(false, &CancellationToken::new())).unwrap();
            assert_eq!(*session.live.policy, held);
        } else {
            session.reload_permissions().unwrap();
            session.cancel_reload();
            assert!(
                release
                    .send(Ok(ready(policy(), PermissionMode::Ask)))
                    .is_ok()
            );
            block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
            assert_eq!(*session.live.policy, held);
            session.set_source_activity(Activity::SafeBoundary);
            block_on(session.source_boundary(false, &CancellationToken::new())).unwrap();
            assert_eq!(*session.live.policy, target);
            assert_eq!(
                source.requests.lock().unwrap()[3].deferred,
                asked.deferred()
            );
        }
        block_on(session.source_boundary(false, &CancellationToken::new())).unwrap();
        assert_eq!(
            source.requests.lock().unwrap().len(),
            if boundary { 3 } else { 4 }
        );
    }
}

#[test]
fn a_finished_turn_cancel_is_not_reinterpreted_as_revoking_its_safe_boundary_load() {
    let fs = SimFs::new();
    let mut held = policy();
    held.secret_exclusions = Some(excluded(&["held/**"]));
    let asked = comparison(&held, &[], Activity::Active);
    let mut target = policy();
    target.secret_exclusions = Some(excluded(&[]));
    let source = Script::new(vec![
        Ok(Attempt::Question(asked.clone())),
        Ok(active_ready(&asked, held.clone())),
        Ok(ready(target.clone(), PermissionMode::Ask)),
    ]);
    let provider = Arc::new(FakeProvider::new(vec![reply("done")]));
    let mut config = setup(provider, &PLAIN);
    config.policy = held;
    config.sources = Some(source.clone());
    let (sender, commands) = mpsc::channel(8);
    let mut applied = 0;
    let session = Session::start(
        writer(&fs),
        config,
        Box::new(move |event| match event.kind {
            EventKind::Record(appended)
                if matches!(appended.record.body, RecordBody::TurnStarted(_)) =>
            {
                sender.try_send(Command::ReloadPermissions).unwrap();
            }
            EventKind::Permissions(PermissionEvent::Question { id, .. }) => {
                sender
                    .try_send(Command::AnswerPermissions { id, accepted: true })
                    .unwrap();
            }
            EventKind::Permissions(PermissionEvent::Applied { .. }) => {
                applied += 1;
                sender
                    .try_send(if applied == 1 {
                        Command::Cancel
                    } else {
                        Command::Quit
                    })
                    .unwrap();
            }
            _ => {}
        }),
    )
    .unwrap();
    let mut session = session;
    session.submit("go".into(), InputSource::ExecArg).unwrap();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    let requests = source.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].activity, Activity::SafeBoundary);
    let bodies = bodies_of(&fs);
    assert!(
        bodies
            .iter()
            .any(|b| matches!(b, RecordBody::TurnFinished(f) if f.reason == TurnEnd::Cancelled))
    );
    assert_eq!(
        bodies
            .iter()
            .filter_map(|b| match b {
                RecordBody::Policy(p) => Some(p),
                _ => None,
            })
            .next_back(),
        Some(&target)
    );
}

#[test]
fn a_stale_error_revokes_earlier_deferred_before_any_recollection_or_boundary() {
    let fs = SimFs::new();
    let mut held = policy();
    held.secret_exclusions = Some(excluded(&["held/**"]));
    let a = comparison(&held, &[], Activity::Active);
    let source = Script::new(vec![
        Ok(Attempt::Question(a.clone())),
        Ok(active_ready(&a, held.clone())),
        Err(SourceError::Load("invalid sources".into())),
        Ok(Attempt::Question(a)),
    ]);
    let mut session = holding(&fs, source.clone(), held);
    let (_sender, commands) = mpsc::channel(4);
    session.inbox = Some(commands);
    answer(&mut session, 1);
    session.reload_permissions().unwrap();
    let mut next = (*session.live.policy).clone();
    next.protected_paths.push("changed-live-policy".into());
    session.publish_policy(next).unwrap();
    block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
    assert_eq!(
        source.requests.lock().unwrap().len(),
        3,
        "invalid pass does not retry with old consent"
    );
    session.set_source_activity(Activity::SafeBoundary);
    block_on(session.source_boundary(false, &CancellationToken::new())).unwrap();
    assert_eq!(
        source.requests.lock().unwrap().len(),
        3,
        "invalidated consent does not complete"
    );
    session.reload_permissions().unwrap();
    block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
    assert!(source.requests.lock().unwrap()[3].deferred.is_none());
    session
        .answer_permissions(crate::frontend::PermissionPromptId(2), false)
        .unwrap();
}

#[test]
fn cancelling_automatic_question_recollection_revokes_matching_prior_deferred() {
    let fs = SimFs::new();
    let mut held = policy();
    held.secret_exclusions = Some(excluded(&["held/**"]));
    let a = comparison(&held, &[], Activity::Active);
    let mut later = a.clone();
    later.exclusions_acknowledged = true;
    later
        .project
        .loss
        .protected_paths
        .push("another-project-loss".into());
    assert!(later.required());
    let mut target = policy();
    target.secret_exclusions = Some(excluded(&[]));
    let source = Script::new(vec![
        Ok(Attempt::Question(a.clone())),
        Ok(active_ready(&a, held.clone())),
        Ok(Attempt::Question(later)),
        Ok(ready(target, PermissionMode::FullAuto)),
        Ok(Attempt::Question(a)),
    ]);
    let mut session = holding(&fs, source.clone(), held.clone());
    let (sender, commands) = mpsc::channel(4);
    session.inbox = Some(commands);
    answer(&mut session, 1);
    session.reload_permissions().unwrap();
    block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
    session.set_source_activity(Activity::SafeBoundary);
    sender.try_send(Command::Cancel).unwrap();
    block_on(session.source_boundary(false, &CancellationToken::new())).unwrap();
    assert_eq!(*session.live.policy, held);
    block_on(session.source_boundary(false, &CancellationToken::new())).unwrap();
    assert_eq!(
        source.requests.lock().unwrap().len(),
        4,
        "automatic cancellation revokes rather than reschedules"
    );
    session.reload_permissions().unwrap();
    block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
    assert!(source.requests.lock().unwrap()[4].deferred.is_none());
    session
        .answer_permissions(crate::frontend::PermissionPromptId(3), false)
        .unwrap();
}

#[test]
fn a_signalled_quit_prevents_an_automatic_deferred_load_from_starting() {
    let fs = SimFs::new();
    let mut held = policy();
    held.secret_exclusions = Some(excluded(&["held/**"]));
    let a = comparison(&held, &[], Activity::Active);
    let source = Script::new(vec![
        Ok(Attempt::Question(a.clone())),
        Ok(active_ready(&a, held.clone())),
    ]);
    let mut session = holding(&fs, source.clone(), held.clone());
    let quit = CancellationToken::new();
    session.quit = Some(quit.clone());
    let (_sender, commands) = mpsc::channel(4);
    session.inbox = Some(commands);
    answer(&mut session, 1);
    session.set_source_activity(Activity::SafeBoundary);
    quit.cancel();
    block_on(session.source_boundary(false, &CancellationToken::new())).unwrap();
    assert_eq!(source.requests.lock().unwrap().len(), 2);
    assert_eq!(*session.live.policy, held);
    assert!(session.quitting);
}
