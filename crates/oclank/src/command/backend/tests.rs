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
    use super::super::transport::{Completion, Ownership, RunReport, StreamReport};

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

#[test]
fn a_program_is_located_in_the_first_path_directory_holding_it_as_an_executable() {
    use std::os::unix::fs::PermissionsExt;
    let root = crate::fixture::Scratch::created("locate");
    let (work, one, two) = (root.join("work"), root.join("one"), root.join("two"));
    for (dir, name, mode) in [
        (&one, "plain", 0o644),
        (&two, "plain", 0o755),
        (&one, "tool", 0o755),
        (&two, "tool", 0o755),
        (&work.join("bin"), "local", 0o755),
    ] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(name), "").unwrap();
        fs::set_permissions(dir.join(name), fs::Permissions::from_mode(mode)).unwrap();
    }
    let mut backend = backend(Path::new("/bin/sh"), &work, Path::new("/unused"));
    let path = std::env::join_paths([Path::new("bin"), &one, &two]).unwrap();
    backend.environment = Environment::new([(OsString::from("PATH"), path)], &[]);
    assert_eq!(backend.locate("tool"), Some(one.join("tool")));
    assert_eq!(backend.locate("plain"), Some(two.join("plain")));
    assert_eq!(
        backend.locate("local"),
        Some(work.join("bin").join("local"))
    );
    assert_eq!(backend.locate("missing"), None);
}

#[test]
fn a_version_check_runs_for_an_installed_program_and_asks_for_one_the_project_supplies() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use oclank_core::permissions::{Context, Decision, Rules, decide};
    use oclank_core::record::PermissionMode;
    use oclank_core::workspace::Workspace;

    let root = crate::fixture::Scratch::created("version");
    let (work, installed) = (root.join("work"), root.join("installed"));
    for program in [
        work.join("bin/tool"),
        work.join("payload/cargo"),
        work.join("bin/--version"),
        work.join("0/cargo"),
        installed.join("cargo"),
        installed.join("time"),
    ] {
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::write(&program, "").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    }
    // A link outside the workspace that leads back into it.
    symlink(&work, root.join("alias")).unwrap();
    let mut backend = backend(Path::new("/bin/sh"), &work, Path::new("/unused"));
    // `stage` is empty until a command copies a program into it.
    let path =
        std::env::join_paths([Path::new("stage"), &root.join("alias/bin"), &installed]).unwrap();
    backend.environment = Environment::new([(OsString::from("PATH"), path)], &[]);
    let workspace = Workspace::open(&work, &[]).unwrap();
    let rules = Rules::default();
    let locate = |program: &str| backend.locate(program);
    let mut context = Context {
        mode: PermissionMode::Ask,
        rules: &rules,
        workspace: &workspace,
        project_rules: Path::new(""),
        locate: &locate,
        created: &std::collections::HashMap::new(),
    };
    assert_eq!(
        decide("cargo --version", &context).decision,
        Decision::Allow
    );
    assert_eq!(decide("tool --version", &context).decision, Decision::Ask);
    // The shell runs the project's `--version` here, not the installed `time`.
    assert_eq!(decide("time --version", &context).decision, Decision::Ask);
    assert_eq!(
        decide("time --version cargo --version", &context).decision,
        Decision::Ask
    );
    // The assignment sets PATH to the project's `0` before `cargo` is found.
    for command in [
        "CI=$((PATH=0)) cargo --version",
        "CI=$((PATH=0)) true && cargo --version",
        "printf %n PATH; cargo --version",
        "printf %ln PATH; cargo --version",
        "printf %hhn PATH; cargo --version",
        "test -v 'BASH_VERSINFO[PATH=0]'; cargo --version",
        "[ -v 'BASH_VERSINFO[PATH=0]' ]; cargo --version",
        "printf {%5,}n PATH; cargo --version",
        "test {-v,BASH_VERSINFO[PATH=0]}; cargo --version",
    ] {
        assert_eq!(
            decide(command, &context).decision,
            Decision::Ask,
            "{command}"
        );
    }
    context.mode = PermissionMode::AutoEdit;
    let staged = "mkdir stage && cp payload/cargo stage/cargo && cargo --version";
    assert_eq!(decide(staged, &context).decision, Decision::Ask);
}
