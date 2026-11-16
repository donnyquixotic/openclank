use super::*;
use oclank_core::record::WriteError;

#[test]
fn a_session_failure_is_returned_before_interrupt_handling() {
    let error = run(
        Err(SessionError::Write(WriteError::Damaged(
            "fixture writer".into(),
        ))),
        true,
        None,
        &Output::default(),
    )
    .unwrap_err();
    assert!(matches!(error, ExecError::Session(SessionError::Write(_))));
}

#[test]
fn an_interrupt_comes_before_how_the_last_turn_ended() {
    let code = run(Ok(Some(TurnEnd::Completed)), true, None, &Output::default());
    assert_eq!(code.unwrap(), CANCELLED);
    let code = run(Ok(Some(TurnEnd::Budget)), false, None, &Output::default());
    assert_eq!(code.unwrap(), BUDGET);
}
