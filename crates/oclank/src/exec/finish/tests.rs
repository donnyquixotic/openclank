use super::*;

#[test]
fn a_session_failure_is_returned_before_the_signal_that_stopped_the_run() {
    let failure = SessionError::Write(std::io::Error::other("fixture").into());
    let error = run(Err(failure), Some(CANCELLED), &Output::default()).unwrap_err();
    assert!(matches!(error, ExecError::Session(SessionError::Write(_))));
}

#[test]
fn the_signal_that_stopped_the_run_comes_before_how_the_last_turn_ended() {
    let code = run(
        Ok(Some(TurnEnd::Completed)),
        Some(CANCELLED),
        &Output::default(),
    );
    assert_eq!(code.unwrap(), CANCELLED);
    let code = run(Ok(Some(TurnEnd::Cancelled)), Some(143), &Output::default());
    assert_eq!(code.unwrap(), 143);
    let code = run(Ok(Some(TurnEnd::Cancelled)), None, &Output::default());
    assert_eq!(code.unwrap(), CANCELLED);
}

#[test]
fn a_completed_turn_exits_0_and_one_that_failed_or_stopped_short_1() {
    let output = Output::default();
    assert_eq!(run(Ok(Some(TurnEnd::Completed)), None, &output).unwrap(), 0);
    for end in [TurnEnd::Error, TurnEnd::Interrupted] {
        assert_eq!(run(Ok(Some(end)), None, &output).unwrap(), ERROR);
    }
}
