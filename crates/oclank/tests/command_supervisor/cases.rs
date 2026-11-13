use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::sys::wait::{WaitPidFlag, waitpid};
use nix::unistd::Pid;
use serde_json::{Value, json};

use super::fixture::Running;

#[track_caller]
pub(super) fn until(timeout: Duration, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !ready() {
        assert!(Instant::now() < deadline, "native fixture deadline");
        std::thread::sleep(Duration::from_millis(1));
    }
}

pub(super) fn bytes(frames: &[(u8, Vec<u8>)], tag: u8) -> Vec<u8> {
    frames
        .iter()
        .filter(|(kind, _)| *kind == tag)
        .flat_map(|(_, bytes)| bytes.iter().copied())
        .collect()
}

fn terminal(frames: &[(u8, Vec<u8>)]) -> Value {
    assert_eq!(frames.last().unwrap().0, 6);
    serde_json::from_slice(&frames.last().unwrap().1).unwrap()
}

pub(super) fn failure(root: &Path) {
    let path = root.join("no-shebang");
    fs::write(&path, b"printf should-not-run").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    for (lookup, errno) in [(root.join("missing"), libc::ENOENT), (path, libc::ENOEXEC)] {
        let mut running = Running::start(root);
        running.send(lookup.to_str().unwrap(), &["original argv"], 10000, root);
        let frames = running.finish();
        assert_eq!(
            frames.iter().map(|(tag, _)| *tag).collect::<Vec<_>>(),
            [1, 5]
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&frames[1].1).unwrap(),
            json!({"step":9,"errno":errno})
        );
    }
    let script = root.join("kernel-script");
    fs::write(&script, b"#!/bin/sh\nprintf kernel;exit 4\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let mut running = Running::start(root);
    running.send(script.to_str().unwrap(), &["model word"], 10000, root);
    let frames = running.finish();
    assert_eq!(bytes(&frames, 3), b"kernel");
    assert_eq!(terminal(&frames)["exit"], json!({"code":4}));
}

pub(super) fn flood(root: &Path) {
    let mut running = Running::start(root);
    running.send_test(root, "flood", 10000);
    let frames = running.finish();
    let stdout = bytes(&frames, 3);
    let stderr = bytes(&frames, 4);
    let expected = super::target::stdout_bytes();
    assert!(
        stdout
            .windows(expected.len())
            .any(|bytes| bytes == expected)
    );
    assert_eq!(stderr, super::target::stderr_bytes());
    let report = terminal(&frames);
    assert_eq!(report["stdout"]["bytes"], stdout.len());
    assert_eq!(report["stderr"]["bytes"], stderr.len());
    assert_eq!(report["exit"], json!({"code":0}));
    assert_eq!(report["ownership"], "known");
}

pub(super) fn facts(root: &Path) {
    let mut running = Running::start(root);
    let supervisor = running.child.id();
    running.send_test(root, "facts", 10000);
    running.wait_until(|running| {
        root.join("facts").exists() && running.frames().iter().any(|(tag, _)| *tag == 2)
    });
    let facts: Value = serde_json::from_slice(&fs::read(root.join("facts")).unwrap()).unwrap();
    assert_eq!(
        facts["argv"],
        json!([
            "model word",
            "--exact",
            "supervisor_command_fixture",
            "--nocapture"
        ])
    );
    assert_eq!(
        facts["environment"],
        json!({"HOME":root,"PATH":"/usr/bin:/bin","OCLANK_COMMAND_ROLE":"facts","OCLANK_COMMAND_ROOT":root,"VALUE":"literal\nvalue"})
    );
    assert_eq!(facts["cwd"], json!(root));
    assert_eq!(facts["stdin_eof"], true);
    assert_eq!(facts["stdin_target"], "/dev/null");
    assert_eq!(facts["extra_fds"], json!([]));
    let started: Value = serde_json::from_slice(&running.frames()[1].1).unwrap();
    assert_eq!(facts["pid"], started["pid"]);
    assert_eq!(facts["pgid"], started["pgid"]);
    assert_ne!(facts["pid"], supervisor);
    assert!(!Path::new(&format!("/proc/{supervisor}/fd/0")).exists());
    fs::write(root.join("release"), b"go").unwrap();
    assert_eq!(terminal(&running.finish())["ownership"], "known");
}

pub(super) fn stopping(root: &Path, cause: &str) {
    let mut running = Running::start(root);
    running.send_test(
        root,
        "flood-hold",
        if cause == "timeout" { 250 } else { 10000 },
    );
    running.wait_until(|running| {
        root.join("ready").exists() && running.frames().iter().any(|(tag, _)| *tag == 2)
    });
    let pid = fs::read_to_string(root.join("ready"))
        .unwrap()
        .parse::<u32>()
        .unwrap();
    let beginning = Instant::now();
    match cause {
        "cancel" => {
            running.control(&[1, 0]);
            std::thread::sleep(Duration::from_millis(30));
            assert!(!root.join("term-seen").exists());
            running.control(&[0, 0, 1]);
        }
        "eof" => running.close_control(),
        "timeout" => {}
        _ => panic!("unknown stop cause"),
    }
    until(Duration::from_secs(2), || root.join("term-seen").exists());
    assert!(Path::new(&format!("/proc/{pid}")).exists());
    if cause == "cancel" {
        std::thread::sleep(Duration::from_secs(1));
        running.control(&[1, 0, 0, 0, 1]);
        std::thread::sleep(Duration::from_secs(2));
        running.control(&[1, 0, 0, 0, 1]);
    }
    let remaining = Duration::from_millis(7500).saturating_sub(beginning.elapsed());
    until(remaining, || !Path::new(&format!("/proc/{pid}")).exists());
    assert!(beginning.elapsed() >= Duration::from_millis(4900));
    assert!(beginning.elapsed() < Duration::from_millis(7500));
    let frames = running.finish();
    let report = terminal(&frames);
    assert_eq!(report["exit"], json!({"signal":9}));
    assert_eq!(report["ownership"], "known");
    assert_eq!(
        report["completion"],
        if cause == "timeout" {
            "timed_out"
        } else {
            "cancelled"
        }
    );
    for (tag, name) in [(3, "stdout"), (4, "stderr")] {
        assert_eq!(report[name]["bytes"], bytes(&frames, tag).len());
        assert_eq!(report[name]["input_failed"], false);
    }
}

pub(super) fn malformed(root: &Path) {
    let mut running = Running::start(root);
    running.send_test(root, "term", 10000);
    running.wait_until(|running| {
        root.join("ready").exists() && running.frames().iter().any(|(tag, _)| *tag == 2)
    });
    running.control(&[1, 0, 0, 0, 99]);
    let frames = running.lost();
    assert_eq!(frames[0].0, 1);
    assert_eq!(frames[1].0, 2);
    assert_eq!(
        waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)),
        Err(Errno::ECHILD)
    );
}
