use std::sync::atomic::Ordering;

use super::*;

#[test]
fn a_session_failure_is_returned_before_interrupt_handling() {
    let failure = SessionError::Write(std::io::Error::other("fixture").into());
    let error = run(Err(failure), true, &Output::default()).unwrap_err();
    assert!(matches!(error, ExecError::Session(SessionError::Write(_))));
}

#[test]
fn an_interrupt_comes_before_how_the_last_turn_ended() {
    let code = run(Ok(Some(TurnEnd::Completed)), true, &Output::default());
    assert_eq!(code.unwrap(), CANCELLED);
    let code = run(Ok(Some(TurnEnd::Cancelled)), false, &Output::default());
    assert_eq!(code.unwrap(), CANCELLED);
}

#[test]
fn a_finished_task_that_needed_an_approval_exits_with_its_own_code() {
    let output = Output::default();
    assert_eq!(
        run(Ok(Some(TurnEnd::Completed)), false, &output).unwrap(),
        0
    );
    output.refused.store(true, Ordering::SeqCst);
    assert_eq!(
        run(Ok(Some(TurnEnd::Completed)), false, &output).unwrap(),
        REFUSED
    );
    assert_eq!(
        run(Ok(Some(TurnEnd::Error)), false, &output).unwrap(),
        ERROR
    );
}
