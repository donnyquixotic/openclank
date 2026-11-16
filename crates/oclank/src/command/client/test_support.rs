//! Native terminal frames reach the real pump; only bounded no-exit uses the release-owner test seam.

use std::path::Path;
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid, waitpid};
use nix::unistd::Pid;
use oclank_core::capture::CaptureContext;
use oclank_core::record::ProcessIdentity;
use oclank_core::tools::Stop;

use super::{Collection, Failure, Released, capture, launch, pump};
use crate::command::transport::{SandboxSpec, Started};

/// Wait is kernel ECHILD; `BoundedNoExit` substitutes unavailable observations at the release seam.
#[derive(Clone, Copy, Debug)]
pub(crate) enum FailureKind {
    Wait,
    BoundedNoExit,
}

/// The validated report state that must reach the release boundary.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Point {
    Report,
    LaunchError,
    Lost,
}

/// Delivers the actual spec and obtains native frames before selecting a release failure.
pub(in crate::command) fn run(
    executable: &Path,
    spec: &SandboxSpec<'_>,
    context: &CaptureContext,
    stop: &Stop,
    case: (Point, FailureKind),
    spawned: &mut dyn FnMut(),
    started: &mut dyn FnMut(ProcessIdentity, Started) -> bool,
) -> Result<Released, Failure> {
    run_collecting(
        executable,
        spec,
        capture::Streams::new(context)?,
        stop,
        case,
        spawned,
        started,
    )
}

/// Exercises the same native release failures with either real stream collection policy.
pub(crate) fn run_collecting<C: Collection>(
    executable: &Path,
    spec: &SandboxSpec<'_>,
    streams: C,
    stop: &Stop,
    case: (Point, FailureKind),
    spawned: &mut dyn FnMut(),
    started: &mut dyn FnMut(ProcessIdentity, Started) -> bool,
) -> Result<C::Released, Failure> {
    let (point, kind) = case;
    let mut process = launch::spawn(executable, spec, stop)?;
    spawned();
    let pid = Pid::from_raw(i32::try_from(process.pid).unwrap());
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        process.deliver().unwrap();
        match waitid(
            Id::Pid(pid),
            WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT,
        ) {
            Ok(WaitStatus::Exited(observed, _)) => {
                assert_eq!(observed, pid);
                break;
            }
            Ok(WaitStatus::StillAlive) | Err(Errno::EINTR) => {}
            other => panic!("unexpected finite supervisor status: {other:?}"),
        }
        assert!(Instant::now() < deadline, "finite native supervisor exit");
        std::thread::sleep(Duration::from_millis(1));
    }
    if matches!(kind, FailureKind::Wait) {
        assert!(
            matches!(waitpid(pid, None), Ok(WaitStatus::Exited(observed, _)) if observed == pid)
        );
    }
    // Fixture cleanup is independent of the production release account.
    let _cleanup = matches!(kind, FailureKind::BoundedNoExit).then(|| Exited(pid));
    let pump = pump::Pump::new(process, streams).expect_point(point);
    let pump = match kind {
        FailureKind::Wait => pump,
        FailureKind::BoundedNoExit => pump.with_bounded_no_exit(),
    };
    pump.drive(stop, started)
}

/// Feeds the owned malformed native report producer into the same collection policy.
pub(crate) fn synthetic<C: Collection>(
    root: &Path,
    mode: &str,
    spec: &SandboxSpec<'_>,
    stop: &Stop,
    streams: C,
) -> Result<C::Released, Failure> {
    pump::Pump::new(launch::synthetic(root, mode, spec), streams).drive(stop, |_, _| true)
}

/// An observed zombie stays owned until independent fixture cleanup consumes its exit.
struct Exited(Pid);
impl Drop for Exited {
    fn drop(&mut self) {
        loop {
            match waitpid(self.0, None) {
                Ok(WaitStatus::Exited(pid, _)) => {
                    assert_eq!(pid, self.0);
                    break;
                }
                Err(Errno::EINTR) => {}
                other => panic!("fixture cleanup did not reap the observed exit: {other:?}"),
            }
        }
    }
}
