use std::cell::Cell;
use std::collections::VecDeque;

use super::*;

mod discovery;
mod membership;
mod native;

enum Membership {
    Scripted(VecDeque<Result<(), Errno>>),
    Kernel,
}

struct Fake {
    now: Cell<Instant>,
    tick: Duration,
    scan_time: Duration,
    waits: VecDeque<Result<Wait, Errno>>,
    discoveries: VecDeque<Result<Vec<Pid>, ContainmentError>>,
    kill_error: Option<Errno>,
    membership: Membership,
    membership_time: Duration,
    queries: Vec<Pid>,
    events: Vec<&'static str>,
    killed: Vec<Pid>,
    wait_calls: usize,
    scans: usize,
}

impl Fake {
    fn new() -> Self {
        Self {
            now: Cell::new(Instant::now()),
            tick: Duration::ZERO,
            scan_time: Duration::ZERO,
            waits: VecDeque::new(),
            discoveries: VecDeque::new(),
            kill_error: None,
            membership: Membership::Scripted(VecDeque::new()),
            membership_time: Duration::ZERO,
            queries: Vec::new(),
            events: Vec::new(),
            killed: Vec::new(),
            wait_calls: 0,
            scans: 0,
        }
    }
}

impl System for Fake {
    fn now(&self) -> Instant {
        let now = self.now.get();
        self.now.set(now + self.tick);
        now
    }

    fn wait(&mut self) -> Result<Wait, Errno> {
        self.wait_calls += 1;
        self.events.push("wait");
        self.waits.pop_front().unwrap_or(Ok(Wait::Empty))
    }

    fn children(&mut self, _: Instant) -> Result<Vec<Pid>, ContainmentError> {
        self.scans += 1;
        self.events.push("discover");
        self.now.set(self.now.get() + self.scan_time);
        self.discoveries.pop_front().unwrap_or(Ok(Vec::new()))
    }

    fn member(&mut self, pid: Pid) -> Result<(), Errno> {
        self.queries.push(pid);
        self.events.push("membership");
        self.now.set(self.now.get() + self.membership_time);
        match &mut self.membership {
            Membership::Scripted(results) => results.pop_front().unwrap_or(Ok(())),
            Membership::Kernel => membership(pid),
        }
    }

    fn kill(&mut self, pid: Pid) -> Result<(), Errno> {
        self.killed.push(pid);
        self.events.push("signal");
        self.kill_error.map_or(Ok(()), Err)
    }
}

#[test]
fn discovery_failure_followed_by_both_empty_proofs_stays_unknown() {
    for error in [
        ContainmentError::Proc(io::ErrorKind::PermissionDenied),
        ContainmentError::InvalidStat,
    ] {
        let mut system = Fake::new();
        system.discoveries.push_back(Err(error));
        assert_eq!(contain(&mut system), Err(error));
        assert_eq!(system.scans, 2);
        assert_eq!(system.wait_calls, 2);
    }
}

#[test]
fn kill_failure_followed_by_both_empty_proofs_stays_unknown_except_esrch() {
    for (error, expected) in [
        (Errno::EPERM, Err(ContainmentError::Kill(Errno::EPERM))),
        (Errno::ESRCH, Ok(())),
    ] {
        let mut system = Fake::new();
        system.discoveries.push_back(Ok(vec![Pid::from_raw(7)]));
        system.kill_error = Some(error);
        assert_eq!(contain(&mut system), expected);
        assert_eq!(system.killed, [Pid::from_raw(7)]);
        assert_eq!(system.scans, 2);
    }
}

#[test]
fn unexpected_wait_error_never_becomes_an_empty_proof() {
    let mut system = Fake::new();
    system.waits.push_back(Err(Errno::EIO));
    assert_eq!(
        contain(&mut system),
        Err(ContainmentError::Wait(Errno::EIO))
    );
    assert_eq!(system.wait_calls, 2);
    assert_eq!(system.scans, 2);
}

#[test]
fn an_empty_scan_with_a_running_child_requires_another_wait_and_scan() {
    let mut system = Fake::new();
    system.waits.push_back(Ok(Wait::Running));
    assert_eq!(contain(&mut system), Ok(()));
    assert_eq!(system.wait_calls, 2);
    assert_eq!(system.scans, 2);
}

#[test]
fn interrupted_waits_and_child_events_are_drained_before_discovery() {
    let mut system = Fake::new();
    system.waits.extend([
        Err(Errno::EINTR),
        Ok(Wait::Changed),
        Err(Errno::EINTR),
        Ok(Wait::Empty),
    ]);
    assert_eq!(contain(&mut system), Ok(()));
    assert_eq!(system.wait_calls, 4);
    assert_eq!(system.scans, 1);
}

#[test]
fn repeated_interruptions_or_child_events_exhaust_the_original_reap_budget() {
    for event in [Err(Errno::EINTR), Ok(Wait::Changed)] {
        let mut system = Fake::new();
        system.tick = Duration::from_millis(25);
        system.waits.extend(std::iter::repeat_n(event, 500));
        assert_eq!(contain(&mut system), Err(ContainmentError::TimedOut));
        assert!(system.wait_calls > 1 && system.wait_calls < 500);
        assert_eq!(system.scans, 0);
    }
}

#[test]
fn a_long_scan_cannot_return_success_after_the_deadline() {
    let mut system = Fake::new();
    system.scan_time = BUDGET;
    assert_eq!(contain(&mut system), Err(ContainmentError::TimedOut));
    assert_eq!(system.scans, 1);
}

#[test]
fn multiple_scans_share_one_budget() {
    let mut system = Fake::new();
    system.scan_time = Duration::from_millis(1200);
    system.waits.push_back(Ok(Wait::Running));
    assert_eq!(contain(&mut system), Err(ContainmentError::TimedOut));
    assert_eq!(system.scans, 2);
}

#[test]
fn signal_targets_reject_zero_and_negative_pids() {
    for raw in [0, -1, -7] {
        assert_eq!(signal_target(Pid::from_raw(raw)), Err(Errno::EINVAL));
    }
}

#[test]
fn native_wait_results_keep_running_echild_and_errors_distinct() {
    assert_eq!(wait_state(Ok(WaitStatus::StillAlive)), Ok(Wait::Running));
    assert_eq!(wait_state(Err(Errno::ECHILD)), Ok(Wait::Empty));
    assert_eq!(wait_state(Err(Errno::EIO)), Err(Errno::EIO));
    assert_eq!(wait_state(Err(Errno::EINTR)), Err(Errno::EINTR));
    assert_eq!(
        wait_state(Ok(WaitStatus::Exited(Pid::from_raw(7), 0))),
        Ok(Wait::Changed)
    );
}

#[test]
fn a_long_scan_does_not_signal_children_after_the_deadline() {
    let mut system = Fake::new();
    system.scan_time = BUDGET;
    system.discoveries.push_back(Ok(vec![Pid::from_raw(7)]));
    assert_eq!(contain(&mut system), Err(ContainmentError::TimedOut));
    assert_eq!(system.killed, [] as [Pid; 0]);
}
