//! Private protocol collection is exact at the bound and never samples or retains stderr.

use super::*;
use crate::command::transport::{LaunchError, RunReport, StreamReport};

fn report(stdout: u64, stderr: u64) -> RunReport {
    RunReport {
        exit: Exit::Code(0),
        completion: Completion::Exited,
        ownership: Ownership::Known,
        stdout: StreamReport {
            bytes: stdout,
            input_failed: false,
        },
        stderr: StreamReport {
            bytes: stderr,
            input_failed: false,
        },
    }
}

fn finish(collector: Collector) -> Released {
    let counts = collector.counts;
    collector.release(
        Account::Report {
            pgid: 10,
            report: report(counts[0].bytes, counts[1].bytes),
        },
        Duration::ZERO,
    )
}

#[test]
fn exact_query_bounds_retain_all_bytes_or_drop_all_while_counting() {
    for limit in [Limit::Config, Limit::Urls] {
        for length in [limit.bytes() - 1, limit.bytes(), limit.bytes() + 1] {
            let mut collector = Collector::new(limit);
            let bytes = vec![0xfe; length];
            for chunk in bytes.chunks(4093) {
                collector.stdout(chunk);
            }
            let released = finish(collector);
            assert_eq!(released.counts[0].bytes, u64::try_from(length).unwrap());
            assert_eq!(released.overflow, length > limit.bytes());
            if length <= limit.bytes() {
                assert_eq!(released.stdout(), Some(bytes.as_slice()));
            } else {
                assert!(released.stdout().is_none());
            }
        }
    }
    let mut collector = Collector::new(Limit::Urls);
    collector.stdout(&vec![0; 64 * 1024 + 1]);
    collector.stdout(b"still counted");
    let released = finish(collector);
    assert_eq!(released.counts[0].bytes, 64 * 1024 + 1 + 13);
    assert!(released.stdout().is_none());
}

#[test]
fn nul_and_invalid_utf8_are_preserved_without_projection_and_stderr_is_only_counted() {
    let mut collector = Collector::new(Limit::Config);
    let bytes = [0, 0xff, 0xfe, b'\n'];
    for byte in bytes {
        collector.stdout(&[byte]);
    }
    collector.stderr(&vec![b'x'; 2 * 1024 * 1024]);
    let released = finish(collector);
    assert_eq!(released.stdout(), Some(bytes.as_slice()));
    assert_eq!(released.counts[1].bytes, 2 * 1024 * 1024);
    assert!(!released.overflow);
}

#[test]
fn incomplete_process_accounts_and_input_loss_never_expose_protocol_bytes() {
    for case in 0..10 {
        let mut collector = Collector::new(Limit::Config);
        collector.stdout(b"private-stdout");
        collector.stderr(b"private-stderr");
        let mut terminal = report(14, 14);
        let mut failed = [false; 2];
        match case {
            0 => terminal.exit = Exit::Code(1),
            1 => terminal.completion = Completion::TimedOut,
            2 => terminal.completion = Completion::Cancelled,
            3 => terminal.ownership = Ownership::Unknown,
            4 => {
                terminal.stdout.input_failed = true;
                failed[0] = true;
            }
            5 => {
                terminal.stderr.input_failed = true;
                failed[1] = true;
            }
            6 => terminal.stdout.bytes += 1,
            7 => terminal.stderr.bytes += 1,
            8 | 9 => {}
            _ => unreachable!(),
        }
        let account = match case {
            8 => {
                failed = [true; 2];
                Account::Lost {
                    pgid: Some(10),
                    completion: Completion::Exited,
                }
            }
            9 => Account::LaunchError(LaunchError { step: 1, errno: 2 }),
            _ => Account::Report {
                pgid: 10,
                report: terminal,
            },
        };
        let released = collector.release(account, Duration::ZERO);
        assert!(released.stdout().is_none());
        assert_eq!(released.counts[0].bytes, 14);
        assert_eq!(released.counts[1].bytes, 14);
        assert_eq!(released.counts[0].lower_bound, failed[0]);
        assert_eq!(released.counts[1].lower_bound, failed[1]);
        assert!(!format!("{:?}", released.counts).contains("private"));
    }
}

#[test]
fn count_overflow_preserves_lower_bound_and_refuses_exact_bytes() {
    for stream in 0..2 {
        let mut collector = Collector::new(Limit::Config);
        collector.counts[stream].bytes = u64::MAX;
        if stream == 0 {
            collector.stdout(b"x");
        } else {
            collector.stderr(b"x");
        }
        let released = finish(collector);
        assert_eq!(released.counts[stream].bytes, u64::MAX);
        assert!(released.counts[stream].lower_bound);
        assert!(released.stdout().is_none());
    }
}
