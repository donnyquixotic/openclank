use super::*;
use crate::frontend::PermissionPromptId;
use crate::session::inbox::Inbound;

fn observe(session: &mut Session) -> Arc<Mutex<Vec<EventKind>>> {
    let events: Arc<Mutex<Vec<EventKind>>> = Arc::default();
    let seen = Arc::clone(&events);
    session.events = Box::new(move |event| seen.lock().unwrap().push(event.kind));
    events
}

fn progress(events: &Arc<Mutex<Vec<EventKind>>>) -> Vec<PermissionEvent> {
    std::mem::take(&mut *events.lock().unwrap())
        .into_iter()
        .filter_map(|event| match event {
            EventKind::Permissions(progress) => Some(progress),
            _ => None,
        })
        .collect()
}

fn refused_answer(
    session: &mut Session,
    events: &Arc<Mutex<Vec<EventKind>>>,
    id: PermissionPromptId,
) {
    session
        .handle(
            Inbound::Command(Command::AnswerPermissions { id, accepted: true }),
            None,
        )
        .unwrap();
    let refused = events.lock().unwrap();
    assert!(
        matches!(refused.first(), Some(EventKind::Record(appended)) if matches!(&appended.record.body, RecordBody::Error(error) if error.class == "answer"))
    );
    assert!(matches!(
        refused.last(),
        Some(EventKind::Permissions(PermissionEvent::CommandHandled))
    ));
    assert_eq!(
        refused
            .iter()
            .filter(|event| matches!(
                event,
                EventKind::Permissions(PermissionEvent::CommandHandled)
            ))
            .count(),
        1
    );
    drop(refused);
    assert_eq!(progress(events), [PermissionEvent::CommandHandled]);
}

#[test]
fn every_local_permission_command_is_acknowledged_after_synchronous_handling() {
    for accepted in [false, true] {
        let fs = SimFs::new();
        let mut held = policy();
        held.secret_exclusions = Some(excluded(&["held/**"]));
        let asked = comparison(&held, &[], Activity::SafeBoundary);
        let mut replies = vec![Ok(Attempt::Question(asked))];
        if accepted {
            replies.push(Ok(ready(policy(), PermissionMode::Ask)));
        }
        let mut session = with_sources(&fs, Script::new(replies));
        session.publish_policy(held).unwrap();
        let (_sender, commands) = mpsc::channel(4);
        session.inbox = Some(commands);
        let events = observe(&mut session);
        session
            .handle(Inbound::Command(Command::ReloadPermissions), None)
            .unwrap();
        assert_eq!(
            progress(&events),
            [PermissionEvent::Loading, PermissionEvent::CommandHandled]
        );
        block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
        let questions = progress(&events);
        let [PermissionEvent::Question { id, .. }] = questions.as_slice() else {
            panic!("one question")
        };
        session
            .handle(
                Inbound::Command(Command::AnswerPermissions { id: *id, accepted }),
                None,
            )
            .unwrap();
        let answered = progress(&events);
        assert_eq!(answered.len(), 2);
        assert_eq!(answered[1], PermissionEvent::CommandHandled);
        assert!(if accepted {
            matches!(answered[0], PermissionEvent::Loading)
        } else {
            matches!(answered[0], PermissionEvent::Stopped { .. })
        });
        block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
        let completed = progress(&events);
        assert!(if accepted {
            matches!(completed.as_slice(), [PermissionEvent::Applied { .. }])
        } else {
            completed.is_empty()
        });
        refused_answer(&mut session, &events, *id);
    }
}

#[test]
fn disabled_reload_and_stale_answer_are_acknowledged_but_cancel_is_not() {
    let fs = SimFs::new();
    let config = setup(Arc::new(FakeProvider::new(vec![])), &PLAIN);
    let mut session = Session::start(writer(&fs), config, Box::new(|_| {})).unwrap();
    let events = observe(&mut session);
    session
        .handle(Inbound::Command(Command::ReloadPermissions), None)
        .unwrap();
    let disabled = progress(&events);
    assert!(matches!(
        disabled.as_slice(),
        [
            PermissionEvent::Stopped { .. },
            PermissionEvent::CommandHandled
        ]
    ));
    session
        .handle(
            Inbound::Command(Command::AnswerPermissions {
                id: PermissionPromptId(1),
                accepted: false,
            }),
            None,
        )
        .unwrap();
    assert_eq!(progress(&events), [PermissionEvent::CommandHandled]);
    session
        .handle(Inbound::Command(Command::Cancel), None)
        .unwrap();
    assert_eq!(progress(&events), []);
}

#[test]
fn automatic_deferred_completion_does_not_acknowledge_a_local_command() {
    let fs = SimFs::new();
    let mut held = policy();
    held.secret_exclusions = Some(excluded(&["held/**"]));
    let asked = comparison(&held, &[], Activity::Active);
    let source = Script::new(vec![
        Ok(Attempt::Question(asked.clone())),
        Ok(Attempt::Ready(Ready {
            loaded: Loaded {
                commands: crate::permissions::CommandRules::default(),
                policy: held.clone(),
                max_mode: PermissionMode::FullAuto,
                diagnostics: Vec::new(),
            },
            deferred: asked.deferred(),
        })),
        Ok(ready(policy(), PermissionMode::Ask)),
    ]);
    let mut session = with_sources(&fs, source.clone());
    session.publish_policy(held).unwrap();
    session.set_source_activity(Activity::Active);
    let (_sender, commands) = mpsc::channel(4);
    session.inbox = Some(commands);
    session
        .handle(Inbound::Command(Command::ReloadPermissions), None)
        .unwrap();
    block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
    session
        .handle(
            Inbound::Command(Command::AnswerPermissions {
                id: PermissionPromptId(1),
                accepted: true,
            }),
            None,
        )
        .unwrap();
    block_on(session.wait_reload(&CancellationToken::new(), false)).unwrap();
    session.set_source_activity(Activity::SafeBoundary);
    let events = observe(&mut session);
    block_on(session.source_boundary(false, &CancellationToken::new())).unwrap();
    assert_eq!(source.requests.lock().unwrap().len(), 3);
    assert!(matches!(
        progress(&events).as_slice(),
        [PermissionEvent::Loading, PermissionEvent::Applied { .. }]
    ));
}
