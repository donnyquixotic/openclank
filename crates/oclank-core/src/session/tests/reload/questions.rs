use super::*;

#[test]
fn displayed_answer_recollects_before_publishing_and_no_retains_the_old_policy() {
    for accepted in [true, false] {
        let fs = SimFs::new();
        let mut held = policy();
        held.secret_exclusions = Some(excluded(&["held/**"]));
        let asked = comparison(&held, &[], Activity::SafeBoundary);
        let mut target = policy();
        target.secret_exclusions = Some(SecretExclusions::default());
        target.source = ConfigSource::RulesFile;
        let mut replies = vec![Ok(Attempt::Question(asked.clone()))];
        if accepted {
            replies.push(Ok(ready(target.clone(), PermissionMode::Ask)));
        }
        let source = Script::new(replies);
        let mut session = with_sources(&fs, source.clone());
        session.publish_policy(held.clone()).unwrap();
        let old = session.live.seq;
        let (sender, commands) = mpsc::channel(16);
        sender.try_send(Command::ReloadPermissions).unwrap();
        let events: Arc<Mutex<Vec<PermissionEvent>>> = Arc::default();
        let seen = Arc::clone(&events);
        session.events = Box::new(move |event| {
            if let EventKind::Permissions(progress) = event.kind {
                match &progress {
                    PermissionEvent::Question { id, .. } => sender
                        .try_send(Command::AnswerPermissions { id: *id, accepted })
                        .unwrap(),
                    PermissionEvent::Applied { .. } | PermissionEvent::Stopped { .. } => {
                        sender.try_send(Command::Quit).unwrap();
                    }
                    PermissionEvent::Loading | PermissionEvent::CommandHandled => {}
                }
                seen.lock().unwrap().push(progress);
            }
        });
        block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
        let requests = source.requests.lock().unwrap();
        assert_eq!(requests.len(), if accepted { 2 } else { 1 });
        if accepted {
            assert_eq!(requests[1].acknowledged, Some(asked));
        }
        let bodies = bodies_of(&fs);
        let policies: Vec<_> = bodies
            .iter()
            .filter_map(|body| {
                if let RecordBody::Policy(policy) = body {
                    Some(policy)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(policies.len(), if accepted { 3 } else { 2 });
        assert_eq!(
            *policies.last().unwrap(),
            if accepted { &target } else { &held }
        );
        assert_eq!(old, Seq(4));
        assert!(
            events
                .lock()
                .unwrap()
                .iter()
                .any(|event| matches!(event, PermissionEvent::Question { .. }))
        );
    }
}

#[test]
fn headless_question_stops_before_turn_or_tool_admission() {
    let fs = SimFs::new();
    let mut held = policy();
    held.secret_exclusions = Some(excluded(&["held/**"]));
    let source = Script::new(vec![Ok(Attempt::Question(comparison(
        &held,
        &[],
        Activity::SafeBoundary,
    )))]);
    let mut session = with_sources(&fs, source);
    session.publish_policy(held).unwrap();
    let (sender, commands) = mpsc::channel(8);
    sender.try_send(Command::ReloadPermissions).unwrap();
    sender.try_send(Command::Submit(submission("go"))).unwrap();
    drop(sender);
    let error =
        block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap_err();
    assert!(matches!(error, SessionError::PermissionAcknowledgement(_)));
    assert!(
        !bodies_of(&fs)
            .iter()
            .any(|body| matches!(body, RecordBody::TurnStarted(_) | RecordBody::ToolIntent(_)))
    );
}

#[test]
fn wrong_token_preserves_the_waiting_comparison() {
    let fs = SimFs::new();
    let mut held = policy();
    held.secret_exclusions = Some(excluded(&["held/**"]));
    let asked = comparison(&held, &[], Activity::SafeBoundary);
    let source = Script::new(vec![Ok(Attempt::Question(asked))]);
    let mut session = with_sources(&fs, source);
    let (_sender, commands) = mpsc::channel(4);
    session.inbox = Some(commands);
    session.reload_permissions().unwrap();
    block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
    session
        .answer_permissions(crate::frontend::PermissionPromptId(99), true)
        .unwrap();
    session
        .answer_permissions(crate::frontend::PermissionPromptId(1), false)
        .unwrap();
    assert_eq!(
        bodies_of(&fs)
            .iter()
            .filter(|body| matches!(body, RecordBody::Error(_)))
            .count(),
        1
    );
    assert!(
        bodies_of(&fs)
            .iter()
            .any(|body| matches!(body, RecordBody::Error(error) if error.class=="answer"))
    );
}

#[test]
fn invalid_input_clears_earlier_deferred_consent_before_the_root_boundary() {
    let fs = SimFs::new();
    let mut held = policy();
    held.secret_exclusions = Some(excluded(&["held/**"]));
    let asked = comparison(&held, &[], Activity::Active);
    let mut live = held.clone();
    live.source = ConfigSource::RulesFile;
    let source = Script::new(vec![
        Ok(Attempt::Question(asked.clone())),
        Ok(Attempt::Ready(Ready {
            loaded: Loaded {
                commands: crate::permissions::CommandRules::default(),
                policy: live,
                max_mode: PermissionMode::FullAuto,
                diagnostics: Vec::new(),
            },
            deferred: asked.deferred(),
        })),
        Err(SourceError::Load("invalid source".into())),
    ]);
    let provider = Arc::new(FakeProvider::new(vec![reply("done")]));
    let mut config = setup(provider, &PLAIN);
    config.policy = held.clone();
    config.sources = Some(source.clone());
    let (sender, commands) = mpsc::channel(16);
    let sink: EventSink = Box::new(move |event| match event.kind {
        EventKind::Record(appended) => match appended.record.body {
            RecordBody::TurnStarted(_) => sender.try_send(Command::ReloadPermissions).unwrap(),
            RecordBody::TurnFinished(_) => sender.try_send(Command::Quit).unwrap(),
            _ => {}
        },
        EventKind::Permissions(PermissionEvent::Question { id, .. }) => sender
            .try_send(Command::AnswerPermissions { id, accepted: true })
            .unwrap(),
        EventKind::Permissions(PermissionEvent::Applied { .. }) => {
            sender.try_send(Command::ReloadPermissions).unwrap();
        }
        _ => {}
    });
    let mut session = Session::start(writer(&fs), config, sink).unwrap();
    session.submit("go".into(), InputSource::ExecArg).unwrap();
    block_on(session.run(commands, Ending::Interactive, CancellationToken::new())).unwrap();
    assert_eq!(source.requests.lock().unwrap().len(), 3);
    let policies: Vec<_> = bodies_of(&fs)
        .into_iter()
        .filter_map(|body| {
            if let RecordBody::Policy(p) = body {
                Some(p)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(policies, [held]);
}

#[test]
fn baseline_restart_discards_the_previous_answer_before_recollection() {
    for stale in [false, true] {
        let fs = SimFs::new();
        let mut held = policy();
        held.secret_exclusions = Some(excluded(&["held/**"]));
        let asked = comparison(&held, &[], Activity::SafeBoundary);
        let source = Script::new(vec![
            Ok(Attempt::Question(asked.clone())),
            Ok(Attempt::Restart),
            Ok(Attempt::Question(asked.clone())),
        ]);
        let mut session = with_sources(&fs, source.clone());
        session.publish_policy(held.clone()).unwrap();
        let (_sender, commands) = mpsc::channel(4);
        session.inbox = Some(commands);
        session.reload_permissions().unwrap();
        block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
        session
            .answer_permissions(crate::frontend::PermissionPromptId(1), true)
            .unwrap();
        if stale {
            let mut changed = (*session.live.policy).clone();
            changed.protected_paths.push("new-live-protection".into());
            session.publish_policy(changed).unwrap();
        }
        block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
        let requests = source.requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[1].acknowledged, Some(asked));
        assert!(requests[2].acknowledged.is_none());
        drop(requests);
        session
            .answer_permissions(crate::frontend::PermissionPromptId(2), false)
            .unwrap();
    }
}
