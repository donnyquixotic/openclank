use super::*;
use crate::command::transport::{Completion, StreamReport};
use oclank_core::record::{Exit, Ownership};

fn identity(pid: u32) -> ReportFrame<'static> {
    ReportFrame::Identity(ProcessIdentity {
        pid,
        start_time: 8192,
        boot_id: "actual-boot".into(),
    })
}

fn started() -> ReportFrame<'static> {
    ReportFrame::Started(Started {
        pid: 101,
        pgid: 101,
    })
}

fn report() -> ReportFrame<'static> {
    ReportFrame::Report(RunReport {
        exit: Exit::Code(7),
        completion: Completion::TimedOut,
        ownership: Ownership::Unknown,
        stdout: StreamReport {
            bytes: 0,
            input_failed: true,
        },
        stderr: StreamReport {
            bytes: 0,
            input_failed: false,
        },
    })
}

fn launch() -> ReportFrame<'static> {
    ReportFrame::LaunchError(LaunchError { step: 10, errno: 2 })
}

fn frame(tag: u8) -> ReportFrame<'static> {
    match tag {
        1 => identity(100),
        2 => started(),
        3 => ReportFrame::Stdout(Vec::new().into()),
        4 => ReportFrame::Stderr(Vec::new().into()),
        5 => launch(),
        6 => report(),
        _ => unreachable!(),
    }
}

fn running() -> Reports {
    let mut reports = Reports::new(100);
    assert!(matches!(
        reports.accept(identity(100)).unwrap(),
        Event::Identity
    ));
    let Event::Started {
        supervisor,
        command,
    } = reports.accept(started()).unwrap()
    else {
        panic!("started event missing");
    };
    assert_eq!(
        supervisor,
        ProcessIdentity {
            pid: 100,
            start_time: 8192,
            boot_id: "actual-boot".into()
        }
    );
    assert_eq!(
        command,
        Started {
            pid: 101,
            pgid: 101
        }
    );
    reports
}

#[test]
fn identity_must_name_the_actual_child_and_cannot_be_recovered_after_refusal() {
    for pid in [0, 99, 101] {
        let mut reports = Reports::new(100);
        assert!(matches!(
            reports.accept(identity(pid)),
            Err(Protocol::Identity)
        ));
        assert!(matches!(
            reports.accept(identity(100)),
            Err(Protocol::Sequence)
        ));
        assert!(!reports.terminal());
    }
}

#[test]
fn every_phase_refuses_all_out_of_order_frame_kinds() {
    for (phase, accepted) in [
        (0, vec![1]),
        (1, vec![2, 5]),
        (2, vec![3, 4, 6]),
        (3, vec![]),
    ] {
        for tag in 1..=6 {
            if accepted.contains(&tag) {
                continue;
            }
            let mut reports = Reports::new(100);
            if phase >= 1 {
                reports.accept(identity(100)).unwrap();
            }
            if phase >= 2 {
                reports.accept(started()).unwrap();
            }
            if phase >= 3 {
                reports.accept(report()).unwrap();
            }
            assert!(
                matches!(reports.accept(frame(tag)), Err(Protocol::Sequence)),
                "phase {phase}, tag {tag}"
            );
            assert!(matches!(
                reports.accept(identity(100)),
                Err(Protocol::Sequence)
            ));
        }
    }
}

#[test]
fn command_pid_and_group_are_validated_before_started_is_exposed() {
    for command in [
        Started { pid: 0, pgid: 0 },
        Started {
            pid: 100,
            pgid: 100,
        },
        Started {
            pid: 101,
            pgid: 102,
        },
    ] {
        let mut reports = Reports::new(100);
        reports.accept(identity(100)).unwrap();
        assert!(matches!(
            reports.accept(ReportFrame::Started(command)),
            Err(Protocol::Started)
        ));
        assert!(matches!(reports.accept(started()), Err(Protocol::Sequence)));
    }
}

#[test]
fn launch_failure_is_terminal_only_after_identity_and_has_valid_setup_metadata() {
    for (step, errno) in [(0, 2), (11, 2), (10, 0), (10, -1)] {
        let mut reports = Reports::new(100);
        reports.accept(identity(100)).unwrap();
        assert!(matches!(
            reports.accept(ReportFrame::LaunchError(LaunchError { step, errno })),
            Err(Protocol::Launch)
        ));
    }
    let mut reports = Reports::new(100);
    reports.accept(identity(100)).unwrap();
    assert!(matches!(
        reports.accept(launch()).unwrap(),
        Event::Terminal(Terminal::LaunchError(LaunchError { step: 10, errno: 2 }))
    ));
    assert!(reports.terminal());
    assert!(matches!(reports.accept(launch()), Err(Protocol::Sequence)));
}

#[test]
fn streams_are_distinct_and_terminal_preserves_exit_completion_ownership_and_read_failures() {
    let mut reports = running();
    assert!(
        matches!(reports.accept(ReportFrame::Stdout(b"out".as_slice().into())).unwrap(), Event::Stdout(bytes) if bytes == b"out".as_slice())
    );
    assert!(
        matches!(reports.accept(ReportFrame::Stderr(b"stderr".as_slice().into())).unwrap(), Event::Stderr(bytes) if bytes == b"stderr".as_slice())
    );
    let ReportFrame::Report(mut account) = report() else {
        unreachable!();
    };
    account.stdout.bytes = 3;
    account.stderr.bytes = 6;
    let expected = account.clone();
    let Event::Terminal(Terminal::Report(actual)) =
        reports.accept(ReportFrame::Report(account)).unwrap()
    else {
        panic!("report missing");
    };
    assert_eq!(actual, expected);
    assert!(reports.terminal());
}

#[test]
fn mismatched_or_overflowed_counts_fail_without_manufacturing_a_terminal_account() {
    for stream in [0, 1] {
        let mut reports = running();
        reports.counts[stream] = 1;
        assert!(matches!(reports.accept(report()), Err(Protocol::Counts)));
        assert!(!reports.terminal());
        let mut reports = running();
        reports.counts[stream] = u64::MAX;
        let frame = if stream == 0 {
            ReportFrame::Stdout(b"x".as_slice().into())
        } else {
            ReportFrame::Stderr(b"x".as_slice().into())
        };
        assert!(matches!(reports.accept(frame), Err(Protocol::Counts)));
    }
}
