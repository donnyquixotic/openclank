use std::fs;
use std::io::Read as _;
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid, waitpid};

use super::*;
use crate::command::supervisor::{entry, launch};

struct Guard(Pid);

impl Guard {
    fn child(child: &Child) -> Self {
        Self(Pid::from_raw(i32::try_from(child.id()).unwrap()))
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match waitid(
                Id::Pid(self.0),
                WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT,
            ) {
                Ok(_) => {
                    let pid = rustix::process::Pid::from_raw(self.0.as_raw()).unwrap();
                    let _ = rustix::process::kill_process(pid, Signal::KILL);
                    break;
                }
                Err(Errno::EINTR) if Instant::now() < deadline => {}
                Err(_) => return,
            }
        }
        while Instant::now() < deadline {
            match waitpid(self.0, Some(WaitPidFlag::WNOHANG)) {
                Ok(WaitStatus::StillAlive) => std::thread::sleep(Duration::from_millis(1)),
                Ok(_) | Err(_) => break,
            }
        }
    }
}

#[test]
fn native_owner_fixture() {
    let Ok(root) = std::env::var("OCLANK_OWNER_ROOT") else {
        return;
    };
    let root = Path::new(&root);
    entry::initialize(u32::try_from(nix::unistd::getppid().as_raw()).unwrap()).unwrap();
    let helper = root.join("helper");
    let quoted = root.to_str().unwrap().replace('\'', "'\\''");
    let binary = std::env::current_exe().unwrap();
    let binary = binary.to_str().unwrap().replace('\'', "'\\''");
    let mode = std::env::var("OCLANK_OWNER_MODE").unwrap_or_else(|_| "lifecycle".to_owned());
    let lifetime = if mode == "orphan" { 4 } else { 12 };
    fs::write(&helper, format!("#!/bin/sh\nOCLANK_OWNER_PRODUCER='{quoted}' OCLANK_OWNER_LIFETIME={lifetime} exec '{binary}' --exact command::supervisor::owner::tests::native::native_producer_fixture --nocapture\n")).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    let process = launch::spawn(&helper, b"{}".to_vec()).unwrap();
    let pid = i32::try_from(process.child.id()).unwrap();
    let _guard = Guard::child(&process.child);
    let mut owner = Owner::new(process);
    if mode == "pending-input" {
        pending_input(&mut owner, pid);
        return;
    }
    owner.process_mut().deliver().unwrap();
    let ready = Instant::now() + Duration::from_secs(2);
    while !root.join("ready").exists() {
        assert!(Instant::now() < ready);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(owner.process().child.id(), u32::try_from(pid).unwrap());
    if mode == "orphan" {
        loop {
            std::thread::park();
        }
    }
    finish(&mut owner, root, &mode, pid);
}

fn pending_input(owner: &mut Owner, pid: i32) {
    assert!(owner.process().input.is_some());
    let mut calls = 0;
    assert!(matches!(
        owner.cleanup(&mut || {
            calls += 1;
            assert_eq!(
                waitid(
                    Id::Pid(Pid::from_raw(pid)),
                    WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT
                ),
                Err(Errno::ECHILD)
            );
            contain::contain_descendants()
        }),
        Cleanup::Empty
    ));
    assert!(owner.process().input.is_none());
    assert!(owner.status().is_some());
    assert_eq!(calls, 1);
    assert_eq!(
        waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)),
        Err(Errno::ECHILD)
    );
}

fn finish(owner: &mut Owner, root: &Path, mode: &str, pid: i32) {
    let start = Instant::now();
    let mut calls = 0;
    let mut containment = || {
        calls += 1;
        assert_eq!(
            waitid(
                Id::Pid(Pid::from_raw(pid)),
                WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT
            ),
            Err(Errno::ECHILD)
        );
        contain::contain_descendants()
    };
    if mode == "cleanup" {
        assert!(matches!(owner.cleanup(&mut containment), Cleanup::Empty));
        let process = owner.process();
        assert!(process.input.is_none());
        assert!(process.stdout.closed());
        assert!(process.stderr.closed());
        assert!(process.stdout.report.input_failed);
        assert!(process.stderr.report.input_failed);
    } else {
        owner.stop(start).unwrap();
        while owner.status().is_none() {
            owner.advance_stop(Instant::now()).unwrap();
            owner.poll_wait().unwrap();
            if start.elapsed() < Duration::from_millis(4_900) {
                assert!(owner.status().is_none());
            }
            assert!(start.elapsed() < Duration::from_millis(7_500));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(owner.contain(&mut containment), Some(Ok(())));
    }
    assert!(root.join("term").exists());
    assert!(start.elapsed() >= Duration::from_millis(4_900));
    assert_eq!(owner.status().unwrap().signal(), Some(libc::SIGKILL));
    assert_eq!(calls, 1);
    assert_eq!(
        waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)),
        Err(Errno::ECHILD)
    );
}

#[test]
fn native_owner_preserves_grace_kills_and_reaps_before_proving_empty() {
    run_fixture(
        "command::supervisor::owner::tests::native::native_owner_fixture",
        "lifecycle",
    );
}

#[test]
fn native_cleanup_terminates_a_live_tree_before_returning_empty() {
    run_fixture(
        "command::supervisor::owner::tests::native::native_owner_fixture",
        "cleanup",
    );
}

#[test]
fn native_cleanup_closes_spec_input_that_was_never_delivered() {
    run_fixture(
        "command::supervisor::owner::tests::native::native_owner_fixture",
        "pending-input",
    );
}

#[test]
fn native_producer_exits_and_is_reaped_after_its_fixture_is_killed() {
    run_fixture(
        "command::supervisor::owner::tests::native::native_orphan_fixture",
        "orphan",
    );
}

fn run_fixture(name: &str, mode: &str) {
    let root = crate::fixture::Scratch::created("supervisor-owner");
    let mut child = fixture(&root, name, mode);
    let _guard = Guard::child(&child);
    let deadline = Instant::now() + Duration::from_secs(12);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    };
    let mut errors = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut errors)
        .unwrap();
    assert!(status.success(), "native owner: {status}\n{errors}");
}

fn fixture(root: &Path, name: &str, mode: &str) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env_clear()
        .env("HOME", root)
        .env("OCLANK_OWNER_ROOT", root)
        .env("OCLANK_OWNER_MODE", mode)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

#[test]
fn native_producer_fixture() {
    let Ok(root) = std::env::var("OCLANK_OWNER_PRODUCER") else {
        return;
    };
    let lifetime = std::env::var("OCLANK_OWNER_LIFETIME")
        .unwrap()
        .parse::<u64>()
        .unwrap();
    assert!((1..=12).contains(&lifetime));
    // This PID stays reserved while the watchdog’s own process is alive.
    let pid = rustix::process::getpid();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(lifetime));
        rustix::process::kill_process(pid, Signal::KILL).unwrap();
    });
    let null = fs::File::options().write(true).open("/dev/null").unwrap();
    nix::unistd::dup2(null.as_raw_fd(), 1).unwrap();
    let mut spec = Vec::new();
    io::stdin().read_to_end(&mut spec).unwrap();
    let term = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGTERM, term.clone()).unwrap();
    nix::unistd::close(2).unwrap();
    fs::write(Path::new(&root).join("ready"), b"ready").unwrap();
    loop {
        if term.swap(false, std::sync::atomic::Ordering::Relaxed) {
            fs::write(Path::new(&root).join("term"), b"term").unwrap();
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn native_orphan_fixture() {
    let Ok(root) = std::env::var("OCLANK_OWNER_ROOT") else {
        return;
    };
    let root = Path::new(&root);
    entry::initialize(u32::try_from(nix::unistd::getppid().as_raw()).unwrap()).unwrap();
    let mut child = fixture(
        root,
        "command::supervisor::owner::tests::native::native_owner_fixture",
        "orphan",
    );
    let _guard = Guard::child(&child);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !root.join("ready").exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let pid = Pid::from_raw(i32::try_from(child.id()).unwrap());
    assert!(
        waitid(
            Id::Pid(pid),
            WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT
        )
        .is_ok()
    );
    child.kill().unwrap();
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)),
        Ok(WaitStatus::StillAlive)
    );
    loop {
        match waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)) {
            Ok(WaitStatus::StillAlive) => {}
            Ok(WaitStatus::Signaled(pid, nix::sys::signal::Signal::SIGKILL, false)) => {
                assert!(pid.as_raw() > 0);
                break;
            }
            result => panic!("orphan producer: {result:?}"),
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)),
        Err(Errno::ECHILD)
    );
}
