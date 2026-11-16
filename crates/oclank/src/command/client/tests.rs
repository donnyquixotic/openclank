use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::sys::wait::{WaitPidFlag, waitpid};
use nix::unistd::Pid;
use oclank_core::record::{Exit, Layout, NewSession, Ownership, SessionId, Writer};
use oclank_core::redact::Redactor;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::fixture::{KEY, Scratch};

mod completion;
mod fatal;
mod publication;
mod synthetic;
mod terminal;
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

pub(crate) fn driver(case: &str) {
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
        "step-readonly-startup" => {
            crate::command::backend::tests::steps::read_only_startup(&root, &executable);
        }
        mode if mode.starts_with("step-") => {
            crate::command::backend::tests::steps::native(&root, &executable, mode);
        }
        "backend" => crate::command::backend::tests::native(&root, &executable),
        "script-oracle"
        | "script-stops"
        | "script-screening"
        | "script-screening-non-utf8"
        | "script-screening-protected" => {
            crate::command::backend::tests::script::native(&root, &executable, &case);
        }
        "basic" => basic(&root, &executable),
        "cancel-after-exit" => completion::cancelled_after_exit(&root, &executable),
        "large" => large(&root, &executable),
        "failure" => failures(&root, &executable),
        "cancel" => cancel(&root, &executable),
        "timeout" => timeout(&root, &executable),
        "git-terminal" => terminal::native(&root, &executable),
        "git-detached-tree" => terminal::cancel_tree(&root, &executable),
        "git-detached-lost" => terminal::lost(&root, &executable),
        "git-query-native" | "git-query-stops" | "git-query-release" => {
            crate::git::query_fixture(&root, &executable, &case);
        }
        "stopped" => stopped(&root, &executable),
        "rejected" => rejected(&root, &executable),
        "publication" => publication::case(&root, &executable),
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

fn writer(root: &Path) -> (Writer, Layout) {
    let mut redactor = Redactor::new();
    redactor.add_known_value(KEY).unwrap();
    let id = SessionId::generate();
    let layout = Layout::new(root.join("records").join(id.to_string()));
    let writer = Writer::create(
        Arc::new(crate::store::FileSystem),
        Arc::new(redactor),
        layout.clone(),
        NewSession {
            id,
            repository: root.to_str().unwrap().into(),
            worktree: root.to_str().unwrap().into(),
            git: None,
            branch: None,
            parent: None,
        },
    )
    .unwrap();
    (writer, layout)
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
        terminal: crate::command::transport::Terminal::Inherited,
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
    fs::write(root.join("secret"), KEY).unwrap();
    let (writer, layout) = writer(root);
    let context = writer.capture_context();
    let mut identity = None;
    let result = run(
        executable,
        &spec(
            root,
            "printf out; cat secret; printf err >&2; exit 7",
            10000,
        ),
        &context,
        &stop(10000),
        |supervisor, command| {
            assert_ne!(supervisor.pid, command.pid);
            assert_eq!(command.pid, command.pgid);
            assert_eq!(fs::read_dir(layout.payloads()).unwrap().count(), 0);
            identity = Some(supervisor);
            true
        },
    )
    .unwrap();
    let (account, stdout, stderr, duration) = result.into_parts();
    let Account::Report { pgid, report } = account else {
        panic!("native report missing");
    };
    assert_eq!(report.exit, Exit::Code(7));
    assert_eq!(report.completion, Completion::Exited);
    assert_eq!(report.ownership, Ownership::Known);
    assert!(pgid > 0);
    let stdout = stdout.unwrap();
    let stderr = stderr.unwrap();
    assert!(stdout.matches_context(&context));
    assert!(stderr.matches_context(&context));
    assert_eq!(
        stdout.info().bytes_total,
        u64::try_from(3 + KEY.len()).unwrap()
    );
    assert!(!stdout.info().inline.text.contains(KEY));
    assert!(!stdout.info().retained.text.contains(KEY));
    assert_eq!(stderr.info().inline.text, "err");
    assert_eq!(stderr.info().bytes_total, 3);
    assert_eq!(fs::read_dir(layout.payloads()).unwrap().count(), 0);
    assert!(identity.is_some());
    assert!(duration < Duration::from_secs(5));
}

fn large(root: &Path, executable: &Path) {
    let (writer, _) = writer(root);
    let context = writer.capture_context();
    let mut spec = spec(
        root,
        "printf '%s' \"${#LARGE}\"; i=0; while [ \"$i\" -lt 4096 ]; do printf 'a\\377\\000'; printf 'stderr' >&2; i=$((i+1)); done",
        10000,
    );
    let Cow::Owned(ref mut environment) = spec.environment else {
        unreachable!();
    };
    environment.insert("LARGE".into(), "x".repeat(100 * 1024));
    let result = run(executable, &spec, &context, &stop(10000), |_, _| true).unwrap();
    let (account, stdout, stderr, _) = result.into_parts();
    let Account::Report { report, .. } = account else {
        panic!("large spec failed");
    };
    assert_eq!(report.exit, Exit::Code(0));
    assert_eq!(report.stdout.bytes, 6 + 3 * 4096);
    assert_eq!(report.stderr.bytes, 6 * 4096);
    let stdout = stdout.unwrap();
    let stderr = stderr.unwrap();
    assert!(stdout.info().replaced);
    assert!(stdout.info().inline.omitted_bytes > 0);
    assert!(stdout.info().inline.text.starts_with("102400"));
    assert_eq!(stdout.info().bytes_total, report.stdout.bytes);
    assert_eq!(stderr.info().bytes_total, report.stderr.bytes);
    assert!(!stdout.info().failed && !stderr.info().failed);
}

fn failures(root: &Path, executable: &Path) {
    let (writer, _) = writer(root);
    let context = writer.capture_context();
    let mut input = spec(root, "exit 0", 10000);
    input.lookup = "/missing-native-client-target".into();
    let result = run(executable, &input, &context, &stop(10000), |_, _| {
        panic!("failed target started")
    })
    .unwrap();
    let (account, stdout, stderr, _) = result.into_parts();
    assert!(matches!(
        account,
        Account::LaunchError(LaunchError { errno: 2, .. })
    ));
    assert_eq!(stdout.unwrap().info().bytes_total, 0);
    assert_eq!(stderr.unwrap().info().bytes_total, 0);
    input.engine_pid = 0;
    let result = run(executable, &input, &context, &stop(10000), |_, _| {
        panic!("wrong parent started")
    })
    .unwrap();
    let (account, stdout, stderr, _) = result.into_parts();
    assert!(matches!(
        account,
        Account::Lost {
            pgid: None,
            completion: Completion::Exited
        }
    ));
    assert!(stdout.unwrap().info().failed);
    assert!(stderr.unwrap().info().failed);
}

fn cancel(root: &Path, executable: &Path) {
    let (writer, _) = writer(root);
    let context = writer.capture_context();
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
    let result = run(executable, &spec(root, "trap '' TERM; : > ready; i=0; while [ \"$i\" -lt 600 ]; do sleep .02; i=$((i+1)); done", 10000), &context, &stop, |_, _| true).unwrap();
    canceller.join().unwrap();
    let (account, _, _, duration) = result.into_parts();
    let Account::Report { report, .. } = account else {
        panic!("cancel report missing");
    };
    assert_eq!(report.completion, Completion::Cancelled);
    assert_eq!(report.exit, Exit::Signal(9));
    assert_eq!(report.ownership, Ownership::Known);
    assert!(duration >= Duration::from_secs(5));
    assert!(duration < Duration::from_secs(9));
}

#[test]
fn native_client_collects_writer_screened_streams_only_after_supervisor_reap() {
    driver("basic");
}
#[test]
fn native_client_delivers_large_spec_and_collects_both_binary_streams() {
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
    let (writer, _) = writer(root);
    let context = writer.capture_context();
    let result = run(executable, &spec(root, "trap '' TERM; : > ready; i=0; while [ \"$i\" -lt 600 ]; do sleep .02; i=$((i+1)); done", 2000), &context, &stop(2000), |_, _| true).unwrap();
    let (account, _, _, duration) = result.into_parts();
    let Account::Report { report, .. } = account else {
        panic!("timeout report missing");
    };
    assert!(root.join("ready").exists());
    assert_eq!(report.completion, Completion::TimedOut);
    assert_eq!(report.exit, Exit::Signal(9));
    assert_eq!(report.ownership, Ownership::Known);
    assert!(duration >= Duration::from_secs(7));
    assert!(duration < Duration::from_secs(11));
}

fn stopped(root: &Path, executable: &Path) {
    let (writer, layout) = writer(root);
    let context = writer.capture_context();
    let stop = stop(10000);
    stop.cancel().cancel();
    let result = run(
        executable,
        &spec(root, ": > spawned", 10000),
        &context,
        &stop,
        |_, _| panic!("cancelled operation spawned"),
    );
    assert!(matches!(result, Err(Failure::Stopped(Stopped::Cancelled))));
    let stop = Stop::new(CancellationToken::new(), Instant::now());
    let result = run(
        executable,
        &spec(root, ": > spawned", 10000),
        &context,
        &stop,
        |_, _| panic!("expired operation spawned"),
    );
    assert!(matches!(result, Err(Failure::Stopped(Stopped::TimedOut))));
    assert!(!root.join("spawned").exists());
    assert_eq!(fs::read_dir(layout.payloads()).unwrap().count(), 0);
}

fn rejected(root: &Path, executable: &Path) {
    let (writer, layout) = writer(root);
    let context = writer.capture_context();
    let began = Instant::now();
    let result = run(
        executable,
        &spec(
            root,
            "trap '' TERM; : > ready; printf prefix; i=0; while [ \"$i\" -lt 600 ]; do sleep .02; i=$((i+1)); done",
            10000,
        ),
        &context,
        &stop(10000),
        |_, _| {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !root.join("ready").exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(root.join("ready").exists());
            false
        },
    );
    assert!(matches!(result, Err(Failure::StartedRejected)));
    assert!(began.elapsed() >= Duration::from_secs(5));
    assert_eq!(fs::read_dir(layout.payloads()).unwrap().count(), 0);
}

#[test]
fn native_client_preserves_native_timeout_and_reaps_before_release() {
    driver("timeout");
}
#[test]
fn native_client_stop_observed_before_spawn_creates_no_child_or_capture() {
    driver("stopped");
}
#[test]
fn native_client_rejected_started_cleans_and_discards_capture() {
    driver("rejected");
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
fn native_client_preserves_partition_screening_read_failure_and_actual_exit() {
    driver("stream-failure");
}
#[test]
fn native_client_truncated_report_keeps_only_received_prefix_with_unknown_ownership() {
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
fn native_client_publication_failure_preserves_actual_execution_status() {
    driver("publication");
}

#[test]
fn native_client_actual_report_wait_failure_discards_capture() {
    driver("unreaped-report");
}
#[test]
fn native_client_actual_launch_error_wait_failure_discards_capture() {
    driver("unreaped-launch");
}
#[test]
fn native_client_actual_lost_cleanup_wait_failure_discards_capture() {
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
