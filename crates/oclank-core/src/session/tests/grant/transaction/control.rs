//! Source consent, restarts and stale completions retain the pending answer's exact owner.

use super::*;
use crate::frontend::PermissionEvent;
use crate::permissions::SecretExclusions;
use crate::permissions::source_load::{
    Activity, Change, Current, CurrentChange, Question, Relaxation, Restrictions,
};

fn question() -> Question {
    let old = Restrictions {
        deny: vec![],
        protected_paths: vec!["previous/**".into()],
        max_mode: PermissionMode::FullAuto,
    };
    let target = Restrictions {
        deny: vec![],
        protected_paths: vec![],
        max_mode: PermissionMode::FullAuto,
    };
    let loss = Relaxation::between(&old, &target);
    Question {
        current: CurrentChange::new(
            Some(Current {
                policy: &policy(),
                max_mode: Some(PermissionMode::FullAuto),
            }),
            &policy(),
            PermissionMode::FullAuto,
            SecretExclusions::default(),
        ),
        project: Change { loss, target },
        exclusions_acknowledged: false,
        activity: Activity::Active,
    }
}

#[test]
fn source_question_acceptance_and_restart_keep_grant_provenance() {
    let mut h = harness(vec![]);
    let comparison = question();
    let source = Source::new(
        &h.fs,
        Ok(Stored::Stored),
        vec![
            Ok(Attempt::Question(comparison.clone())),
            Ok(Attempt::Restart),
            Ok(Attempt::Question(comparison.clone())),
            Ok(ready(loaded(Some(RULE), None))),
        ],
    );
    attach(&mut h, &source);
    let (_, answer) = pending_rule(&mut h.session, proposal());
    let (front, inbox) = mpsc::channel(16);
    h.session.inbox = Some(inbox);
    h.session.ending = Ending::Interactive;
    h.session.events = Box::new(move |event| {
        if let EventKind::Permissions(PermissionEvent::Question { id, .. }) = event.kind {
            front
                .try_send(Command::AnswerPermissions { id, accepted: true })
                .unwrap();
        }
    });
    let result =
        closed(block_on(h.session.commit_grant(answer, &CancellationToken::new())).unwrap());
    assert_eq!(result.answer, answer);
    assert_eq!(result.rule.unwrap().policy, result.state.seq);
    let requests = source.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert_eq!(
        requests
            .iter()
            .map(|request| request.acknowledged.as_ref())
            .collect::<Vec<_>>(),
        [None, Some(&comparison), None, Some(&comparison)]
    );
    assert_eq!(
        h.bodies()
            .iter()
            .filter(
                |body| matches!(body,RecordBody::Policy(policy) if policy.from_answer.is_some())
            )
            .count(),
        1
    );
}

#[test]
fn declined_cancelled_or_headless_source_consent_never_closes_the_answer() {
    for action in [0, 1, 2, 3] {
        let mut h = harness(vec![]);
        let source = Source::new(
            &h.fs,
            Ok(Stored::Stored),
            vec![Ok(Attempt::Question(question()))],
        );
        attach(&mut h, &source);
        let (_, answer) = pending_rule(&mut h.session, proposal());
        let (front, inbox) = mpsc::channel(8);
        if action == 3 {
            h.session.ending = Ending::Exec;
        } else {
            h.session.inbox = Some(inbox);
            h.session.ending = Ending::Interactive;
            h.session.events = Box::new(move |event| {
                if let EventKind::Permissions(PermissionEvent::Question { id, .. }) = event.kind {
                    front
                        .try_send(match action {
                            0 => Command::AnswerPermissions {
                                id,
                                accepted: false,
                            },
                            1 => Command::Cancel,
                            2 => Command::Quit,
                            _ => unreachable!(),
                        })
                        .unwrap();
                }
            });
        }
        assert!(matches!(
            block_on(h.session.commit_grant(answer, &CancellationToken::new())).unwrap(),
            Outcome::Held
        ));
        assert_eq!(source.requests.lock().unwrap().len(), 1);
        assert!(h.session.grant_pending());
        assert!(
            !h.bodies().iter().any(
                |body| matches!(body,RecordBody::Policy(policy) if policy.from_answer.is_some())
            )
        );
        no_execution(&h);
    }
}

#[test]
fn a_stale_loaded_result_recollects_without_closing_or_using_its_companion() {
    let mut h = harness(vec![]);
    let stale = RULE
        .replace("selected", "stale")
        .replace("/native", "/stale");
    let source = Source::new(
        &h.fs,
        Ok(Stored::Stored),
        vec![
            Ok(ready(loaded(Some(&stale), None))),
            Ok(ready(loaded(Some(RULE), None))),
        ],
    );
    attach(&mut h, &source);
    let (_, answer) = pending_rule(&mut h.session, proposal());
    let (front, inbox) = mpsc::channel(8);
    h.session.inbox = Some(inbox);
    let (publisher, publications) = std::sync::mpsc::channel();
    h.session.publications = Some(publications);
    let mut fired = false;
    h.session.events = Box::new(move |event| {
        if !fired && matches!(event.kind, EventKind::Permissions(PermissionEvent::Loading)) {
            fired = true;
            publisher.send(policy()).unwrap();
            front
                .try_send(Command::Submit(Submission {
                    text: "while loading".into(),
                    attachments: vec![],
                    images: vec![],
                    source: InputSource::Tui,
                }))
                .unwrap();
        }
    });
    let result =
        closed(block_on(h.session.commit_grant(answer, &CancellationToken::new())).unwrap());
    assert_eq!(result.rule.unwrap().index, 0);
    assert_eq!(result.state.policy.rules[0].0["name"], "selected");
    let requests = source.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(!Arc::ptr_eq(&requests[0].current, &requests[1].current));
    assert!(!h.bodies().iter().any(|body|matches!(body,RecordBody::Policy(policy) if policy.rules.iter().any(|rule|rule.0["name"]=="stale"))));
}

#[test]
fn closure_write_or_sync_failure_keeps_runtime_authority_unpublished() {
    for step in [0, 1] {
        let mut h = harness(vec![]);
        let source = Source::new(
            &h.fs,
            Ok(Stored::Stored),
            vec![Ok(ready(loaded(Some(RULE), None)))],
        );
        attach(&mut h, &source);
        let (_, answer) = pending_rule(&mut h.session, proposal());
        let before = h.session.live.clone();
        h.fs.plan(step, Fault::Fail);
        assert!(matches!(
            block_on(h.session.commit_grant(answer, &CancellationToken::new())),
            Err(SessionError::Write(_))
        ));
        assert_eq!(h.session.live.seq, before.seq);
        assert!(Arc::ptr_eq(&h.session.live.commands, &before.commands));
        assert_eq!(source.calls.load(Ordering::SeqCst), 1);
        assert!(!h.events.lock().unwrap().iter().any(|event| matches!(
            event.kind,
            EventKind::Permissions(PermissionEvent::Applied { .. })
        )));
        no_execution(&h);
    }
}

#[test]
fn cancellation_drains_an_accepted_grant_load_and_preserves_its_durable_closure() {
    let mut h = harness(vec![]);
    let source = Source::new(
        &h.fs,
        Ok(Stored::Stored),
        vec![Ok(ready(loaded(Some(RULE), None)))],
    );
    attach(&mut h, &source);
    let (_, answer) = pending_rule(&mut h.session, proposal());
    let (front, inbox) = mpsc::channel(8);
    h.session.inbox = Some(inbox);
    h.session.events = Box::new(move |event| {
        if matches!(event.kind, EventKind::Permissions(PermissionEvent::Loading)) {
            front.try_send(Command::Cancel).unwrap();
        }
    });
    let cancel = CancellationToken::new();
    let result = closed(block_on(h.session.commit_grant(answer, &cancel)).unwrap());
    assert!(cancel.is_cancelled());
    assert_eq!(source.requests.lock().unwrap().len(), 1);
    assert_eq!(result.rule.unwrap().policy, result.state.seq);
    assert!(!h.session.grant_pending());
    assert!(records(&h.fs.crash(0)).iter().any(|record|matches!(&record.body,RecordBody::Policy(policy) if policy.from_answer.is_some_and(|key|key.seq==answer))));
    no_execution(&h);
}

#[test]
fn externally_cancelled_source_question_expires_when_the_grant_is_held() {
    let mut h = harness(vec![]);
    let source = Source::new(
        &h.fs,
        Ok(Stored::Stored),
        vec![
            Ok(Attempt::Question(question())),
            Ok(ready(loaded(Some(RULE), None))),
        ],
    );
    attach(&mut h, &source);
    let (_, answer) = pending_rule(&mut h.session, proposal());
    let (_front, inbox) = mpsc::channel(8);
    h.session.inbox = Some(inbox);
    h.session.ending = Ending::Interactive;
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    let seen = Arc::new(Mutex::new(None));
    let emitted = Arc::clone(&seen);
    h.session.events = Box::new(move |event| {
        if let EventKind::Permissions(PermissionEvent::Question { id, .. }) = event.kind {
            *emitted.lock().unwrap() = Some(id);
            token.cancel();
        }
    });
    assert!(matches!(
        block_on(h.session.commit_grant(answer, &cancel)).unwrap(),
        Outcome::Held
    ));
    h.session
        .answer_permissions(seen.lock().unwrap().unwrap(), true)
        .unwrap();
    assert_eq!(
        source.requests.lock().unwrap().len(),
        1,
        "held comparison must expire"
    );
    assert!(h.session.grant_pending());
    no_execution(&h);
}
