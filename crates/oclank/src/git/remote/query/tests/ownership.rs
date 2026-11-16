//! Native stop, report loss and failed-reap accounts never produce exact query evidence.

use super::*;
use crate::command::client::Failure;
use crate::command::fixture_process::{Cleanup, member};
use crate::command::transport::Completion;
use crate::command::{NativeFailure, NativePoint};

pub(super) fn stops(executable: &Path) {
    let owned = Owned::new(false);
    owned.git("printf ready > \"$HOME/ready\"\nexec sleep 60\n");
    let plan = owned.plan();
    let stopping = stop();
    let cancel = stopping.cancel().clone();
    let ready = owned.fixture.root.join("home/ready");
    let canceller = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !ready.exists() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        cancel.cancel();
    });
    let result = Query::config(&plan)
        .unwrap()
        .run(executable, &stopping, || {}, |_, _| true)
        .unwrap();
    canceller.join().unwrap();
    assert!(
        matches!(&result.released.account, Account::Report { report, .. } if report.completion == Completion::Cancelled && report.ownership == Ownership::Known)
    );
    assert!(result.released.stdout().is_none());
    let result = execute(Query::config(&plan).unwrap(), executable);
    assert!(
        matches!(&result.released.account, Account::Report { report, .. } if report.completion == Completion::TimedOut && report.ownership == Ownership::Known)
    );
    assert!(result.released.duration >= Duration::from_secs(9));
    assert!(result.released.stdout().is_none());
    let mut command_pid = None;
    let result = Query::config(&plan)
        .unwrap()
        .run(
            executable,
            &stop(),
            || {},
            |identity, command| {
                command_pid = Some(command.pid);
                rustix::process::kill_process(
                    rustix::process::Pid::from_raw(i32::try_from(identity.pid).unwrap()).unwrap(),
                    rustix::process::Signal::KILL,
                )
                .unwrap();
                true
            },
        )
        .unwrap();
    assert!(matches!(&result.released.account, Account::Lost { .. }));
    assert!(result.released.stdout().is_none());
    assert!(result.notice().contains("may still have effects"));
    assert!(result.released.counts.iter().all(|count| count.lower_bound));
    assert!(member(
        nix::unistd::Pid::from_raw(i32::try_from(command_pid.unwrap()).unwrap()),
        Instant::now() + Duration::from_secs(2)
    ));
    drop(Cleanup);
    let stopping = stop();
    stopping.cancel().cancel();
    let spawned = std::cell::Cell::new(false);
    assert!(matches!(
        Query::config(&plan)
            .unwrap()
            .run(executable, &stopping, || spawned.set(true), |_, _| true),
        Err(QueryError::Native(Failure::Stopped(_)))
    ));
    assert!(!spawned.get());
}

pub(super) fn release(root: &Path, executable: &Path) {
    let owned = Owned::new(false);
    let plan = owned.plan();
    let query = Query::config(&plan).unwrap();
    for point in [
        NativePoint::Report,
        NativePoint::LaunchError,
        NativePoint::Lost,
    ] {
        for kind in [NativeFailure::Wait, NativeFailure::BoundedNoExit] {
            let mut spec = query.specification().unwrap();
            if matches!(point, NativePoint::LaunchError) {
                spec.lookup = "/missing-query-target".into();
            }
            if matches!(point, NativePoint::Lost) {
                spec.engine_pid = 0;
            }
            let result = crate::command::native_release_fixture(
                executable,
                &spec,
                output::Collector::new(output::Limit::Config),
                &stop(),
                (point, kind),
                &mut || {},
                &mut |_, _| true,
            );
            match kind {
                NativeFailure::Wait => assert!(matches!(result, Err(Failure::Wait(_)))),
                NativeFailure::BoundedNoExit => {
                    assert!(matches!(result, Err(Failure::NoExitAfterKill)));
                }
            }
        }
    }
    for mode in ["truncated", "duplicate", "trailing", "stream-failure"] {
        let result = crate::command::native_query_report_fixture(
            root,
            mode,
            &query.specification().unwrap(),
            &stop(),
            output::Collector::new(output::Limit::Config),
        )
        .unwrap();
        assert!(result.stdout().is_none());
        if mode == "stream-failure" {
            assert!(
                matches!(&result.account, Account::Report { report, .. } if report.stdout.input_failed)
            );
        } else {
            assert!(matches!(result.account, Account::Lost { .. }));
        }
    }
}
