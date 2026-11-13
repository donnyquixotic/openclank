use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
use nix::unistd::{Pid, getpid, getppid};
use serde_json::{Value, json};

use super::cases::until;
use super::fixture::{Cleanup, Running};

fn child(root: &Path, role: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "supervisor_command_fixture", "--nocapture"])
        .env_clear()
        .env("HOME", root)
        .env("OCLANK_COMMAND_ROLE", role)
        .env("OCLANK_COMMAND_ROOT", root)
        .stdin(Stdio::null());
    command
}

#[expect(
    clippy::zombie_processes,
    reason = "The intermediaries leave their children for the dedicated subreaper to adopt and reap."
)]
pub(super) fn command_role(role: &str, root: &Path) {
    match role {
        "forker" => {
            let _orphan = child(root, "middle").spawn().unwrap();
            until(Duration::from_secs(5), || root.join("leaf").exists());
            let leaf: Value =
                serde_json::from_slice(&fs::read(root.join("leaf")).unwrap()).unwrap();
            let pid = leaf["pid"].as_u64().unwrap();
            until(Duration::from_secs(5), || parent(pid) == getppid().as_raw());
            fs::write(root.join("adopted"), b"ready").unwrap();
            until(Duration::from_secs(10), || root.join("release").exists());
        }
        "middle" => {
            let _orphan = child(root, "leaf").spawn().unwrap();
        }
        "leaf" => {
            nix::unistd::setsid().unwrap();
            let term = Arc::new(AtomicBool::new(false));
            signal_hook::flag::register(signal_hook::consts::SIGTERM, Arc::clone(&term)).unwrap();
            rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::TERM)
                .unwrap();
            until(Duration::from_secs(2), || term.load(Ordering::SeqCst));
            fs::write(
                root.join("leaf.tmp"),
                serde_json::to_vec(&json!({
                    "pid":std::process::id(),"pgid":nix::unistd::getpgrp().as_raw(),
                    "sid":nix::unistd::getsid(None).unwrap().as_raw(),"term_seen":true
                }))
                .unwrap(),
            )
            .unwrap();
            fs::rename(root.join("leaf.tmp"), root.join("leaf")).unwrap();
            std::thread::sleep(Duration::from_secs(12));
        }
        _ => panic!("unknown tree role"),
    }
}

fn parent(pid: u64) -> i32 {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    stat.rsplit_once(')')
        .unwrap()
        .1
        .split_ascii_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap()
}

pub(super) fn detached(root: &Path, mode: &str) {
    let mut running = Running::start(root);
    let supervisor = running.child.id();
    running.send_test(
        root,
        "forker",
        if mode == "detached-timeout" {
            2000
        } else {
            10000
        },
    );
    running.wait_until(|running| {
        root.join("adopted").exists() && running.frames().iter().any(|(tag, _)| *tag == 2)
    });
    let leaf: Value = serde_json::from_slice(&fs::read(root.join("leaf")).unwrap()).unwrap();
    let pid = leaf["pid"].as_u64().unwrap();
    assert_eq!(leaf["pid"], leaf["pgid"]);
    assert_eq!(leaf["pid"], leaf["sid"]);
    assert_eq!(leaf["term_seen"], true);
    assert_eq!(u32::try_from(parent(pid)).unwrap(), supervisor);
    let started: Value = serde_json::from_slice(&running.frames()[1].1).unwrap();
    assert_ne!(leaf["pgid"], started["pgid"]);
    let beginning = Instant::now();
    let completion = match mode {
        "detached" => {
            fs::write(root.join("release"), b"go").unwrap();
            "exited"
        }
        "detached-cancel" => {
            running.control(&[1, 0, 0, 0, 1]);
            "cancelled"
        }
        "detached-timeout" => "timed_out",
        _ => panic!("unknown detached mode"),
    };
    let frames = running.finish();
    assert!(beginning.elapsed() < Duration::from_secs(5));
    let report: Value = serde_json::from_slice(&frames.last().unwrap().1).unwrap();
    assert_eq!(report["ownership"], "known");
    assert_eq!(report["completion"], completion);
    assert_eq!(
        report["exit"],
        if mode == "detached" {
            json!({"code":0})
        } else {
            json!({"signal":15})
        }
    );
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
    assert_eq!(
        waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)),
        Err(Errno::ECHILD)
    );
}

pub(super) fn engine(root: &Path) {
    let mut running = Running::start(root);
    running.send_test(root, "term", 10000);
    running.wait_until(|running| {
        root.join("ready").exists() && running.frames().iter().any(|(tag, _)| *tag == 2)
    });
    fs::write(root.join("supervisor"), running.child.id().to_string()).unwrap();
    running.leave_for_parent_death();
}

pub(super) fn parent_death(root: &Path) {
    let mut engine = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "supervisor_driver_fixture", "--nocapture"])
        .env_clear()
        .env("HOME", root)
        .env("OCLANK_DRIVER_CASE", "parent-engine")
        .env("OCLANK_DRIVER_ROOT", root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    until(Duration::from_secs(5), || {
        engine.try_wait().unwrap().is_some()
    });
    assert!(engine.wait().unwrap().success());
    let raw = fs::read_to_string(root.join("supervisor"))
        .unwrap()
        .parse::<i32>()
        .unwrap();
    until(Duration::from_secs(5), || {
        match waitpid(Pid::from_raw(raw), Some(WaitPidFlag::WNOHANG)).unwrap() {
            WaitStatus::StillAlive => false,
            WaitStatus::Signaled(pid, signal, false) => {
                assert_eq!(pid.as_raw(), raw);
                assert_eq!(signal, nix::sys::signal::Signal::SIGKILL);
                true
            }
            other => panic!("parent-death status: {other:?}"),
        }
    });
    let pid = fs::read_to_string(root.join("ready"))
        .unwrap()
        .parse::<u64>()
        .unwrap();
    assert_eq!(parent(pid), getpid().as_raw());
    drop(Cleanup);
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
    assert_eq!(
        waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)),
        Err(Errno::ECHILD)
    );
}

pub(super) fn parent_mismatch(root: &Path) {
    let mut running = Running::start(root);
    running.send_value(&json!({"lookup":"/bin/true","argv":["true"],"cwd":root,"environment":{"HOME":root},"timeout_ms":1000,"engine_pid":std::process::id()+1}));
    assert_eq!(running.lost(), [] as [(u8, Vec<u8>); 0]);
}
