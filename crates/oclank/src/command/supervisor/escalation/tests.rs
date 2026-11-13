use super::*;

fn at(base: Instant, millis: u64) -> Instant {
    base + Duration::from_millis(millis)
}

#[test]
fn idle_has_no_deadline_or_signal_attempt() {
    let base = Instant::now();
    let mut state = Escalation::default();
    assert_eq!(state.deadline(), None);
    assert_eq!(state.poll(base), Ok(None));
    state.sent();
    assert_eq!(state.poll(at(base, 300_000)), Ok(None));
    assert_eq!(state.deadline(), None);
}

#[test]
fn repeated_stops_keep_the_first_grace_and_never_enable_an_early_kill() {
    let base = Instant::now();
    let mut state = Escalation::default();
    assert_eq!(state.stop(base), Ok(true));
    assert_eq!(state.stop(at(base, 1_000)), Ok(false));
    assert_eq!(state.deadline(), Some(at(base, 5_000)));
    assert_eq!(state.poll(base), Ok(Some(Signal::TERM)));
    state.sent();
    assert_eq!(state.stop(at(base, 4_999)), Ok(false));
    assert_eq!(state.poll(at(base, 4_999)), Ok(None));
    assert_eq!(state.deadline(), Some(at(base, 5_000)));
    assert_eq!(state.poll(at(base, 5_000)), Ok(Some(Signal::KILL)));
    assert_eq!(state.deadline(), Some(at(base, 7_000)));
}

#[test]
fn term_interruptions_and_eventual_delivery_do_not_restart_the_grace() {
    let base = Instant::now();
    let mut state = Escalation::default();
    state.stop(base).unwrap();
    assert_eq!(state.poll(base), Ok(Some(Signal::TERM)));
    assert_eq!(state.poll(at(base, 1_000)), Ok(Some(Signal::TERM)));
    assert_eq!(state.poll(at(base, 4_999)), Ok(Some(Signal::TERM)));
    assert_eq!(state.deadline(), Some(at(base, 5_000)));
    state.sent();
    assert_eq!(state.deadline(), Some(at(base, 5_000)));
    assert_eq!(state.poll(at(base, 5_000)), Ok(Some(Signal::KILL)));
}

#[test]
fn undelivered_term_still_yields_to_kill_at_the_original_grace() {
    let base = Instant::now();
    let mut state = Escalation::default();
    state.stop(base).unwrap();
    assert_eq!(state.poll(at(base, 5_000)), Ok(Some(Signal::KILL)));
    assert_eq!(state.deadline(), Some(at(base, 7_000)));
}

#[test]
fn kill_interruptions_have_a_bound_before_any_successful_native_attempt() {
    let base = Instant::now();
    let mut state = Escalation::default();
    state.stop(base).unwrap();
    assert_eq!(state.poll(at(base, 5_000)), Ok(Some(Signal::KILL)));
    assert_eq!(state.deadline(), Some(at(base, 7_000)));
    assert_eq!(state.poll(at(base, 6_000)), Ok(Some(Signal::KILL)));
    assert_eq!(state.poll(at(base, 6_999)), Ok(Some(Signal::KILL)));
    assert_eq!(state.deadline(), Some(at(base, 7_000)));
    assert_eq!(state.poll(at(base, 7_000)), Err(EscalationError::Expired));
    assert_eq!(state.poll(at(base, 8_000)), Err(EscalationError::Expired));
}

#[test]
fn successful_kill_retry_and_cleanup_entry_preserve_the_first_reap_window() {
    let base = Instant::now();
    let mut state = Escalation::default();
    state.stop(base).unwrap();
    assert_eq!(state.poll(at(base, 5_000)), Ok(Some(Signal::KILL)));
    assert_eq!(state.stop(at(base, 6_000)), Ok(false));
    assert_eq!(state.poll(at(base, 6_000)), Ok(Some(Signal::KILL)));
    state.sent();
    assert_eq!(state.deadline(), Some(at(base, 7_000)));
    assert_eq!(state.poll(at(base, 6_999)), Ok(None));
    assert_eq!(state.stop(at(base, 6_999)), Ok(false));
    state.sent();
    assert_eq!(state.deadline(), Some(at(base, 7_000)));
    assert_eq!(state.poll(at(base, 7_000)), Err(EscalationError::Expired));
}

#[test]
fn a_late_first_kill_attempt_fixes_one_window_before_delivery_or_retries() {
    let base = Instant::now();
    let mut state = Escalation::default();
    state.stop(base).unwrap();
    assert_eq!(state.poll(at(base, 5_500)), Ok(Some(Signal::KILL)));
    assert_eq!(state.deadline(), Some(at(base, 7_500)));
    assert_eq!(state.poll(at(base, 6_000)), Ok(Some(Signal::KILL)));
    state.sent();
    assert_eq!(state.deadline(), Some(at(base, 7_500)));
    assert_eq!(state.poll(at(base, 7_500)), Err(EscalationError::Expired));
}
