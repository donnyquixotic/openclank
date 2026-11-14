use std::sync::mpsc;
use std::time::Duration;

use super::*;
use oclank_core::permissions::builtin_policy;
use oclank_core::permissions::source_load::{Activity, Attempt};
use oclank_core::record::{PermissionMode, SandboxKind, SandboxState};

fn wait(future: SourceFuture) -> Result<Attempt, SourceError> {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

fn request() -> Request {
    Request {
        current: Arc::new(builtin_policy(
            PermissionMode::Ask,
            SandboxState {
                available: false,
                kind: SandboxKind::None,
                reason: None,
            },
        )),
        max_mode: PermissionMode::FullAuto,
        activity: Activity::SafeBoundary,
        acknowledged: None,
        deferred: None,
    }
}

#[test]
fn worker_panics_and_missing_results_remain_typed() {
    assert!(matches!(
        wait(spawn(|| panic!("worker panic"))),
        Err(SourceError::Panicked)
    ));
    let (sender, receiver) = oneshot::channel();
    let worker = thread::spawn(move || drop(sender));
    assert!(matches!(
        wait(Box::pin(Working {
            receiver,
            worker: Some(worker)
        })),
        Err(SourceError::Lost)
    ));
}

fn drains(poll: bool, deliver: bool) {
    let (sender, receiver) = oneshot::channel();
    let (entered, inside) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let (completed, done) = mpsc::channel();
    let worker = thread::spawn(move || {
        if deliver {
            sender.send(Ok(Attempt::Restart)).ok();
        }
        entered.send(()).unwrap();
        released.recv_timeout(Duration::from_secs(10)).unwrap();
    });
    inside.recv_timeout(Duration::from_secs(10)).unwrap();
    let (starting, started) = mpsc::channel();
    let owner = thread::spawn(move || {
        let mut future: SourceFuture = Box::pin(Working {
            receiver,
            worker: Some(worker),
        });
        starting.send(()).unwrap();
        if poll {
            let result = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(future.as_mut());
            assert!(matches!(result, Ok(Attempt::Restart)));
            completed.send(()).unwrap();
            drop(future);
        } else {
            drop(future);
            completed.send(()).unwrap();
        }
    });
    started.recv_timeout(Duration::from_secs(10)).unwrap();
    let premature = done.recv_timeout(Duration::from_millis(100));
    release.send(()).unwrap();
    owner.join().unwrap();
    assert!(
        matches!(premature, Err(mpsc::RecvTimeoutError::Timeout)),
        "ownership ended before the worker drained"
    );
    done.recv_timeout(Duration::from_secs(10)).unwrap();
}

#[test]
fn completion_joins_after_result_delivery_before_returning() {
    drains(true, true);
}
#[test]
fn dropping_a_future_with_an_undelivered_result_drains_the_worker() {
    drains(false, false);
}
#[test]
fn dropping_a_future_with_an_already_delivered_result_drains_the_worker() {
    drains(false, true);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod native;

#[test]
fn unbound_attempts_select_only_global_on_every_platform() {
    let f = crate::policy_sources::start::tests::Fixture::new();
    std::fs::write(f.global(), "version=1\nsecret_exclusions=['global/**']").unwrap();
    std::fs::write(f.repository(), "invalid repository document").unwrap();
    let source = Sources::new(
        f.data.clone(),
        Binding::Unbound(f.scope().worktree.into()),
        Arc::new(Redactor::new()),
    );
    let Attempt::Ready(loaded) = wait(source.attempt(request())).unwrap() else {
        panic!("expected global-only load");
    };
    assert_eq!(loaded.loaded.policy.mode, PermissionMode::Ask);
    assert_eq!(loaded.loaded.max_mode, PermissionMode::FullAuto);
    assert_eq!(
        loaded.loaded.policy.secret_exclusions.unwrap().as_slice()[0].as_str(),
        "global/**"
    );
    assert!(!f.baseline().exists());
}

#[test]
fn an_attempt_starts_on_its_owned_worker_before_the_future_is_polled() {
    let caller = thread::current().id();
    let (sender, receiver) = mpsc::channel();
    let future = spawn(move || {
        sender.send(thread::current().id()).unwrap();
        Ok(Attempt::Restart)
    });
    assert_ne!(
        receiver.recv_timeout(Duration::from_secs(10)).unwrap(),
        caller
    );
    assert!(matches!(wait(future), Ok(Attempt::Restart)));
}

#[test]
fn worker_panic_wins_over_a_successfully_delivered_result() {
    let (sender, receiver) = oneshot::channel();
    let worker = thread::spawn(move || {
        sender.send(Ok(Attempt::Restart)).ok();
        panic!("worker panic after delivery");
    });
    assert!(matches!(
        wait(Box::pin(Working {
            receiver,
            worker: Some(worker)
        })),
        Err(SourceError::Panicked)
    ));
}

#[cfg(unix)]
mod transaction;
