use super::*;
use crate::record::{Ownership, Record};
use crate::session::tests::ownership::{operation, outcome};
use crate::session::turn::Stop;
use std::future::{Future, poll_fn};
use std::pin::pin;

fn drive(mut session: Session, acknowledge: Option<Seq>, queued: bool) {
    let (sender, commands) = mpsc::channel(8);
    if let Some(op) = acknowledge {
        sender.try_send(Command::Acknowledge { op }).unwrap();
    }
    session.events = Box::new(move |event| {
        if let EventKind::Record(appended) = event.kind {
            let done = match &appended.record.body {
                RecordBody::Policy(policy) => {
                    !queued && policy.secret_exclusions == Some(excluded(&[]))
                }
                RecordBody::TurnFinished(finished) => queued && finished.turn == 2,
                _ => false,
            };
            if done {
                sender.try_send(Command::Quit).unwrap();
            }
        }
    });
    let quit = CancellationToken::new();
    let mut run = pin!(session.run(commands, Ending::Interactive, quit.clone()));
    let mut polls = 0;
    block_on(poll_fn(|cx| {
        polls += 1;
        if polls == 100 {
            quit.cancel();
        }
        let result = run.as_mut().poll(cx);
        if result.is_pending() {
            cx.waker().wake_by_ref();
        }
        result
    }))
    .unwrap();
    assert!(
        polls < 100,
        "idle acknowledgement must complete its boundary"
    );
}

#[test]
fn ownership_blocks_exclusion_removal_until_idle() {
    for before_finish in [false, true] {
        for queued in [false, true] {
            let fs = SimFs::new();
            let mut held = policy();
            held.secret_exclusions = Some(excluded(&["held/**"]));
            let asked = comparison(&held, &[], Activity::Active);
            let mut target = policy();
            target.source = ConfigSource::RulesFile;
            target.secret_exclusions = Some(excluded(&[]));
            let source = Script::new(vec![
                Ok(Attempt::Question(asked.clone())),
                Ok(deferred::active_ready(&asked, held.clone())),
                Ok(ready(target.clone(), PermissionMode::Ask)),
            ]);
            let mut session = with_sources(&fs, source.clone());
            session.active.provider = Arc::new(FakeProvider::new(vec![reply("after ownership")]));
            session.publish_policy(held.clone()).unwrap();
            let input = session.submit("first".into(), InputSource::Tui).unwrap();
            session.start_turn(1, vec![input]).unwrap();
            let first = operation(&mut session, None);
            session
                .finish_process(outcome(first, Ownership::Unknown))
                .unwrap();
            let second = operation(&mut session, None);
            session
                .finish_process(outcome(second, Ownership::Unknown))
                .unwrap();
            let (_sender, commands) = mpsc::channel(4);
            session.inbox = Some(commands);
            deferred::answer(&mut session, 1);
            if queued {
                session
                    .handle(
                        inbox::Inbound::Command(Command::Submit(submission("queued"))),
                        Some(&CancellationToken::new()),
                    )
                    .unwrap();
            }
            session.acknowledge(first).unwrap();
            if before_finish {
                session.acknowledge(second).unwrap();
            }
            block_on(session.source_boundary(false, &CancellationToken::new())).unwrap();
            assert_eq!(*session.live.policy, held);
            assert_eq!(source.requests.lock().unwrap().len(), 2);
            block_on(session.finish_turn(
                1,
                Totals::default(),
                Stop::Ownership,
                &CancellationToken::new(),
            ))
            .unwrap();
            if !before_finish {
                assert_eq!(*session.live.policy, held);
                assert_eq!(source.requests.lock().unwrap().len(), 2);
            }
            if queued || !before_finish {
                drive(session, (!before_finish).then_some(second), queued);
            }
            let records: Vec<Record> = lines_of(&fs)
                .iter()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            let published = records.iter().find(|record| matches!(&record.body, RecordBody::Policy(policy) if policy.secret_exclusions == Some(excluded(&[])))).unwrap();
            let requests = source.requests.lock().unwrap();
            assert_eq!(requests.len(), 3);
            assert_eq!(requests[2].activity, Activity::SafeBoundary);
            assert_eq!(requests[2].deferred, asked.deferred());
            if queued {
                let started = records.iter().find(|record| matches!(&record.body, RecordBody::TurnStarted(turn) if turn.turn == 2)).unwrap();
                assert!(published.seq < started.seq);
            }
        }
    }
}
