use std::fs;

use super::*;

#[test]
fn nonchild_candidate_never_signalled() {
    let root = crate::fixture::Scratch::created("contain-false-child");
    let pid = getpid();
    let directory = root.join(pid.as_raw().to_string());
    fs::create_dir(&directory).unwrap();
    fs::write(
        directory.join("stat"),
        format!(
            "{} (misleading coordinates) S {} 0 0",
            pid.as_raw(),
            pid.as_raw()
        ),
    )
    .unwrap();
    let candidates = proc::children(&root, pid, Instant::now() + BUDGET, Instant::now).unwrap();
    assert_eq!(candidates, [pid]);
    let mut system = Fake::new();
    system.membership = Membership::Kernel;
    system.discoveries.push_back(Ok(candidates));
    assert_eq!(
        contain(&mut system),
        Err(ContainmentError::Membership(Errno::ECHILD))
    );
    assert_eq!(system.queries, [pid]);
    assert_eq!(system.killed, [] as [Pid; 0]);
    assert_eq!(system.scans, 2);
}

#[test]
fn membership_failure_stays_unknown() {
    for error in [Errno::ECHILD, Errno::ESRCH, Errno::EPERM] {
        let mut system = Fake::new();
        system.discoveries.push_back(Ok(vec![Pid::from_raw(7)]));
        system.membership = Membership::Scripted([Err(error)].into());
        assert_eq!(
            contain(&mut system),
            Err(ContainmentError::Membership(error))
        );
        assert_eq!(system.killed, [] as [Pid; 0]);
        assert_eq!(system.scans, 2);
    }
}

#[test]
fn membership_obeys_original_budget_and_order() {
    let pid = Pid::from_raw(7);
    let mut system = Fake::new();
    assert_eq!(contain(&mut system), Ok(()));
    assert_eq!(system.queries, [] as [Pid; 0]);
    let mut system = Fake::new();
    system.discoveries.push_back(Ok(vec![pid]));
    system.membership = Membership::Scripted([Err(Errno::EINTR), Ok(())].into());
    assert_eq!(contain(&mut system), Ok(()));
    assert_eq!(system.queries, [pid, pid]);
    assert_eq!(system.killed, [pid]);
    assert_eq!(
        system.events,
        [
            "wait",
            "discover",
            "membership",
            "membership",
            "signal",
            "wait",
            "discover"
        ]
    );
    let mut system = Fake::new();
    system.discoveries.push_back(Ok(vec![pid]));
    system.tick = Duration::from_millis(25);
    system.membership = Membership::Scripted(std::iter::repeat_n(Err(Errno::EINTR), 500).collect());
    assert_eq!(contain(&mut system), Err(ContainmentError::TimedOut));
    assert_eq!(system.killed, [] as [Pid; 0]);
    assert!(system.queries.len() > 1 && system.queries.len() < 500);
    let mut system = Fake::new();
    system.discoveries.push_back(Ok(vec![pid]));
    system.membership_time = BUDGET;
    assert_eq!(contain(&mut system), Err(ContainmentError::TimedOut));
    assert_eq!(system.queries, [pid]);
    assert_eq!(system.killed, [] as [Pid; 0]);
}
