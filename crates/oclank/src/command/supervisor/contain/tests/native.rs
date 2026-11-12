use std::io::Write as _;
use std::process::{Child, Command, Stdio};

use nix::sys::wait::WaitStatus;

use super::*;

fn until(timeout: Duration, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !ready() {
        assert!(Instant::now() < deadline, "native fixture deadline");
        std::thread::sleep(Duration::from_millis(1));
    }
}

struct ChildGuard(Option<Child>);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            let deadline = Instant::now() + Duration::from_secs(2);
            if let Ok(raw) = i32::try_from(child.id())
                && cleanup_can_signal(Pid::from_raw(raw), deadline)
            {
                let _ = child.kill();
            }
            while Instant::now() < deadline {
                match child.try_wait() {
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Ok(Some(_)) | Err(_) => break,
                    Ok(None) => std::thread::sleep(Duration::from_millis(1)),
                }
            }
        }
    }
}

fn cleanup_can_signal(pid: Pid, deadline: Instant) -> bool {
    if pid.as_raw() <= 0 {
        return false;
    }
    while Instant::now() < deadline {
        match waitid(
            Id::Pid(pid),
            WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT,
        ) {
            Ok(_) => return true,
            Err(Errno::EINTR) => {}
            Err(_) => return false,
        }
    }
    false
}

#[test]
fn membership_does_not_reap() {
    assert_eq!(membership(getpid()), Err(Errno::ECHILD));
    let root = crate::fixture::Scratch::created("contain-membership");
    let mut child = ChildGuard(Some(
        Command::new("/bin/sh")
            .args(["-c", "read line; exit 7"])
            .env_clear()
            .env("HOME", &*root)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    ));
    let raw = i32::try_from(child.0.as_ref().unwrap().id()).unwrap();
    let pid = Pid::from_raw(raw);
    let mut input = child.0.as_mut().unwrap().stdin.take().unwrap();
    let (release, receiver) = std::sync::mpsc::sync_channel(1);
    let watchdog = std::thread::spawn(move || {
        let _ = receiver.recv_timeout(Duration::from_secs(5));
        input.write_all(b"ready\n")
    });
    assert_eq!(membership(pid), Ok(()));
    assert!(child.0.as_mut().unwrap().try_wait().unwrap().is_none());
    assert_eq!(membership(getpid()), Err(Errno::ECHILD));
    release.send(()).unwrap();
    watchdog.join().unwrap().unwrap();
    until(Duration::from_secs(5), || {
        match waitid(
            Id::Pid(pid),
            WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT,
        )
        .unwrap()
        {
            WaitStatus::Exited(_, 7) => true,
            WaitStatus::StillAlive => false,
            other => panic!("unexpected fixture status: {other:?}"),
        }
    });
    assert_eq!(membership(pid), Ok(()));
    assert_eq!(membership(pid), Ok(()));
    let status = child.0.as_mut().unwrap().wait().unwrap();
    assert_eq!(status.code(), Some(7));
}
