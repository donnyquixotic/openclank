use super::*;
use crate::record::ShutdownReason;
use crate::session::turn::Stop;
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::task::Poll;

fn pending(h: &mut Harness, cancel: &CancellationToken) -> Seq {
    let input = h.session.submit("first".into(), InputSource::Tui).unwrap();
    h.session.start_turn(1, vec![input]).unwrap();
    let op = operation(&mut h.session, None);
    h.session
        .finish_process(outcome(op, Ownership::Unknown))
        .unwrap();
    block_on(
        h.session
            .finish_turn(1, Totals::default(), Stop::Ownership, cancel),
    )
    .unwrap();
    h.session.submit("queued".into(), InputSource::Tui).unwrap()
}

#[test]
fn exec_needs_reopen_does_not_wait_for_commands() {
    for cancelled in [false, true] {
        let mut h = harness(Vec::new());
        let quit = CancellationToken::new();
        if cancelled {
            quit.cancel();
        }
        let queued = pending(&mut h, &quit);
        if cancelled {
            handle(&mut h.session, Command::Quit).unwrap();
        }
        let id = h.session.writer.session();
        let (_sender, commands) = mpsc::channel(4);
        let mut run = pin!(h.session.run(commands, Ending::Exec, quit));
        let completion = block_on(poll_fn(|cx| {
            let Poll::Ready(result) = run.as_mut().poll(cx) else {
                panic!("needs-reopen waited for a command")
            };
            Poll::Ready(result)
        }))
        .unwrap();
        assert_eq!(completion, RunCompletion::NeedsReopen(id));
        assert_eq!(h.provider.requests.lock().unwrap().len(), 0);
        let records: Vec<Record> = lines_of(&h.fs.crash(0))
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(matches!(
            records.last().unwrap().body,
            RecordBody::Shutdown(crate::record::Shutdown {
                reason: ShutdownReason::ExecDone
            })
        ));
        assert!(!records.iter().any(|record| matches!(&record.body, RecordBody::TurnStarted(turn) if turn.inputs.contains(&queued))));
    }
}

#[test]
fn needs_reopen_shutdown_write_or_sync_failure_is_a_writer_error() {
    for step in [0, 1, 2] {
        let mut h = harness(Vec::new());
        pending(&mut h, &CancellationToken::new());
        let events = Arc::clone(&h.events);
        let (_sender, commands) = mpsc::channel(4);
        h.fs.plan(step, Fault::Fail);
        assert!(matches!(
            block_on(
                h.session
                    .run(commands, Ending::Exec, CancellationToken::new())
            ),
            Err(SessionError::Write(_))
        ));
        assert!(!events.lock().unwrap().iter().any(|event| matches!(&event.kind, EventKind::Record(appended) if matches!(appended.record.body, RecordBody::Shutdown(_)))));
    }
}
