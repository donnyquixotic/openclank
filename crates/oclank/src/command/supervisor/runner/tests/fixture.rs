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

#[path = "cases.rs"]
mod cases;
use crate::command::fixture_process as process;

const FIXTURE: &str = "command::supervisor::runner::tests::fixture::native_runner_fault_fixture";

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
        terminal: transport::Terminal::Inherited,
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
        "report_produced":root.join("out-produced").exists(),"completion":runner.completion});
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
        "stalled-report" | "stalled-report-cancel" | "expired-writable" => matches!(
            result,
            Err(Failure {
                cause: Cause::Io(Stage::Report, io::ErrorKind::TimedOut),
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

pub(super) fn fixture(mode: &str) -> (Value, Vec<ReportFrame<'static>>) {
    let root = crate::fixture::Scratch::created("native-runner-fault");
    let (mut child, report, mut control) = spawn(mode, &root);
    let mut report = Some(report);
    let mut bytes = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut action = false;
    let mut began = None;
    let mut stalled = false;
    let status = loop {
        if !stalled {
            read(&mut report, &mut bytes);
        }
        if began.is_none() && started(&bytes) {
            began = Some(Instant::now());
        }
        if mode.starts_with("stalled-report") && began.is_some() {
            stalled = true;
        }
        if !action && cancel_ready(mode, &root, began) {
            control.write_all(&[1, 0, 0, 0, 1]).unwrap();
            action = true;
        }
        if !action && mode == "report-failure" && began.is_some() {
            report = None;
            fs::write(root.join("out-go"), b"go").unwrap();
            action = true;
        }
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "runner fixture deadline: {mode}");
        std::thread::sleep(Duration::from_millis(if mode == "slow-streams" {
            10
        } else {
            1
        }));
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
    if matches!(
        mode,
        "report-failure"
            | "running-cancel"
            | "cancel-then-timeout"
            | "timeout-then-cancel"
            | "stalled-report-cancel"
    ) {
        assert!(
            action,
            "required reader closure or cancellation did not occur"
        );
    }
    let state = serde_json::from_slice(&fs::read(root.join("result")).unwrap()).unwrap();
    (state, frames(mode, bytes))
}

fn spawn(mode: &str, root: &Path) -> (process::Guard, File, File) {
    let (control_read, control_write) = nix::unistd::pipe2(nix::fcntl::OFlag::O_CLOEXEC).unwrap();
    let (report_read, report_write) = nix::unistd::pipe2(nix::fcntl::OFlag::O_CLOEXEC).unwrap();
    if mode == "slow-streams" || mode.starts_with("stalled-report") {
        nix::fcntl::fcntl(
            report_read.as_raw_fd(),
            nix::fcntl::FcntlArg::F_SETPIPE_SZ(4096),
        )
        .unwrap();
    }
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", FIXTURE, "--nocapture"])
        .env_clear()
        .env("HOME", root)
        .env("OCLANK_RUNNER_MODE", mode)
        .env("OCLANK_RUNNER_ROOT", root)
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
    let report = File::from(report_read);
    crate::command::supervisor::io::prepare(&report).unwrap();
    (process::Guard(child), report, File::from(control_write))
}

fn read(report: &mut Option<File>, bytes: &mut Vec<u8>) {
    if let Some(reader) = report {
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
}

fn cancel_ready(mode: &str, root: &Path, began: Option<Instant>) -> bool {
    match mode {
        "delivery-cancel" => root.join("ready").exists(),
        "running-cancel" | "cancel-then-timeout" | "stalled-report-cancel" => began.is_some(),
        "timeout-then-cancel" => {
            began.is_some_and(|time| time.elapsed() >= Duration::from_millis(300))
        }
        _ => false,
    }
}

fn frames(mode: &str, bytes: Vec<u8>) -> Vec<ReportFrame<'static>> {
    let mut cursor = Cursor::new(bytes);
    let mut frames = Vec::new();
    loop {
        match transport::read_report(&mut cursor) {
            Ok(Some(frame)) => frames.push(frame),
            Ok(None) => break,
            Err(error) if mode.starts_with("stalled-report") => {
                assert!(matches!(
                    error,
                    transport::TransportError::Header | transport::TransportError::Body
                ));
                break;
            }
            Err(error) => panic!("report frame: {error}"),
        }
    }
    frames
}
