//! Native release failures traverse Core, actual front-end completion and same-files terminal recovery.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use oclank_core::frontend::{Command as Input, EventKind, Submission};
use oclank_core::record::{InputSource, PermissionMode, RecordBody};
use oclank_core::redact::Redactor;
use oclank_core::session::{Ending, SessionError};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::command::test_support::{FailureKind, Native, Point};
use crate::fixture::{KEY, Scratch};

mod recovery;
pub(crate) mod terminal;
use terminal::Terminal;

const CASE: &str = "OCLANK_NATIVE_FATAL_CASE";
const ROOT: &str = "OCLANK_NATIVE_FATAL_ROOT";
const PATIENCE: Duration = Duration::from_secs(20);

fn binary() -> PathBuf {
    std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("oclank")
}

fn input(text: &str) -> Input {
    Input::Submit(Submission {
        text: text.into(),
        attachments: vec![],
        images: vec![],
        source: InputSource::Stdin,
    })
}

#[expect(
    clippy::exit,
    reason = "The isolated process must expose the actual front-end exit status"
)]
#[test]
fn child() {
    let Ok(case) = std::env::var(CASE) else {
        return;
    };
    let root = PathBuf::from(std::env::var_os(ROOT).unwrap());
    nix::sys::prctl::set_child_subreaper(true).unwrap();
    let cleanup = crate::command::fixture_process::Cleanup;
    let point = if case.contains("report") {
        Point::Report
    } else if case.contains("launch") {
        Point::LaunchError
    } else {
        Point::Lost
    };
    let kind = if case.contains("echild") {
        FailureKind::Wait
    } else {
        FailureKind::BoundedNoExit
    };
    let interactive = case.starts_with("interactive");
    let mut known = Redactor::new();
    known.add_known_value(KEY).unwrap();
    let redactor = Arc::new(known);
    let mut connection =
        crate::launch::connection(Some("echo/echo"), &mut Redactor::new()).unwrap();
    connection.redactor = Arc::clone(&redactor);
    let (events_tx, events) = mpsc::channel();
    let (commands_tx, commands) = tokio::sync::mpsc::channel(64);
    let after_halt = commands_tx.clone();
    let started = crate::launch::start(connection, PermissionMode::Ask, Box::new(move |event| {
        if matches!(&event.kind, EventKind::Record(appended) if matches!(&appended.record.body,RecordBody::Error(error) if error.class=="supervisor")) {
            after_halt.try_send(input("must not be recorded after halt")).unwrap();
            after_halt.try_send(Input::ReloadPermissions).unwrap();
        }
        events_tx.send(event).ok();
    }), crate::launch::Interaction::Headless).unwrap();
    let work = root.join("work");
    fs::write(work.join("canary"), KEY).unwrap();
    let args = command_args(&work, point);
    let native = Native::new(&work, &root.join("data"), binary(), point, kind);
    let native = if interactive {
        native.with_gate(root.join("go"))
    } else {
        native
    };
    let mut session = started.session;
    oclank_core::session::test_support::install_approved_command(
        &mut session,
        Arc::new(native),
        args,
    );
    commands_tx.try_send(input("run native fixture")).unwrap();
    let runtime = crate::launch::runtime().unwrap();
    let code = if interactive {
        let engine = thread::spawn(move || {
            runtime.block_on(session.run(commands, Ending::Interactive, CancellationToken::new()))
        });
        let mut app = oclank_tui::App::new(Arc::clone(&redactor));
        let shown = oclank_tui::run(&mut app, &events, &mut |command| {
            commands_tx.blocking_send(command).ok();
        });
        let ended = engine.join().unwrap();
        assert!(matches!(ended, Err(SessionError::SupervisorHalt(_))));
        crate::interactive::finish_native_fixture(ended, shown, &redactor)
    } else {
        let ended = runtime.block_on(session.run(commands, Ending::Exec, CancellationToken::new()));
        assert!(matches!(ended, Err(SessionError::SupervisorHalt(_))));
        crate::exec::finish_native_fixture(ended, &redactor)
    };
    drop(cleanup);
    assert_eq!(
        nix::sys::wait::waitpid(
            nix::unistd::Pid::from_raw(-1),
            Some(nix::sys::wait::WaitPidFlag::WNOHANG)
        ),
        Err(nix::errno::Errno::ECHILD)
    );
    std::process::exit(i32::from(code));
}

fn command_args(work: &Path, point: Point) -> oclank_core::record::JsonObject {
    use std::os::unix::fs::PermissionsExt as _;
    let argv = if matches!(point, Point::LaunchError) {
        let target = work.join("vanishing");
        fs::write(&target, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();
        vec![target.to_str().unwrap().to_owned()]
    } else {
        vec![
            "/bin/sh".into(),
            "-c".into(),
            "cat canary; printf side >&2; exit 7".into(),
        ]
    };
    serde_json::from_value(json!({"argv":argv,"timeout_s":5})).unwrap()
}

fn configure(root: &Path) {
    for directory in ["work/.git/objects", "config", "data"] {
        fs::create_dir_all(root.join(directory)).unwrap();
    }
    fs::write(root.join("work/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(
        root.join("work/.git/config"),
        "[core]\nrepositoryformatversion=0\nbare=false\n",
    )
    .unwrap();
}

fn command(root: &Path, case: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args([
        "--exact",
        "native_fatal::child",
        "--nocapture",
        "--test-threads=1",
    ]);
    command
        .env_clear()
        .env("HOME", root)
        .env("OCLANK_CONFIG_DIR", root.join("config"))
        .env("OCLANK_DATA_DIR", root.join("data"))
        .env("OCLANK_MODEL", "echo/echo")
        .env("OCLANK_NO_KEYCHAIN", "1")
        .env(CASE, case)
        .env(ROOT, root)
        .current_dir(root.join("work"));
    command
}

#[test]
fn native_release_failures_halt_exec_and_reopen_the_same_files_once() {
    exercise(false);
}

#[test]
fn native_release_failures_restore_interactive_terminal_and_reopen_once() {
    exercise(true);
}

fn exercise(interactive: bool) {
    for point in ["report", "launch", "lost"] {
        for failure in ["echild", "bounded-no-exit"] {
            let root = Scratch::created("native-fatal-recovery");
            configure(&root);
            let case = format!(
                "{}-{point}-{failure}",
                if interactive { "interactive" } else { "exec" }
            );
            let shown = if interactive {
                let mut child = Terminal::unit(&root, &case);
                child.wait_for_raw();
                fs::write(root.join("go"), b"go").unwrap();
                child.wait_for("needs you");
                assert!(child.cooked(), "notice preceded terminal restoration");
                assert_eq!(child.wait(), 3, "{}", child.shown());
                child.shown()
            } else {
                let mut child = command(&root, &case)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                let deadline = Instant::now() + PATIENCE;
                loop {
                    if child.try_wait().unwrap().is_some() {
                        break;
                    }
                    if Instant::now() >= deadline {
                        child.kill().unwrap();
                        child.wait().unwrap();
                        panic!("fatal exec joined stdin or failed to exit");
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                assert!(
                    child.stdin.is_some(),
                    "stdin must still be held open at exit"
                );
                let output = child.wait_with_output().unwrap();
                assert_eq!(
                    output.status.code(),
                    Some(3),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                String::from_utf8(output.stderr).unwrap()
            };
            assert!(shown.contains("needs you"), "{case}: {shown}");
            assert!(!shown.contains(KEY));
            recovery::check(&root, point, failure);
        }
    }
}
