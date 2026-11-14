use nix::sys::wait::{Id, WaitStatus, waitid};

use super::*;

pub(super) fn cancelled_after_exit(root: &Path, executable: &Path) {
    let (writer, layout) = writer(root);
    let context = writer.capture_context();
    let stop = stop(10000);
    let mut started = 0;
    let result = run(
        executable,
        &spec(root, "printf out; printf err >&2; exit 7", 10000),
        &context,
        &stop,
        |supervisor, _| {
            started += 1;
            let pid = Pid::from_raw(i32::try_from(supervisor.pid).unwrap());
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
            true
        },
    )
    .unwrap();
    assert_eq!(started, 1);
    let (account, stdout, stderr, _) = result.into_parts();
    let Account::Report { report, .. } = account else {
        panic!("buffered terminal account was discarded");
    };
    assert_eq!(report.exit, Exit::Code(7));
    assert_eq!(report.completion, Completion::Exited);
    assert_eq!(report.ownership, Ownership::Known);
    assert_eq!(report.stdout.bytes, 3);
    assert_eq!(report.stderr.bytes, 3);
    assert!(!report.stdout.input_failed && !report.stderr.input_failed);
    let stdout = stdout.unwrap();
    let stderr = stderr.unwrap();
    assert!(stdout.matches_context(&context) && stderr.matches_context(&context));
    assert_eq!(stdout.info().inline.text, "out");
    assert_eq!(stderr.info().inline.text, "err");
    assert!(!stdout.info().failed && !stderr.info().failed);
    assert_eq!(fs::read_dir(layout.payloads()).unwrap().count(), 0);
}
