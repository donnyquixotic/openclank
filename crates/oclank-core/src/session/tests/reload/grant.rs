use super::*;
use crate::record::SessionSeq;
use crate::session::tests::grant::pending;
use crate::session::{step::Next, turn::Stop};

#[test]
fn failed_grant_keeps_exclusion_removal_active_even_after_a_later_closure() {
    let fs = SimFs::new();
    let mut held = policy();
    held.secret_exclusions = Some(excluded(&["held/**"]));
    let asked = comparison(&held, &[], Activity::Active);
    let mut target = policy();
    target.secret_exclusions = Some(excluded(&[]));
    let source = Script::new(vec![
        Ok(Attempt::Question(asked.clone())),
        Ok(deferred::active_ready(&asked, held.clone())),
        Ok(ready(target, PermissionMode::Ask)),
    ]);
    let mut session = with_sources(&fs, source.clone());
    session.publish_policy(held.clone()).unwrap();
    let (_, answer) = pending(&mut session);
    let (_sender, commands) = mpsc::channel(4);
    session.inbox = Some(commands);
    deferred::answer(&mut session, 1);
    let ran = session.fail_grant(answer, "failed").unwrap();
    let Next::End(reason) = session.after_calls(Next::Continue, ran, false) else {
        panic!("failed grant must stop")
    };
    assert!(matches!(reason, Stop::Finished(TurnEnd::Error)));
    block_on(session.finish_turn(1, Totals::default(), reason, &CancellationToken::new())).unwrap();
    assert_eq!(*session.live.policy, held);
    assert_eq!(source.requests.lock().unwrap().len(), 2);
    let mut closure = held.clone();
    closure.source = ConfigSource::AlwaysAnswer;
    closure.from_answer = Some(SessionSeq {
        session: session.writer.session(),
        seq: answer,
    });
    session.publish_policy(closure).unwrap();
    block_on(session.source_boundary(false, &CancellationToken::new())).unwrap();
    assert_eq!(
        session.live.policy.secret_exclusions,
        held.secret_exclusions
    );
    assert_eq!(source.requests.lock().unwrap().len(), 2);
}
