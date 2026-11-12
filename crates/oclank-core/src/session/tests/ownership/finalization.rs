use super::*;
use crate::session::admit::Ran;
use crate::session::step::Next;
use crate::session::turn::Stop;

fn started(h: &mut Harness) -> Seq {
    let input = h.session.submit("first".into(), InputSource::Tui).unwrap();
    h.session.start_turn(1, vec![input]).unwrap();
    operation(&mut h.session, None)
}

#[test]
fn ownership_stop_survives_ack_and_late_cancel() {
    for cancelled in [false, true] {
        let mut h = harness(Vec::new());
        let op = started(&mut h);
        assert_eq!(
            h.session
                .finish_process(outcome(op, Ownership::Unknown))
                .unwrap(),
            Ran::Ownership
        );
        h.session.acknowledge(op).unwrap();
        let cancel = CancellationToken::new();
        if cancelled {
            cancel.cancel();
        }
        let finished =
            block_on(
                h.session
                    .finish_turn(1, Totals::default(), Stop::Ownership, &cancel),
            )
            .unwrap();
        assert_eq!(
            finished.reason,
            if cancelled {
                TurnEnd::Cancelled
            } else {
                TurnEnd::Error
            }
        );
        assert_eq!(reconciled(&h.records()), 1);
        assert_eq!(h.bodies().iter().filter(|body| matches!(body, RecordBody::Error(error) if error.class == "ownership" && error.op == Some(op))).count(), 1);
    }
    let mut h = harness(Vec::new());
    started(&mut h);
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert_eq!(
        block_on(h.session.finish_turn(
            1,
            Totals::default(),
            Stop::Finished(TurnEnd::Error),
            &cancel
        ))
        .unwrap()
        .reason,
        TurnEnd::Error
    );
}

#[test]
fn known_ownership_does_not_stop_or_record_an_ownership_error() {
    let mut h = harness(Vec::new());
    let op = started(&mut h);
    assert_eq!(
        h.session
            .finish_process(outcome(op, Ownership::Known))
            .unwrap(),
        Ran::Finished
    );
    assert!(
        !h.bodies()
            .iter()
            .any(|body| matches!(body, RecordBody::Error(error) if error.class == "ownership"))
    );
}

#[test]
fn outcome_error_and_finalization_failures_stop_at_the_damaged_writer() {
    for step in [0, 1, 2, 3] {
        let mut h = harness(Vec::new());
        let op = started(&mut h);
        h.fs.plan(step, Fault::Fail);
        assert!(matches!(
            h.session.finish_process(outcome(op, Ownership::Unknown)),
            Err(SessionError::Write(_))
        ));
        let before = h.fs.snapshot();
        assert!(matches!(
            h.session.acknowledge(op),
            Err(SessionError::Write(_))
        ));
        assert_eq!(h.fs.snapshot(), before);
    }
    for step in [0, 1, 2] {
        let mut h = harness(Vec::new());
        let op = started(&mut h);
        h.session
            .finish_process(outcome(op, Ownership::Unknown))
            .unwrap();
        h.fs.plan(step, Fault::Fail);
        assert!(matches!(
            block_on(h.session.finish_turn(
                1,
                Totals::default(),
                Stop::Ownership,
                &CancellationToken::new()
            )),
            Err(SessionError::Write(_))
        ));
        assert!(
            !h.session
                .records
                .iter()
                .any(|record| matches!(record.body, RecordBody::TurnFinished(_)))
        );
    }
}

#[test]
fn process_ownership_result_reaches_turn_completion_after_acknowledgement() {
    for cancelled in [false, true] {
        let mut h = harness(Vec::new());
        let op = started(&mut h);
        let ran = h
            .session
            .finish_process(outcome(op, Ownership::Unknown))
            .unwrap();
        h.session.acknowledge(op).unwrap();
        let cancel = CancellationToken::new();
        if cancelled {
            cancel.cancel();
        }
        let Next::End(reason) = h
            .session
            .after_calls(Next::Continue, ran, cancel.is_cancelled())
        else {
            panic!("ownership must end the model output")
        };
        assert!(matches!(reason, Stop::Ownership));
        let finished =
            block_on(h.session.finish_turn(1, Totals::default(), reason, &cancel)).unwrap();
        assert_eq!(
            finished.reason,
            if cancelled {
                TurnEnd::Cancelled
            } else {
                TurnEnd::Error
            }
        );
    }
}
