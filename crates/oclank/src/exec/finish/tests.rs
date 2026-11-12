use super::*;
use crate::fixture::Scratch;
use oclank_core::record::SessionId;
use std::io::BufRead;
use std::process::{Child, Command as Process, Stdio};
use std::time::{Duration, Instant};

const CASE: &str = "OCLANK_FINISH_TEST_CASE";

fn id() -> SessionId {
    serde_json::from_str("\"019a6d0e-7c00-7000-8000-000000000001\"").unwrap()
}

#[test]
fn recovery_precedes_interrupt_and_attempts_notice_after_output_failure() {
    for failed in [false, true] {
        for completion in [
            Ok(RunCompletion::NeedsReopen(id())),
            Err(SessionError::SupervisorHalt(id())),
        ] {
            let output = Output::default();
            if failed {
                output.fail(io::Error::other("fixture output"));
            }
            let mut notice = Vec::new();
            let redactor = Redactor::new();
            let result = run(completion, true, None, &output, &redactor, &mut notice);
            assert_eq!(
                notice,
                report::needs_reopen_line(id(), &redactor).as_bytes()
            );
            if failed {
                assert!(matches!(result, Err(ExecError::Output(_))));
            } else {
                assert_eq!(result.unwrap(), 3);
            }
        }
    }
}

struct Broken {
    attempts: usize,
}
impl Write for Broken {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        self.attempts += 1;
        Err(io::Error::other("fixture notice"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn notice_failure_is_an_output_error_and_session_id_is_screened() {
    let mut broken = Broken { attempts: 0 };
    assert!(matches!(
        run(
            Ok(RunCompletion::NeedsReopen(id())),
            false,
            None,
            &Output::default(),
            &Redactor::new(),
            &mut broken
        ),
        Err(ExecError::Output(_))
    ));
    assert_eq!(broken.attempts, 1);
    let mut redactor = Redactor::new();
    redactor.add_known_value(&id().to_string()).unwrap();
    assert!(!report::needs_reopen_line(id(), &redactor).contains(&id().to_string()));
}

#[expect(
    clippy::exit,
    reason = "The isolated child must return the actual CLI exit code rather than libtest's status"
)]
#[test]
fn child() {
    let Some(case) = std::env::var_os(CASE) else {
        return;
    };
    let reader = thread::spawn(|| {
        let mut line = String::new();
        io::stdin().lock().read_line(&mut line).map(|_| ())
    });
    let output = Output::default();
    if case == "output" || case == "halt-output" {
        output.fail(io::Error::other("fixture output"));
    }
    let redactor = Redactor::new();
    let completion = match case.to_str().unwrap() {
        "halt" | "halt-cancel" | "halt-output" => Err(SessionError::SupervisorHalt(id())),
        "write" => Err(SessionError::Write(
            oclank_core::record::WriteError::Damaged("fixture writer".into()),
        )),
        "permission" => Err(SessionError::PermissionAcknowledgement("fixture".into())),
        "needs" | "cancel" | "output" => Ok(RunCompletion::NeedsReopen(id())),
        other => panic!("unknown fixture: {other}"),
    };
    let result = run(
        completion,
        matches!(
            case.to_str().unwrap(),
            "cancel" | "halt-cancel" | "write" | "permission"
        ),
        Some(reader),
        &output,
        &redactor,
        &mut io::stderr().lock(),
    );
    let code = match result {
        Ok(code) => code,
        Err(error) => {
            report::failure(&error, false, &redactor);
            error.exit_code()
        }
    };
    std::process::exit(i32::from(code));
}

fn wait(child: &mut Child) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if child.try_wait().unwrap().is_some() {
            return;
        }
        if Instant::now() >= deadline {
            let killed = child.kill();
            let reaped = child.wait();
            assert!(
                killed.is_ok() && reaped.is_ok(),
                "child cleanup: {killed:?}, {reaped:?}"
            );
            panic!("needs-reopen joined stdin while the parent held it open");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn exec_needs_reopen_does_not_join_stdin() {
    for (case, code, notice) in [
        ("needs", 3, true),
        ("cancel", 3, true),
        ("output", 1, true),
        ("halt", 3, true),
        ("halt-cancel", 3, true),
        ("halt-output", 1, true),
        ("write", 1, false),
        ("permission", 2, false),
    ] {
        let scratch = Scratch::created("finish");
        let mut child = Process::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "exec::finish::tests::child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("HOME", scratch.as_ref())
            .env(CASE, case)
            .current_dir(scratch.as_ref())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        wait(&mut child);
        assert!(child.stdin.is_some());
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(code));
        let stderr = String::from_utf8(output.stderr).unwrap();
        if notice {
            assert!(
                stderr.starts_with(&report::needs_reopen_line(id(), &Redactor::new())),
                "{stderr}"
            );
        } else {
            assert!(!stderr.contains("needs you"), "{stderr}");
        }
    }
}

#[test]
fn ordinary_session_failures_keep_their_exit_mapping_before_interrupt_handling() {
    for (error, code) in [
        (SessionError::PermissionAcknowledgement("fixture".into()), 2),
        (
            SessionError::Write(oclank_core::record::WriteError::Damaged(
                "fixture writer".into(),
            )),
            1,
        ),
    ] {
        let mut notice = Vec::new();
        let error = run(
            Err(error),
            true,
            None,
            &Output::default(),
            &Redactor::new(),
            &mut notice,
        )
        .unwrap_err();
        assert_eq!(error.exit_code(), code);
        assert_eq!(notice, Vec::<u8>::new());
    }
}
