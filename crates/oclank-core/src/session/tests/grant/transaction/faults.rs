//! Faults and cancellation preserve the answer's recovery ownership and never release a command.

use super::*;

#[test]
fn store_or_load_failure_holds_the_process_and_cannot_retry_live() {
    for store_fails in [true, false] {
        let mut h = harness(vec![]);
        let store = if store_fails {
            Err(SourceError::Load("store failed".into()))
        } else {
            Ok(Stored::Stored)
        };
        let loads = if store_fails {
            vec![]
        } else {
            vec![Err(SourceError::Load("load failed".into()))]
        };
        let source = Source::new(&h.fs, store, loads);
        attach(&mut h, &source);
        let (_, answer) = pending_rule(&mut h.session, proposal());
        assert!(matches!(
            block_on(h.session.commit_grant(answer, &CancellationToken::new())).unwrap(),
            Outcome::Held
        ));
        assert_eq!(h.session.failed_grant, Some(answer));
        assert!(h.session.grant_pending());
        assert!(
            h.bodies()
                .iter()
                .any(|body| matches!(body,RecordBody::Error(error) if error.class=="grant"))
        );
        assert!(
            !h.bodies().iter().any(
                |body| matches!(body,RecordBody::Policy(policy) if policy.from_answer.is_some())
            )
        );
        no_execution(&h);
        assert!(matches!(
            block_on(h.session.commit_grant(answer, &CancellationToken::new())),
            Err(SessionError::GrantPending)
        ));
        assert_eq!(source.calls.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn cancel_and_reload_during_store_cannot_discard_its_origin_or_answer() {
    let mut h = harness(vec![]);
    let source = Source::new(
        &h.fs,
        Ok(Stored::Stored),
        vec![Ok(ready(loaded(Some(RULE), None)))],
    );
    attach(&mut h, &source);
    let (_, answer) = pending_rule(&mut h.session, proposal());
    let (sender, inbox) = mpsc::channel(8);
    sender.try_send(Command::ReloadPermissions).unwrap();
    sender
        .try_send(Command::Submit(Submission {
            text: "queued".into(),
            attachments: vec![],
            images: vec![],
            source: InputSource::Tui,
        }))
        .unwrap();
    sender.try_send(Command::Cancel).unwrap();
    h.session.inbox = Some(inbox);
    let cancel = CancellationToken::new();
    let result = closed(block_on(h.session.commit_grant(answer, &cancel)).unwrap());
    assert!(cancel.is_cancelled());
    assert_eq!(result.answer, answer);
    assert_eq!(source.trace.lock().unwrap().as_slice(), ["store", "load"]);
    assert_eq!(h.session.fold().unwrap().queued_inputs.len(), 1);
    assert!(
        h.bodies()
            .iter()
            .any(|body| matches!(body,RecordBody::Error(error) if error.class=="unsupported" && error.message.contains("always rule transaction")))
    );
    no_execution(&h);
}

#[test]
fn quitting_waits_for_store_then_holds_without_starting_a_load() {
    let mut h = harness(vec![]);
    let source = Source::new(&h.fs, Ok(Stored::Stored), vec![]);
    attach(&mut h, &source);
    let (_, answer) = pending_rule(&mut h.session, proposal());
    let (sender, inbox) = mpsc::channel(4);
    sender.try_send(Command::Quit).unwrap();
    h.session.inbox = Some(inbox);
    assert!(matches!(
        block_on(h.session.commit_grant(answer, &CancellationToken::new())).unwrap(),
        Outcome::Held
    ));
    assert!(h.session.quitting);
    assert_eq!(source.trace.lock().unwrap().as_slice(), ["store"]);
    assert!(h.session.grant_pending());
    no_execution(&h);
}

#[test]
fn missing_answers_and_missing_store_sources_have_distinct_safe_results() {
    let mut h = harness(vec![]);
    assert!(matches!(
        block_on(h.session.commit_grant(Seq(0), &CancellationToken::new())),
        Err(SessionError::GrantAnswer(Seq(0)))
    ));
    let (_, answer) = pending_rule(&mut h.session, proposal());
    assert!(matches!(
        block_on(h.session.commit_grant(answer, &CancellationToken::new())).unwrap(),
        Outcome::Held
    ));
    no_execution(&h);
}
