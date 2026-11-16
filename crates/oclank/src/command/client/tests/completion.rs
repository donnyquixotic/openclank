use nix::sys::wait::{Id, WaitStatus, waitid};

use super::*;
use crate::command::transport::Completion;

pub(super) fn cancelled_after_exit(root: &Path, executable: &Path) {
    let stop = stop(10000);
    let process = launch::spawn(
        executable,
        &spec(root, "printf out; printf err >&2; exit 7", 10000),
        &stop,
    )
    .unwrap();
    let pid = Pid::from_raw(i32::try_from(process.pid).unwrap());
    let mut printed = Vec::new();
    let mut output = |bytes: &[u8]| {
        if printed.is_empty() {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                match waitid(
                    Id::Pid(pid),
                    WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT,
                ) {
                    Ok(WaitStatus::Exited(observed, 0)) => {
                        assert_eq!(observed, pid);
                        break;
                    }
                    Ok(WaitStatus::StillAlive) | Err(Errno::EINTR) => {}
                    other => panic!("unexpected finite supervisor status: {other:?}"),
                }
                assert!(Instant::now() < deadline, "finite supervisor exit deadline");
                std::thread::sleep(Duration::from_millis(1));
            }
            stop.cancel().cancel();
        }
        printed.extend_from_slice(bytes);
    };
    let account = pump::Pump::new(process, &mut output).drive(&stop).unwrap();
    let Account::Report(report) = account else {
        panic!("buffered terminal account was discarded");
    };
    assert_eq!(report.exit, Exit::Code(7));
    assert_eq!(report.completion, Completion::Exited);
    assert_eq!(report.ownership, Ownership::Known);
    assert_eq!(report.stdout.bytes, 3);
    assert_eq!(report.stderr.bytes, 3);
    assert!(!report.stdout.input_failed && !report.stderr.input_failed);
    assert!(printed == b"outerr" || printed == b"errout");
}
