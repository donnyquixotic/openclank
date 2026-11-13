use std::collections::VecDeque;
use std::os::unix::process::ExitStatusExt as _;
use std::time::Duration;

use super::*;

mod native;

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Member,
    Signal(Signal),
    Wait,
}

#[derive(Default)]
struct Fake {
    members: VecDeque<Result<(), Errno>>,
    signals: VecDeque<rustix::io::Result<()>>,
    waits: VecDeque<io::Result<Option<ExitStatus>>>,
    events: Vec<Event>,
}

impl System for Fake {
    fn member(&mut self) -> Result<(), Errno> {
        self.events.push(Event::Member);
        self.members.pop_front().unwrap_or(Ok(()))
    }

    fn signal(&mut self, signal: Signal) -> rustix::io::Result<()> {
        self.events.push(Event::Signal(signal));
        self.signals.pop_front().unwrap_or(Ok(()))
    }

    fn wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.events.push(Event::Wait);
        self.waits.pop_front().unwrap_or(Ok(None))
    }
}

#[test]
fn reap_retires_signalling_and_containment_waits_for_the_consumed_exit() {
    let mut owner = Owner::with_system(Fake {
        waits: [Ok(Some(ExitStatus::from_raw(23 << 8)))].into(),
        ..Fake::default()
    });
    let mut calls = 0;
    assert_eq!(
        owner.contain(&mut || {
            calls += 1;
            Ok(())
        }),
        None
    );
    assert_eq!(calls, 0);
    let started = Instant::now();
    owner.stop(started).unwrap();
    owner.poll_wait().unwrap();
    assert_eq!(owner.status().unwrap().code(), Some(23));
    assert!(!owner.stop(Instant::now()).unwrap());
    owner
        .advance_stop(started + Duration::from_secs(20))
        .unwrap();
    owner.poll_wait().unwrap();
    assert_eq!(
        owner.contain(&mut || {
            calls += 1;
            Ok(())
        }),
        Some(Ok(()))
    );
    assert_eq!(
        owner.contain(&mut || {
            calls += 1;
            Err(ContainmentError::InvalidStat)
        }),
        Some(Ok(()))
    );
    assert_eq!(calls, 1);
    assert_eq!(owner.system.events, [Event::Wait]);
}

#[test]
fn membership_refusal_never_reaches_a_group_signal() {
    let mut owner = Owner::with_system(Fake {
        members: [Err(Errno::EPERM)].into(),
        ..Fake::default()
    });
    let now = Instant::now();
    owner.stop(now).unwrap();
    assert!(matches!(
        owner.advance_stop(now),
        Err(Cause::Io(Stage::Signal, io::ErrorKind::PermissionDenied))
    ));
    assert_eq!(owner.system.events, [Event::Member]);
}

#[test]
fn interrupted_membership_signals_and_waits_keep_the_pre_attempt_reap_bound() {
    let base = Instant::now();
    let mut owner = Owner::with_system(Fake {
        members: [Err(Errno::EINTR), Ok(()), Ok(())].into(),
        signals: [Err(rustix::io::Errno::INTR), Err(rustix::io::Errno::INTR)].into(),
        waits: [Err(io::ErrorKind::Interrupted.into())].into(),
        ..Fake::default()
    });
    owner.stop(base).unwrap();
    owner.advance_stop(base + Duration::from_secs(5)).unwrap();
    owner.poll_wait().unwrap();
    assert!(owner.status().is_none());
    assert_eq!(owner.deadline(), Some(base + Duration::from_secs(7)));
    owner.advance_stop(base + Duration::from_secs(6)).unwrap();
    owner
        .advance_stop(base + Duration::from_millis(6_999))
        .unwrap();
    assert_eq!(owner.deadline(), Some(base + Duration::from_secs(7)));
    assert!(matches!(
        owner.advance_stop(base + Duration::from_secs(7)),
        Err(Cause::Io(Stage::Wait, io::ErrorKind::TimedOut))
    ));
    assert_eq!(
        owner.system.events,
        [
            Event::Member,
            Event::Wait,
            Event::Member,
            Event::Signal(Signal::KILL),
            Event::Member,
            Event::Signal(Signal::KILL)
        ]
    );
}

#[test]
fn echild_permanently_retires_both_membership_and_wait_identities() {
    for member in [true, false] {
        let mut owner = Owner::with_system(Fake {
            members: if member {
                [Err(Errno::ECHILD), Ok(())].into()
            } else {
                VecDeque::new()
            },
            waits: [
                Err(io::Error::from_raw_os_error(libc::ECHILD)),
                Ok(Some(ExitStatus::from_raw(0))),
            ]
            .into(),
            ..Fake::default()
        });
        let now = Instant::now();
        if member {
            owner.stop(now).unwrap();
            assert!(owner.advance_stop(now).is_err());
        } else {
            assert!(owner.poll_wait().is_err());
        }
        assert!(owner.poll_wait().is_err());
        assert!(owner.advance_stop(now + Duration::from_secs(20)).is_err());
        assert!(owner.stop(now).is_err());
        assert_eq!(
            owner.contain(&mut || panic!("containment after ECHILD")),
            None
        );
        assert_eq!(
            owner.system.events,
            if member {
                vec![Event::Member]
            } else {
                vec![Event::Wait]
            }
        );
    }
}

#[test]
fn containment_keeps_its_first_failure_without_calling_a_later_empty_proof() {
    let mut owner = Owner::with_system(Fake {
        waits: [Ok(Some(ExitStatus::from_raw(0)))].into(),
        ..Fake::default()
    });
    owner.poll_wait().unwrap();
    assert_eq!(
        owner.contain(&mut || Err(ContainmentError::InvalidStat)),
        Some(Err(ContainmentError::InvalidStat))
    );
    let mut calls = 0;
    assert_eq!(
        owner.contain(&mut || {
            calls += 1;
            Ok(())
        }),
        Some(Err(ContainmentError::InvalidStat))
    );
    assert_eq!(calls, 0);
}

#[test]
fn group_disappearance_is_benign_while_other_signal_failures_remain_errors() {
    for (error, benign) in [
        (rustix::io::Errno::SRCH, true),
        (rustix::io::Errno::PERM, false),
    ] {
        let mut owner = Owner::with_system(Fake {
            signals: [Err(error)].into(),
            ..Fake::default()
        });
        let now = Instant::now();
        owner.stop(now).unwrap();
        let result = owner.advance_stop(now);
        if benign {
            result.unwrap();
            owner.advance_stop(now + Duration::from_secs(1)).unwrap();
        } else {
            assert!(matches!(
                result,
                Err(Cause::Io(Stage::Signal, io::ErrorKind::PermissionDenied))
            ));
        }
        assert_eq!(
            owner.system.events,
            [Event::Member, Event::Signal(Signal::TERM)]
        );
        assert_eq!(owner.deadline(), Some(now + Duration::from_secs(5)));
    }
}

#[test]
fn failed_wait_preserves_the_unreaped_state_until_a_later_consumed_exit() {
    let mut owner = Owner::with_system(Fake {
        waits: [
            Err(io::ErrorKind::PermissionDenied.into()),
            Ok(Some(ExitStatus::from_raw(7 << 8))),
        ]
        .into(),
        ..Fake::default()
    });
    assert!(matches!(
        owner.poll_wait(),
        Err(Cause::Io(Stage::Wait, io::ErrorKind::PermissionDenied))
    ));
    assert!(owner.status().is_none());
    owner.poll_wait().unwrap();
    assert_eq!(owner.status().unwrap().code(), Some(7));
    assert_eq!(owner.system.events, [Event::Wait, Event::Wait]);
}
