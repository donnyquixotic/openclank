//! Cleanup for the isolated fixtures: each kills only processes it confirms are its own waitable children.

use std::fs;
use std::process::Child;
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid, waitpid};
use nix::unistd::{Pid, getpid};

/// Owns one fixture child through bounded termination and reap.
pub(crate) struct Guard(pub(crate) Child);

impl Drop for Guard {
    fn drop(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(2);
        if let Ok(raw) = i32::try_from(self.0.id())
            && member(Pid::from_raw(raw), deadline)
        {
            let _ = self.0.kill();
        }
        while Instant::now() < deadline {
            match self.0.try_wait() {
                Ok(Some(_)) | Err(_) => break,
                Ok(None) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }
}

pub(crate) fn member(pid: Pid, deadline: Instant) -> bool {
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

/// Drains only the isolated subreaper fixture's own children.
pub(crate) struct Cleanup;

impl Drop for Cleanup {
    fn drop(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok(entries) = fs::read_dir("/proc") {
                for entry in entries.flatten() {
                    if Instant::now() >= deadline {
                        break;
                    }
                    let Some(raw) = entry
                        .file_name()
                        .to_str()
                        .and_then(|name| name.parse::<i32>().ok())
                        .filter(|raw| *raw > 0)
                    else {
                        continue;
                    };
                    let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
                        continue;
                    };
                    let parent = stat
                        .rsplit_once(')')
                        .and_then(|(_, tail)| tail.split_ascii_whitespace().nth(1))
                        .and_then(|word| word.parse::<i32>().ok());
                    if parent == Some(getpid().as_raw())
                        && member(Pid::from_raw(raw), deadline)
                        && let Some(pid) = rustix::process::Pid::from_raw(raw)
                    {
                        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
                    }
                }
            }
            match waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)) {
                Err(Errno::ECHILD) => break,
                Ok(WaitStatus::StillAlive) => std::thread::sleep(Duration::from_millis(1)),
                Ok(_) | Err(_) => {}
            }
        }
    }
}
