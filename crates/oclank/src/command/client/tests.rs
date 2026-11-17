use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::sys::wait::{WaitPidFlag, waitpid};
use nix::unistd::Pid;
use oclank_core::record::Exit;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::command::transport::{Completion, Ownership};
use crate::fixture::Scratch;

mod completion;
mod fatal;
mod synthetic;
mod waitability;

use crate::command::fixture_process::{Cleanup, Guard};

fn binary() -> PathBuf {
    // The executable-level integration target builds this sibling of the unit-test directory.
    let current = std::env::current_exe().unwrap();
    assert_eq!(current.parent().unwrap().file_name().unwrap(), "deps");
    let binary = current.parent().unwrap().parent().unwrap().join("oclank");
    assert!(binary.is_file(), "native binary was not built");
    binary
}

pub(in crate::command) fn driver(case: &str) {
    let root = Scratch::created("native-client");
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "command::client::tests::native_client_fixture",
            "--nocapture",
        ])
        .env_clear()
        .env("HOME", root.as_ref())
        .env("OCLANK_CLIENT_ROOT", root.as_ref())
        .env("OCLANK_CLIENT_CASE", case)
        .env("OCLANK_CLIENT_BINARY", binary())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut child = Guard(child);
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "client driver deadline");
        std::thread::sleep(Duration::from_millis(1));
    };
    let mut errors = String::new();
    child
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut errors)
        .unwrap();
    assert!(
        status.success(),
        "client fixture {case}: {status:?}\n{errors}"
    );
}

#[test]
fn native_client_fixture() {
    let Ok(case) = std::env::var("OCLANK_CLIENT_CASE") else {
        return;
    };
    let root = PathBuf::from(std::env::var_os("OCLANK_CLIENT_ROOT").unwrap());
    let executable = PathBuf::from(std::env::var_os("OCLANK_CLIENT_BINARY").unwrap());
    let pid = rustix::process::getpid();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(25));
        rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
    });
    nix::sys::prctl::set_child_subreaper(true).unwrap();
    let _cleanup = Cleanup;
    match case.as_str() {
        "backend" => crate::command::backend::tests::native(&root, &executable),
        "basic" => basic(&root, &executable),
        "cancel-after-exit" => completion::cancelled_after_exit(&root, &executable),
        "large" => large(&root, &executable),
        "failure" => failures(&root, &executable),
        "cancel" => cancel(&root, &executable),
        "timeout" => timeout(&root, &executable),
        "stopped" => stopped(&root, &executable),
        "ignored-chld" | "no-child-wait" => waitability::case(&root, &executable, &case),
        "unreaped-report" | "unreaped-launch" | "unreaped-lost" => {
            fatal::case(&root, &executable, &case);
        }
        "terminal-delay" | "diagnostics" | "stream-failure" | "truncated" | "duplicate"
        | "trailing" | "missing-timeout" | "missing-cancel" => synthetic::case(&root, &case),
        _ => panic!("unknown client fixture"),
    }
    assert_eq!(
        waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)),
        Err(Errno::ECHILD)
    );
}

/// Runs `spec`, returning the account and what the command printed.
fn collect(
    executable: &Path,
    spec: &SandboxSpec<'_>,
    stop: &Stop,
) -> (Result<Account, Failure>, String) {
    let mut printed = Vec::new();
    let account = run(executable, spec, stop, &mut |bytes| {
        printed.extend_from_slice(bytes);
    });
    (account, String::from_utf8_lossy(&printed).into_owned())
}

fn spec<'a>(root: &'a Path, script: &str, timeout_ms: u64) -> SandboxSpec<'a> {
    SandboxSpec {
        lookup: "/bin/sh".into(),
        argv: vec!["original word".into(), "-c".into(), script.into()].into(),
        cwd: root.to_str().unwrap().into(),
        environment: Cow::Owned(BTreeMap::from([
            ("HOME".into(), root.to_str().unwrap().into()),
            ("PATH".into(), "/usr/bin:/bin".into()),
        ])),
        timeout_ms,
        engine_pid: std::process::id(),
    }
}

fn stop(timeout_ms: u64) -> Stop {
    Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_millis(timeout_ms),
    )
}

fn basic(root: &Path, executable: &Path) {
    let began = Instant::now();
    let (account, printed) = collect(
        executable,
        &spec(root, "printf out; printf err >&2; exit 7", 10000),
        &stop(10000),
    );
    let Ok(Account::Report(report)) = account else {
        panic!("native report missing");
    };
    assert_eq!(report.exit, Exit::Code(7));
    assert_eq!(report.completion, Completion::Exited);
    assert_eq!(report.ownership, Ownership::Known);
    assert!(
        ["outerr", "errout"].contains(&printed.as_str()),
        "{printed}"
    );
    assert!(began.elapsed() < Duration::from_secs(5));
}

fn large(root: &Path, executable: &Path) {
    let mut spec = spec(
        root,
        "printf '%s' \"${#LARGE}\"; i=0; while [ \"$i\" -lt 4096 ]; do printf 'a\\377\\000'; printf 'stderr' >&2; i=$((i+1)); done",
        10000,
    );
    let Cow::Owned(ref mut environment) = spec.environment else {
        unreachable!();
    };
    environment.insert("LARGE".into(), "x".repeat(100 * 1024));
    let mut printed = 0;
    let account = run(executable, &spec, &stop(10000), &mut |bytes| {
        printed += bytes.len();
    });
    let Ok(Account::Report(report)) = account else {
        panic!("large spec failed");
    };
    assert_eq!(report.exit, Exit::Code(0));
    assert_eq!(report.stdout.bytes, 6 + 3 * 4096);
    assert_eq!(report.stderr.bytes, 6 * 4096);
    assert_eq!(printed as u64, report.stdout.bytes + report.stderr.bytes);
}

fn failures(root: &Path, executable: &Path) {
    let mut input = spec(root, "exit 0", 10000);
    input.lookup = "/missing-native-client-target".into();
    let (account, printed) = collect(executable, &input, &stop(10000));
    assert!(matches!(
        account,
        Ok(Account::LaunchError(LaunchError { errno: 2, .. }))
    ));
    assert_eq!(printed, "");
    input.engine_pid = 0;
    let (account, _) = collect(executable, &input, &stop(10000));
    assert!(matches!(account, Ok(Account::Lost)));
}

fn cancel(root: &Path, executable: &Path) {
    let stop = stop(10000);
    let token = stop.cancel().clone();
    let ready = root.join("ready");
    let canceller = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !ready.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        token.cancel();
        assert!(ready.exists(), "target never installed its trap");
    });
    let began = Instant::now();
    let (account, _) = collect(
        executable,
        &spec(
            root,
            "trap '' TERM; : > ready; i=0; while [ \"$i\" -lt 600 ]; do sleep .02; i=$((i+1)); done",
            10000,
        ),
        &stop,
    );
    canceller.join().unwrap();
    let Ok(Account::Report(report)) = account else {
        panic!("cancel report missing");
    };
    assert_eq!(report.completion, Completion::Cancelled);
    assert_eq!(report.exit, Exit::Signal(9));
    assert_eq!(report.ownership, Ownership::Known);
    assert!(began.elapsed() >= Duration::from_secs(5));
    assert!(began.elapsed() < Duration::from_secs(9));
}

#[test]
fn native_client_passes_both_streams_on_and_releases_after_supervisor_reap() {
    driver("basic");
}
#[test]
fn native_client_delivers_large_spec_and_passes_both_binary_streams_on() {
    driver("large");
}
#[test]
fn native_client_releases_actual_launch_failure_and_lost_supervisor() {
    driver("failure");
}
#[test]
fn native_client_cancel_releases_a_term_resistant_native_tree() {
    driver("cancel");
}

fn timeout(root: &Path, executable: &Path) {
    let began = Instant::now();
    let (account, _) = collect(
        executable,
        &spec(
            root,
            "trap '' TERM; : > ready; i=0; while [ \"$i\" -lt 600 ]; do sleep .02; i=$((i+1)); done",
            2000,
        ),
        &stop(2000),
    );
    let Ok(Account::Report(report)) = account else {
        panic!("timeout report missing");
    };
    assert!(root.join("ready").exists());
    assert_eq!(report.completion, Completion::TimedOut);
    assert_eq!(report.exit, Exit::Signal(9));
    assert_eq!(report.ownership, Ownership::Known);
    assert!(began.elapsed() >= Duration::from_secs(7));
    assert!(began.elapsed() < Duration::from_secs(11));
}

fn stopped(root: &Path, executable: &Path) {
    let stop = stop(10000);
    stop.cancel().cancel();
    let (account, _) = collect(executable, &spec(root, ": > spawned", 10000), &stop);
    assert!(matches!(account, Err(Failure::Stopped(Stopped::Cancelled))));
    let stop = Stop::new(CancellationToken::new(), Instant::now());
    let (account, _) = collect(executable, &spec(root, ": > spawned", 10000), &stop);
    assert!(matches!(account, Err(Failure::Stopped(Stopped::TimedOut))));
    assert!(!root.join("spawned").exists());
}

#[test]
fn native_client_preserves_native_timeout_and_reaps_before_release() {
    driver("timeout");
}
#[test]
fn native_client_stop_observed_before_spawn_creates_no_child() {
    driver("stopped");
}

#[test]
fn native_client_terminal_does_not_release_before_actual_child_exit() {
    driver("terminal-delay");
}
#[test]
fn native_client_drains_reports_and_diagnostics_without_crossing_streams() {
    driver("diagnostics");
}
#[test]
fn native_client_keeps_the_exit_of_a_command_whose_stream_read_failed() {
    driver("stream-failure");
}
#[test]
fn native_client_truncated_report_keeps_only_received_prefix_and_is_lost() {
    driver("truncated");
}
#[test]
fn native_client_rejects_duplicate_terminal_after_actual_exit() {
    driver("duplicate");
}
#[test]
fn native_client_rejects_partial_trailing_frame_after_actual_exit() {
    driver("trailing");
}

#[test]
fn native_client_actual_report_wait_failure_is_unreaped() {
    driver("unreaped-report");
}
#[test]
fn native_client_actual_launch_error_wait_failure_is_unreaped() {
    driver("unreaped-launch");
}
#[test]
fn native_client_actual_lost_cleanup_wait_failure_is_unreaped() {
    driver("unreaped-lost");
}

#[test]
fn native_client_missing_terminal_expires_after_first_cancel() {
    driver("missing-cancel");
}
#[test]
fn native_client_missing_terminal_expires_after_deadline() {
    driver("missing-timeout");
}

#[test]
fn native_client_ignored_chld_is_waitable_before_spawn() {
    driver("ignored-chld");
}
#[test]
fn native_client_no_child_wait_is_cleared_before_spawn() {
    driver("no-child-wait");
}

#[test]
fn native_client_cancellation_after_supervisor_exit_preserves_buffered_completion() {
    driver("cancel-after-exit");
}
