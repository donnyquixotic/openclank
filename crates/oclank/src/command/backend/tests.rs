use super::super::environment::Environment;
use super::*;
use oclank_core::record::{Exit, Layout, NewSession, SessionId, Writer};
use oclank_core::redact::Redactor;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

#[test]
fn actual_native_backend_retains_words_environment_accounts_and_reaped_captures() {
    client::tests::driver("backend");
}

pub(in crate::command) fn native(root: &Path, executable: &Path) {
    let work = root.join("work");
    let data = root.join("data");
    fs::create_dir(&work).unwrap();
    fs::create_dir(&data).unwrap();
    let backend = Backend {
        shell: "/bin/sh".to_owned(),
        workspace: work.to_str().unwrap().to_owned(),
        environment: Arc::new(Environment::new(
            [
                ("OPENROUTER_API_KEY", "must-never-pass"),
                ("CI", "adapter-fixture"),
            ]
            .map(|(name, value)| (name.into(), value.into())),
            &["OPENROUTER_API_KEY".to_owned()],
        )),
        self_exe: executable.into(),
    };
    let mut redactor = Redactor::new();
    redactor
        .add_known_value("screen-this-command-value")
        .unwrap();
    let id = SessionId::generate();
    let layout = Layout::new(data.join(id.to_string()));
    let writer = Writer::create(
        Arc::new(crate::store::FileSystem),
        Arc::new(redactor),
        layout.clone(),
        NewSession {
            id,
            repository: work.to_str().unwrap().into(),
            worktree: work.to_str().unwrap().into(),
            git: None,
            branch: None,
            parent: None,
        },
    )
    .unwrap();
    let context = writer.capture_context();
    let call = ShellCall::new(
        "printf '%s:%s:%s' \"$CI\" \"${OPENROUTER_API_KEY-unset}\" \"$(pwd)\"; printf 'screen-this-command-value' >&2; exit 7".to_owned(),
        5,
    );
    let stop = stop(5);
    let prepared = backend.prepare(&call, &stop).unwrap();
    let mut accepted = false;
    let result = prepared
        .run(&context, &stop, &mut |identity, pgid| {
            assert!(identity.pid > 0 && pgid > 0);
            accepted = true;
            true
        })
        .unwrap();
    assert!(accepted);
    assert_eq!(result.status, ToolStatus::Error);
    assert_eq!(result.error.unwrap().class, ErrorClass::Execution);
    assert_eq!(result.exit, Some(Exit::Code(7)));
    assert!(result.process.reaped);
    assert_eq!(result.process.ownership, Ownership::Known);
    assert_eq!(
        result.stdout.unwrap().info().inline.text,
        format!("adapter-fixture:unset:{}", work.display())
    );
    assert!(
        !result
            .stderr
            .unwrap()
            .info()
            .inline
            .text
            .contains("screen-this-command-value")
    );
    assert_eq!(fs::read_dir(layout.payloads()).unwrap().count(), 0);
    launch_failure(&backend, &context, &work);
    stopped_before_spawn(&backend, &context);
}

fn stop(seconds: u64) -> Stop {
    Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(seconds),
    )
}

/// A shell that vanishes between preparation and launch fails to start.
fn launch_failure(backend: &Backend, context: &CaptureContext, work: &Path) {
    let path = work.join("vanishing");
    fs::write(&path, b"#!/bin/sh\nprintf never").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let vanishing = Backend {
        shell: path.to_str().unwrap().to_owned(),
        workspace: backend.workspace.clone(),
        environment: Arc::clone(&backend.environment),
        self_exe: backend.self_exe.clone(),
    };
    let stop = stop(5);
    let prepared = vanishing
        .prepare(&ShellCall::new("true".to_owned(), 5), &stop)
        .unwrap();
    fs::remove_file(&path).unwrap();
    let result = prepared
        .run(context, &stop, &mut |_, _| {
            panic!("vanished lookup must not start")
        })
        .unwrap();
    assert_eq!(result.status, ToolStatus::Error);
    assert_eq!(result.error.unwrap().class, ErrorClass::Io);
    assert_eq!(result.exit, None);
    assert_eq!(
        result.process,
        ProcessOutcome {
            pgid: None,
            reaped: true,
            ownership: Ownership::Known
        }
    );
    assert_eq!(result.stdout.unwrap().info().bytes_total, 0);
}

fn stopped_before_spawn(backend: &Backend, context: &CaptureContext) {
    let stop = stop(5);
    let prepared = backend
        .prepare(&ShellCall::new("true".to_owned(), 5), &stop)
        .unwrap();
    stop.cancel().cancel();
    assert!(matches!(
        prepared.run(context, &stop, &mut |_, _| panic!("cancelled call started")),
        Err(CommandFailure::Stopped(_))
    ));
}

#[test]
fn released_reports_and_lost_accounts_preserve_completion_and_ownership() {
    for (completion, expected, class) in [
        (Completion::Exited, ToolStatus::Error, ErrorClass::Execution),
        (
            Completion::Cancelled,
            ToolStatus::Cancelled,
            ErrorClass::Cancelled,
        ),
        (
            Completion::TimedOut,
            ToolStatus::Timeout,
            ErrorClass::Timeout,
        ),
    ] {
        for ownership in [Ownership::Known, Ownership::Unknown] {
            let (status, error, _, exit, process) = account_fields(Account::Report {
                pgid: 42,
                report: super::super::transport::RunReport {
                    exit: Exit::Signal(15),
                    completion,
                    ownership,
                    stdout: super::super::transport::StreamReport {
                        bytes: 3,
                        input_failed: false,
                    },
                    stderr: super::super::transport::StreamReport {
                        bytes: 4,
                        input_failed: true,
                    },
                },
            });
            assert_eq!(status, expected);
            assert_eq!(error, Some(class));
            assert_eq!(exit, Some(Exit::Signal(15)));
            assert_eq!(
                process,
                ProcessOutcome {
                    pgid: Some(42),
                    reaped: ownership == Ownership::Known,
                    ownership
                }
            );
        }
        let (status, error, message, exit, process) = account_fields(Account::Lost {
            pgid: Some(42),
            completion,
        });
        assert_eq!(status, expected);
        assert_eq!(error, Some(class));
        assert_eq!(exit, None);
        assert_eq!(
            process,
            ProcessOutcome {
                pgid: Some(42),
                reaped: false,
                ownership: Ownership::Unknown
            }
        );
        assert!(message.contains("may still be running"));
    }
}

#[test]
fn unreaped_client_failures_keep_their_halt_class() {
    assert!(matches!(
        failure(&Failure::Wait(std::io::ErrorKind::NotFound)),
        CommandFailure::Wait(std::io::ErrorKind::NotFound)
    ));
    assert!(matches!(
        failure(&Failure::NoExitAfterKill),
        CommandFailure::NoExitAfterKill
    ));
    assert!(matches!(
        failure(&Failure::StartedRejected),
        CommandFailure::Abandoned
    ));
}
