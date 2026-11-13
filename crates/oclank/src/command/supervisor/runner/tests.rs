use std::borrow::Cow;
use std::fs::{self, File};
use std::io::{Cursor, Read as _, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::PermissionsExt as _;
use std::process::{Command, Stdio};

use command_fds::{CommandFdExt as _, FdMapping};
use nix::errno::Errno;
use nix::sys::wait::{WaitPidFlag, waitpid};
use nix::unistd::Pid;
use serde_json::{Value, json};

use super::*;
use crate::command::supervisor::contain;

mod cases;
#[path = "../../../../tests/command_supervisor/process.rs"]
mod process;

const FIXTURE: &str = "command::supervisor::runner::tests::native_runner_fault_fixture";

struct Restore(File);

impl Restore {
    fn now(&self) {
        nix::unistd::dup2(self.0.as_raw_fd(), 1).unwrap();
    }
}
impl Drop for Restore {
    fn drop(&mut self) {
        self.now();
    }
}

#[test]
fn native_runner_fault_fixture() {
    let Ok(mode) = std::env::var("OCLANK_RUNNER_MODE") else {
        return;
    };
    let root = std::env::var_os("OCLANK_RUNNER_ROOT").unwrap();
    let root = Path::new(&root);
    let restore = Restore(File::open("/dev/null").unwrap());
    nix::unistd::dup2(4, 1).unwrap();
    nix::unistd::close(4).unwrap();
    entry::initialize(u32::try_from(nix::unistd::getppid().as_raw()).unwrap()).unwrap();
    let _cleanup = process::Cleanup;
    let script = root.join("helper");
    fs::write(&script, cases::script(&mode, root)).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let large = matches!(
        mode.as_str(),
        "spec-failure"
            | "delivery-cancel"
            | "delivery-timeout"
            | "early-launch-error"
            | "early-launch-unknown"
    );
    let spec = SandboxSpec {
        lookup: "/bin/true".into(),
        argv: vec!["true".to_owned()].into(),
        cwd: root.to_str().unwrap().to_owned().into(),
        environment: Cow::Owned(std::collections::BTreeMap::from([(
            "HOME".to_owned(),
            if large {
                "x".repeat(1_048_576)
            } else {
                root.to_str().unwrap().to_owned()
            },
        )])),
        timeout_ms: if mode == "delivery-timeout" {
            100
        } else {
            10000
        },
        engine_pid: u32::try_from(nix::unistd::getppid().as_raw()).unwrap(),
    };
    let mut runner = Runner::new(spec, &script).unwrap();
    let pid = runner.owner.process_mut().child.id();
    cases::prepare(&mut runner, &mode, root);
    let beginning = Instant::now();
    let mut calls = 0;
    let result = runner.execute(|| {
        calls += 1;
        if matches!(
            mode.as_str(),
            "report-unknown" | "launch-unknown" | "early-launch-unknown"
        ) && calls == 1
        {
            Err(ContainmentError::Kill(Errno::EPERM))
        } else {
            contain::contain_descendants()
        }
    });
    restore.now();
    verify_failure(&mode, &result);
    let state = match result {
        Ok(()) => json!({"result":"ok"}),
        Err(failure) => {
            json!({"result":"lost","cause":failure.cause.to_string(),"cleanup":failure.cleanup.to_string()})
        }
    };
    let native_empty = waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)) == Err(Errno::ECHILD);
    let facts = json!({"state":state,"elapsed_ms":beginning.elapsed().as_millis(),"command_reaped":runner.owner.status().is_some(),
        "pid_gone":!Path::new(&format!("/proc/{pid}")).exists(),"native_empty":native_empty,"containment_calls":calls,
        "report_produced":root.join("out-produced").exists()});
    drop(process::Cleanup);
    assert_eq!(
        waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)),
        Err(Errno::ECHILD)
    );
    fs::write(root.join("result"), serde_json::to_vec(&facts).unwrap()).unwrap();
}

fn verify_failure(mode: &str, result: &Result<(), Failure>) {
    let expected = match mode {
        "spec-failure" | "early-launch-unknown" => matches!(
            result,
            Err(Failure {
                cause: Cause::Io(Stage::SpecDelivery, _),
                ..
            })
        ),
        "launch-failure" => matches!(
            result,
            Err(Failure {
                cause: Cause::Io(Stage::Launch, _),
                ..
            })
        ),
        "control-failure" => matches!(
            result,
            Err(Failure {
                cause: Cause::Io(Stage::Control, _),
                ..
            })
        ),
        "report-failure" => matches!(
            result,
            Err(Failure {
                cause: Cause::Io(Stage::Report, _),
                ..
            })
        ),
        "launch-malformed" => matches!(
            result,
            Err(Failure {
                cause: Cause::Protocol(Protocol::Launch),
                ..
            })
        ),
        _ => return,
    };
    assert!(expected, "{mode}: {result:?}");
}

fn started(bytes: &[u8]) -> bool {
    let mut cursor = Cursor::new(bytes);
    loop {
        match transport::read_report(&mut cursor) {
            Ok(Some(ReportFrame::Started(_))) => return true,
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => return false,
        }
    }
}

fn fixture(mode: &str) -> (Value, Vec<ReportFrame<'static>>) {
    let root = crate::fixture::Scratch::created("native-runner-fault");
    let (control_read, control_write) = nix::unistd::pipe2(nix::fcntl::OFlag::O_CLOEXEC).unwrap();
    let (report_read, report_write) = nix::unistd::pipe2(nix::fcntl::OFlag::O_CLOEXEC).unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", FIXTURE, "--nocapture"])
        .env_clear()
        .env("HOME", &*root)
        .env("OCLANK_RUNNER_MODE", mode)
        .env("OCLANK_RUNNER_ROOT", &*root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .fd_mappings(vec![
            FdMapping {
                parent_fd: control_read,
                child_fd: 3,
            },
            FdMapping {
                parent_fd: report_write,
                child_fd: 4,
            },
        ])
        .unwrap();
    let child = command.spawn().unwrap();
    drop(command);
    let mut child = process::Guard(child);
    let report = File::from(report_read);
    crate::command::supervisor::io::prepare(&report).unwrap();
    let mut report = Some(report);
    let mut control = File::from(control_write);
    let mut bytes = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut action = false;
    let status = loop {
        if let Some(reader) = &mut report {
            let mut part = [0; 4096];
            match reader.read(&mut part) {
                Ok(count) => bytes.extend_from_slice(&part[..count]),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {}
                Err(error) => panic!("report read: {error}"),
            }
        }
        if !action && mode == "delivery-cancel" && root.join("ready").exists() {
            control.write_all(&[1, 0, 0, 0, 1]).unwrap();
            action = true;
        }
        if !action && mode == "report-failure" && started(&bytes) {
            report = None;
            fs::write(root.join("out-go"), b"go").unwrap();
            action = true;
        }
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "runner fixture deadline: {mode}");
        std::thread::sleep(Duration::from_millis(1));
    };
    if let Some(mut reader) = report {
        reader.read_to_end(&mut bytes).unwrap();
    }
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
        "runner fixture {mode}: {status:?}\n{errors}"
    );
    if mode == "report-failure" {
        assert!(action, "report reader was not closed");
    }
    let state = serde_json::from_slice(&fs::read(root.join("result")).unwrap()).unwrap();
    let mut cursor = Cursor::new(bytes);
    let mut frames = Vec::new();
    while let Some(frame) = transport::read_report(&mut cursor).unwrap() {
        frames.push(frame);
    }
    (state, frames)
}

#[test]
fn source_read_failure_preserves_execution_status_and_other_stream() {
    let (state, frames) = fixture("source-failure");
    assert_eq!(state["state"]["result"], "ok");
    assert_eq!(state["native_empty"], true);
    let Some(ReportFrame::Report(report)) = frames.last() else {
        panic!("missing report");
    };
    assert_eq!(report.exit, Exit::Code(7));
    assert_eq!(report.ownership, Ownership::Known);
    let stderr: Vec<_> = frames
        .iter()
        .filter_map(|frame| match frame {
            ReportFrame::Stderr(bytes) => Some(bytes.as_ref()),
            _ => None,
        })
        .flatten()
        .copied()
        .collect();
    assert_eq!(stderr, b"err");
    assert!(
        !frames
            .iter()
            .any(|frame| matches!(frame, ReportFrame::Stdout(_)))
    );
    assert_eq!(
        report.stdout,
        transport::StreamReport {
            bytes: 0,
            input_failed: true
        }
    );
    assert_eq!(
        report.stderr,
        transport::StreamReport {
            bytes: 3,
            input_failed: false
        }
    );
}

#[test]
fn early_helper_failure_survives_spec_delivery_broken_pipe() {
    let (state, frames) = fixture("early-launch-error");
    assert_eq!(state["state"]["result"], "ok");
    assert_eq!(frames.len(), 2);
    assert!(matches!(frames[0], ReportFrame::Identity(_)));
    assert!(matches!(
        frames[1],
        ReportFrame::LaunchError(LaunchError { step: 9, errno: 2 })
    ));
    assert_eq!(state["native_empty"], true);
}

#[test]
fn native_postspawn_io_failures_cleanup_before_lost_return() {
    for mode in [
        "spec-failure",
        "launch-failure",
        "launch-malformed",
        "control-failure",
        "report-failure",
    ] {
        let (state, frames) = fixture(mode);
        assert_eq!(state["state"]["result"], "lost", "{mode}");
        assert_eq!(state["state"]["cleanup"], "empty", "{mode}");
        assert_eq!(state["command_reaped"], true, "{mode}");
        assert_eq!(state["pid_gone"], true, "{mode}");
        assert_eq!(state["native_empty"], true, "{mode}");
        if mode == "report-failure" {
            assert_eq!(state["report_produced"], true);
        }
        if mode == "launch-malformed" {
            assert!(
                !frames
                    .iter()
                    .any(|frame| matches!(frame, ReportFrame::Started(_)))
            );
        }
        assert!(
            !frames
                .iter()
                .any(|frame| matches!(frame, ReportFrame::Report(_) | ReportFrame::LaunchError(_)))
        );
    }
}

#[test]
fn cancellation_and_timeout_service_partial_helper_spec_delivery() {
    for mode in ["delivery-cancel", "delivery-timeout"] {
        let (state, frames) = fixture(mode);
        assert_eq!(state["state"]["result"], "lost");
        assert_eq!(state["state"]["cleanup"], "empty");
        assert_eq!(state["native_empty"], true);
        assert!(state["elapsed_ms"].as_u64().unwrap() >= 4900);
        assert!(state["elapsed_ms"].as_u64().unwrap() < 7500);
        assert!(!frames.iter().any(|frame| matches!(
            frame,
            ReportFrame::Started(_) | ReportFrame::Report(_) | ReportFrame::LaunchError(_)
        )));
    }
}

#[test]
fn uncertain_containment_is_reported_and_never_becomes_known_launch_error() {
    let (state, frames) = fixture("report-unknown");
    assert_eq!(state["state"]["result"], "ok");
    assert_eq!(state["containment_calls"], 1);
    assert!(state["elapsed_ms"].as_u64().unwrap() < 1000);
    let Some(ReportFrame::Report(report)) = frames.last() else {
        panic!("missing report");
    };
    assert_eq!(report.ownership, Ownership::Unknown);
    assert_eq!(report.exit, Exit::Code(7));
    for mode in ["launch-unknown", "early-launch-unknown"] {
        let (state, frames) = fixture(mode);
        assert_eq!(state["state"]["result"], "lost", "{mode}");
        assert_eq!(state["containment_calls"], 1, "{mode}");
        assert!(
            !frames
                .iter()
                .any(|frame| matches!(frame, ReportFrame::Report(_) | ReportFrame::LaunchError(_)))
        );
    }
}

#[test]
fn killed_command_reap_deadline_is_not_restarted_during_failure_cleanup() {
    let (state, frames) = fixture("reap-expired");
    assert_eq!(state["state"]["result"], "lost");
    assert!(
        state["state"]["cleanup"]
            .as_str()
            .unwrap()
            .starts_with("unknown")
    );
    assert!(state["elapsed_ms"].as_u64().unwrap() < 500);
    assert!(
        state["state"]["cleanup"]
            .as_str()
            .unwrap()
            .contains("Wait (TimedOut)")
    );
    if state["command_reaped"] == true {
        assert_eq!(state["native_empty"], true);
        assert_eq!(state["containment_calls"], 1);
    } else {
        assert_eq!(state["containment_calls"], 0);
    }
    assert!(
        !frames
            .iter()
            .any(|frame| matches!(frame, ReportFrame::Report(_) | ReportFrame::LaunchError(_)))
    );
}
