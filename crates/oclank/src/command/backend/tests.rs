use std::ffi::OsString;
use std::fs;
use std::time::{Duration, Instant};

use oclank_core::record::Exit;
use oclank_core::tools::Stopped;
use tokio_util::sync::CancellationToken;

use super::*;

/// A backend for `shell` in `work`, given a provider key it must not pass.
fn backend(shell: &Path, work: &Path, executable: &Path) -> Backend {
    #[cfg(not(target_os = "linux"))]
    let _ = executable;
    Backend {
        shell: shell.to_str().unwrap().to_owned(),
        workspace: work.to_str().unwrap().to_owned(),
        environment: Environment::new(
            [
                ("PATH", "/usr/bin:/bin".into()),
                ("OPENROUTER_API_KEY", "must-never-pass".into()),
                ("CI", "adapter-fixture".into()),
            ]
            .map(|(name, value): (&str, OsString)| (name.into(), value)),
            &["OPENROUTER_API_KEY".to_owned()],
        ),
        #[cfg(target_os = "linux")]
        self_exe: executable.into(),
    }
}

fn run(backend: &Backend, command: &str, seconds: u64) -> (Result<Exit, CommandError>, String) {
    let call = ShellCall::new(command.to_owned(), seconds);
    let stop = Stop::new(CancellationToken::new(), Instant::now() + call.timeout());
    let mut printed = Vec::new();
    let ended = backend.run(&call, &stop, &mut |bytes| printed.extend_from_slice(bytes));
    (ended, String::from_utf8(printed).unwrap())
}

pub(in crate::command) fn native(root: &Path, executable: &Path) {
    let work = root.join("work");
    fs::create_dir(&work).unwrap();
    let shell = backend(Path::new("/bin/sh"), &work, executable);
    let (ended, printed) = run(
        &shell,
        "printf '%s:%s:' \"$CI\" \"${OPENROUTER_API_KEY-unset}\"; pwd; printf err >&2; exit 7",
        5,
    );
    assert_eq!(ended.unwrap(), Exit::Code(7));
    let work = fs::canonicalize(&work).unwrap();
    // The supervisor reads the two streams apart, so they keep their order
    // only within each.
    let expected = format!("adapter-fixture:unset:{}\n", work.display());
    assert!(
        [format!("{expected}err"), format!("err{expected}")].contains(&printed),
        "{printed}"
    );
    let began = Instant::now();
    let (ended, _) = run(&shell, "sleep 30", 1);
    assert!(
        matches!(ended, Err(CommandError::Stopped(Stopped::TimedOut))),
        "{ended:?}"
    );
    assert!(began.elapsed() < Duration::from_secs(10));
    let missing = backend(&work.join("no-shell"), &work, executable);
    assert!(matches!(
        run(&missing, "true", 5).0,
        Err(CommandError::Start(_))
    ));
}

#[cfg(target_os = "linux")]
#[test]
fn a_command_runs_in_the_workspace_without_provider_keys_and_reports_how_it_ended() {
    client::tests::driver("backend");
}

#[cfg(not(target_os = "linux"))]
#[test]
fn a_command_runs_in_the_workspace_without_provider_keys_and_reports_how_it_ended() {
    let root = crate::fixture::Scratch::created("backend");
    native(&root, Path::new(""));
}

#[cfg(target_os = "linux")]
#[test]
fn a_report_with_unknown_cleanup_is_unconfirmed_however_the_command_ended() {
    use super::super::transport::{Completion, RunReport, StreamReport};
    use oclank_core::record::Ownership;

    let report = |completion, ownership| {
        Ok(Account::Report(RunReport {
            exit: Exit::Code(0),
            completion,
            ownership,
            stdout: StreamReport {
                bytes: 0,
                input_failed: false,
            },
            stderr: StreamReport {
                bytes: 0,
                input_failed: false,
            },
        }))
    };
    for completion in [
        Completion::Exited,
        Completion::TimedOut,
        Completion::Cancelled,
    ] {
        assert!(matches!(
            ended(report(completion, Ownership::Unknown)),
            Err(CommandError::Unconfirmed(_))
        ));
    }
    assert_eq!(
        ended(report(Completion::Exited, Ownership::Known)).unwrap(),
        Exit::Code(0)
    );
    assert!(matches!(
        ended(report(Completion::TimedOut, Ownership::Known)),
        Err(CommandError::Stopped(Stopped::TimedOut))
    ));
}
