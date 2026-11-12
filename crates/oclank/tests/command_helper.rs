//! The real Linux command-child helper preserves the execve and descriptor boundary.
#![cfg(test)]
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use command_fds::{CommandFdExt as _, FdMapping};
use oclank_core::record::SessionId;
use serde_json::{Value, json};

#[path = "command_helper/fixture.rs"]
mod fixture;
use fixture::{Scratch, start};

fn spec(root: &Path) -> Value {
    json!({
        "lookup": std::env::current_exe().unwrap(),
        "argv": ["model word", "--exact", "command_child_fixture", "--nocapture"],
        "cwd": root,
        "environment": {"HELPER_FIXTURE_REPORT": root.join("report"), "VALUE": "literal\nvalue", "HOME": root},
        "timeout_ms": 1000,
        "engine_pid": std::process::id(),
    })
}

#[test]
fn command_child_fixture() {
    let Some(report) = std::env::var_os("HELPER_FIXTURE_REPORT") else {
        return;
    };
    let mut byte = [0];
    let facts = json!({
        "argv": std::env::args().collect::<Vec<_>>(),
        "environment": std::env::vars().collect::<BTreeMap<_, _>>(),
        "cwd": std::env::current_dir().unwrap(),
        "stdin_eof": std::io::stdin().read(&mut byte).unwrap() == 0,
        "stdin_target": fs::read_link("/proc/self/fd/0").unwrap(),
        "pid": std::process::id(),
        "pgid": nix::unistd::getpgrp().as_raw(),
        "extra_fds": (3..64).filter(|fd| nix::fcntl::fcntl(*fd, nix::fcntl::FcntlArg::F_GETFD).is_ok()).collect::<Vec<_>>(),
    });
    fs::write(report, serde_json::to_vec(&facts).unwrap()).unwrap();
    std::io::stdout().lock().write_all(&[0, 255]).unwrap();
    std::io::stderr().lock().write_all(b"child stderr").unwrap();
    if let Some(release) = std::env::var_os("HELPER_FIXTURE_RELEASE") {
        wait_until(|| Path::new(&release).exists());
    }
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < deadline, "fixture deadline");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn command_child_closes_inherited_fds_before_reading_and_executes_exact_inputs() {
    let root = Scratch::new();
    let input = spec(&root.0);
    let mut running = start(&root.0);
    let inherited = PathBuf::from(format!("/proc/{}/fd/42", running.child.id()));
    wait_until(|| !inherited.exists());
    assert!(running.child.try_wait().unwrap().is_none());
    running.send(&serde_json::to_vec(&input).unwrap());
    let helper_pid = running.child.id();
    let (output, stderr) = running.output();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stderr, [] as [u8; 0]);
    assert!(output.stdout.windows(2).any(|bytes| bytes == [0, 255]));
    assert_eq!(stderr, b"child stderr");
    let facts: Value = serde_json::from_slice(&fs::read(root.0.join("report")).unwrap()).unwrap();
    assert_eq!(facts["argv"], input["argv"]);
    assert_eq!(facts["environment"], input["environment"]);
    assert_eq!(facts["cwd"], input["cwd"]);
    assert_eq!(facts["stdin_eof"], true);
    assert_eq!(facts["stdin_target"], "/dev/null");
    assert_eq!(facts["pid"], helper_pid);
    assert_eq!(facts["pid"], facts["pgid"]);
    assert_eq!(facts["extra_fds"], json!([]));
    assert!(!root.0.join("config").exists());
}

#[test]
fn command_child_launch_pipe_closes_at_exec_while_the_target_is_still_alive() {
    let root = Scratch::new();
    let mut input = spec(&root.0);
    let release = root.0.join("release");
    input["environment"]["HELPER_FIXTURE_RELEASE"] = json!(release);
    let mut running = start(&root.0);
    running.send(&serde_json::to_vec(&input).unwrap());
    let mut launch = Vec::new();
    running
        .child
        .stderr
        .take()
        .unwrap()
        .read_to_end(&mut launch)
        .unwrap();
    assert_eq!(launch, [] as [u8; 0]);
    wait_until(|| root.0.join("report").exists());
    assert!(running.child.try_wait().unwrap().is_none());
    fs::write(release, b"").unwrap();
    let (output, stderr) = running.output();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stderr, b"child stderr");
}

#[test]
fn command_child_setup_failures_never_execute_the_target() {
    let root = Scratch::new();
    let baseline = spec(&root.0);
    let mut cases = Vec::new();
    cases.push((b"{".to_vec(), [4, 22, 0, 0, 0]));
    let mut second = serde_json::to_vec(&baseline).unwrap();
    second.extend_from_slice(b" {}");
    cases.push((second, [4, 22, 0, 0, 0]));
    for (key, value, expected) in [
        ("cwd", json!(root.0.join("missing")), [7, 2, 0, 0, 0]),
        ("lookup", json!(root.0.join("missing")), [9, 2, 0, 0, 0]),
        ("argv", json!([]), [8, 22, 0, 0, 0]),
        ("cwd", json!("private\0directory"), [7, 22, 0, 0, 0]),
        ("lookup", json!("private\0lookup"), [8, 22, 0, 0, 0]),
        ("environment", json!({"":"value"}), [8, 22, 0, 0, 0]),
        ("argv", json!(["private\0word"]), [8, 22, 0, 0, 0]),
        ("environment", json!({"BAD=NAME":"value"}), [8, 22, 0, 0, 0]),
        (
            "environment",
            json!({"KEY":"private\0value"}),
            [8, 22, 0, 0, 0],
        ),
    ] {
        let mut input = baseline.clone();
        if key == "argv" && value == json!([]) {
            input["lookup"] = json!("/bin/true");
        }
        input[key] = value;
        cases.push((serde_json::to_vec(&input).unwrap(), expected));
    }
    for (bytes, expected) in cases {
        let mut running = start(&root.0);
        running.send(&bytes);
        let (output, stderr) = running.output();
        assert!(!output.status.success(), "{output:?}");
        assert_eq!(output.stderr, expected);
        assert_eq!(output.stdout, [] as [u8; 0]);
        assert_eq!(stderr, [] as [u8; 0]);
        assert!(!root.0.join("report").exists());
    }
}

#[test]
fn command_child_kernel_scripts_work_and_plain_text_never_falls_back_to_a_shell() {
    let root = Scratch::new();
    let script = root.0.join("script");
    fs::write(&script, b"#!/bin/sh\nprintf '%s\\n' \"$0\" \"$1\"\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let mut input = spec(&root.0);
    input["lookup"] = json!(script);
    input["argv"] = json!(["model original", "tail value"]);
    let mut running = start(&root.0);
    running.send(&serde_json::to_vec(&input).unwrap());
    let (output, stderr) = running.output();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        format!("{}\ntail value\n", script.display()).as_bytes()
    );
    assert_eq!(output.stderr, [] as [u8; 0]);
    assert_eq!(stderr, [] as [u8; 0]);
    let alias = root.0.join("script-alias");
    std::os::unix::fs::symlink(&script, &alias).unwrap();
    input["lookup"] = json!(alias);
    let mut running = start(&root.0);
    running.send(&serde_json::to_vec(&input).unwrap());
    let (output, stderr) = running.output();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        format!("{}\ntail value\n", alias.display()).as_bytes()
    );
    assert_eq!(output.stderr, [] as [u8; 0]);
    assert_eq!(stderr, [] as [u8; 0]);
    fs::write(&script, b"printf executed > shell-fallback-marker\n").unwrap();
    let mut running = start(&root.0);
    running.send(&serde_json::to_vec(&input).unwrap());
    let (output, stderr) = running.output();
    assert!(!output.status.success());
    assert_eq!(output.stderr, [9, 8, 0, 0, 0]);
    assert_eq!(output.stdout, [] as [u8; 0]);
    assert_eq!(stderr, [] as [u8; 0]);
    assert!(!root.0.join("shell-fallback-marker").exists());
}

#[test]
fn command_child_spec_read_failure_preserves_the_native_errno() {
    let root = Scratch::new();
    let input = File::create(root.0.join("write-only-input")).unwrap();
    let running = fixture::start_with_input(&root.0, Stdio::from(input));
    let (output, stderr) = running.output();
    assert!(!output.status.success());
    assert_eq!(output.stderr, [4, 9, 0, 0, 0]);
    assert_eq!(output.stdout, [] as [u8; 0]);
    assert_eq!(stderr, [] as [u8; 0]);
    assert!(!root.0.join("report").exists());
}

#[test]
fn command_child_restores_default_sigpipe_in_a_non_rust_target() {
    let root = Scratch::new();
    let mut input = spec(&root.0);
    input["lookup"] = json!("/bin/sh");
    input["argv"] = json!(["model original", "-c", "kill -PIPE $$; printf survived"]);
    input["environment"] = json!({"HOME": root.0});
    let mut running = start(&root.0);
    running.send(&serde_json::to_vec(&input).unwrap());
    let (output, stderr) = running.output();
    assert_eq!(output.status.signal(), Some(libc::SIGPIPE), "{output:?}");
    assert_eq!(output.stdout, [] as [u8; 0]);
    assert_eq!(output.stderr, [] as [u8; 0]);
    assert_eq!(stderr, [] as [u8; 0]);
}

#[test]
fn command_child_exec_failure_with_closed_launch_reader_exits_two() {
    let root = Scratch::new();
    let mut input = spec(&root.0);
    input["lookup"] = json!(root.0.join("missing"));
    let mut running = start(&root.0);
    drop(running.child.stderr.take().unwrap());
    running.send(&serde_json::to_vec(&input).unwrap());
    let (output, stderr) = running.output();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(output.stdout, [] as [u8; 0]);
    assert_eq!(output.stderr, [] as [u8; 0]);
    assert_eq!(stderr, [] as [u8; 0]);
}
