use std::collections::VecDeque;

use super::*;

fn just_before(instant: Instant) -> Instant {
    instant.checked_sub(Duration::from_nanos(1)).unwrap()
}

#[derive(Default)]
struct Fake {
    waits: VecDeque<Result<bool, io::ErrorKind>>,
    signals: VecDeque<Result<(), io::ErrorKind>>,
    calls: Vec<&'static str>,
}

impl Process for Fake {
    fn try_wait(&mut self) -> io::Result<bool> {
        self.calls.push("wait");
        self.waits
            .pop_front()
            .unwrap_or(Ok(false))
            .map_err(Into::into)
    }

    fn kill(&mut self) -> io::Result<()> {
        self.calls.push("kill");
        self.signals
            .pop_front()
            .unwrap_or(Ok(()))
            .map_err(Into::into)
    }
}

#[test]
fn terminal_wait_does_not_release_or_restart_and_kill_has_its_own_window() {
    let start = Instant::now();
    let mut owner = Owner::new(Fake::default());
    assert_eq!(owner.poll(start).unwrap(), Poll::Pending);
    assert_eq!(owner.process.calls, [] as [&str; 0]);
    owner.terminal(start);
    let before = just_before(start + WINDOW);
    assert_eq!(owner.poll(before).unwrap(), Poll::Pending);
    owner.terminal(before);
    assert_eq!(owner.poll(start + WINDOW).unwrap(), Poll::Pending);
    assert_eq!(owner.process.calls, ["wait", "wait", "kill"]);
    let before = just_before(start + WINDOW * 2);
    owner.terminal(before);
    owner.lost();
    assert_eq!(owner.poll(before).unwrap(), Poll::Pending);
    assert_eq!(
        owner.poll(start + WINDOW * 2),
        Err(Unreaped::NoExitAfterKill)
    );
    assert_eq!(owner.process.calls, ["wait", "wait", "kill", "wait"]);
    assert_eq!(
        owner.poll(start + WINDOW * 3),
        Err(Unreaped::NoExitAfterKill)
    );
    assert_eq!(owner.process.calls.len(), 4);
}

#[test]
fn lost_channel_reaps_before_kill_and_repeated_cleanup_never_restarts() {
    let start = Instant::now();
    let mut owner = Owner::new(Fake::default());
    owner.lost();
    assert_eq!(owner.poll(start).unwrap(), Poll::Pending);
    assert_eq!(owner.process.calls, ["wait", "kill"]);
    owner.lost();
    assert_eq!(owner.poll(start + WINDOW), Err(Unreaped::NoExitAfterKill));
    assert_eq!(owner.process.calls, ["wait", "kill"]);
}

#[test]
fn wait_errors_retire_identity_before_any_further_signal_or_wait() {
    for lost in [false, true] {
        for kind in [
            io::ErrorKind::NotFound,
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::Other,
        ] {
            let start = Instant::now();
            let process = Fake {
                waits: [Err(kind)].into(),
                ..Fake::default()
            };
            let mut owner = Owner::new(process);
            if lost {
                owner.lost();
            } else {
                owner.terminal(start);
            }
            assert_eq!(owner.poll(start), Err(Unreaped::Wait(kind)));
            owner.lost();
            owner.terminal(start + WINDOW);
            assert_eq!(owner.poll(start + WINDOW * 3), Err(Unreaped::Wait(kind)));
            assert_eq!(owner.process.calls, ["wait"]);
        }
    }
}

#[test]
fn reaped_exit_is_sticky_and_no_signal_follows_it_on_any_route() {
    for lost in [false, true] {
        let start = Instant::now();
        let process = Fake {
            waits: [Ok(true)].into(),
            ..Fake::default()
        };
        let mut owner = Owner::new(process);
        if lost {
            owner.lost();
        } else {
            owner.terminal(start);
        }
        assert_eq!(owner.poll(start).unwrap(), Poll::Ready(()));
        owner.lost();
        owner.terminal(start + WINDOW);
        assert_eq!(owner.poll(start + WINDOW * 3).unwrap(), Poll::Ready(()));
        assert_eq!(owner.process.calls, ["wait"]);
    }
}

#[test]
fn interrupted_waits_and_kills_share_the_first_attempt_deadline() {
    let start = Instant::now();
    let process = Fake {
        waits: std::iter::repeat_n(Err(io::ErrorKind::Interrupted), 32).collect(),
        signals: std::iter::repeat_n(Err(io::ErrorKind::Interrupted), 32).collect(),
        calls: Vec::new(),
    };
    let mut owner = Owner::new(process);
    owner.terminal(start);
    for seconds in 0..20 {
        owner.terminal(start + Duration::from_secs(seconds));
        assert_eq!(
            owner.poll(start + Duration::from_secs(seconds)).unwrap(),
            Poll::Pending
        );
    }
    assert_eq!(
        owner
            .process
            .calls
            .iter()
            .filter(|call| **call == "kill")
            .count(),
        10
    );
    assert_eq!(
        owner.poll(start + WINDOW * 2),
        Err(Unreaped::NoExitAfterKill)
    );
    assert_eq!(owner.process.calls.len(), 30);
}

#[test]
fn kill_failure_still_waits_and_preserves_either_reap_or_bounded_failure() {
    for reaped in [false, true] {
        let start = Instant::now();
        let process = Fake {
            waits: [Ok(false), Ok(reaped)].into(),
            signals: [Err(io::ErrorKind::PermissionDenied)].into(),
            calls: Vec::new(),
        };
        let mut owner = Owner::new(process);
        owner.lost();
        assert_eq!(owner.poll(start).unwrap(), Poll::Pending);
        assert_eq!(
            owner.poll(just_before(start + WINDOW)).unwrap(),
            if reaped {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        );
        if reaped {
            assert_eq!(owner.poll(start + WINDOW).unwrap(), Poll::Ready(()));
        } else {
            assert_eq!(owner.poll(start + WINDOW), Err(Unreaped::NoExitAfterKill));
        }
        assert_eq!(owner.process.calls, ["wait", "kill", "wait"]);
    }
}

#[test]
fn successful_reap_after_kill_releases_and_lost_during_terminal_wait_kills_promptly() {
    let start = Instant::now();
    let process = Fake {
        waits: [Ok(false), Ok(false), Ok(true)].into(),
        ..Fake::default()
    };
    let mut owner = Owner::new(process);
    owner.terminal(start);
    assert_eq!(owner.poll(start).unwrap(), Poll::Pending);
    owner.lost();
    assert_eq!(
        owner.poll(start + Duration::from_secs(1)).unwrap(),
        Poll::Pending
    );
    assert_eq!(
        owner.poll(start + Duration::from_secs(2)).unwrap(),
        Poll::Ready(())
    );
    assert_eq!(owner.process.calls, ["wait", "wait", "kill", "wait"]);
}

#[test]
fn final_window_starts_before_the_first_actual_kill_attempt_even_after_delayed_poll() {
    let start = Instant::now();
    let mut owner = Owner::new(Fake::default());
    owner.lost();
    let attempt = start + WINDOW * 3;
    assert_eq!(owner.poll(attempt).unwrap(), Poll::Pending);
    assert_eq!(owner.process.calls, ["wait", "kill"]);
    assert_eq!(
        owner.poll(just_before(attempt + WINDOW)).unwrap(),
        Poll::Pending
    );
    assert_eq!(owner.poll(attempt + WINDOW), Err(Unreaped::NoExitAfterKill));
    assert_eq!(owner.process.calls, ["wait", "kill", "wait"]);
}
