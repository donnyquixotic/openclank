use std::ffi::OsString;
use std::fs;
use std::time::{Duration, Instant};

use oclank_core::record::Exit;
use oclank_core::tools::Stopped;
use tokio_util::sync::CancellationToken;

use super::*;

/// A backend for `shell` in `work`, given a provider key it must not pass,
/// with full-auto's sandbox as `sandboxing` says.
fn sandboxed(shell: &Path, work: &Path, sandboxing: Sandboxing) -> Backend {
    Backend {
        shell: shell.to_owned(),
        workspace: work.to_owned(),
        environment: Environment::new(
            [
                ("PATH", "/usr/bin:/bin".into()),
                ("OPENROUTER_API_KEY", "must-never-pass".into()),
                ("CI", "adapter-fixture".into()),
            ]
            .map(|(name, value): (&str, OsString)| (name.into(), value)),
            &["OPENROUTER_API_KEY".to_owned()],
        ),
        sandboxing,
        own: Vec::new(),
        #[cfg(target_os = "linux")]
        temp: TempDir::create().unwrap(),
        full_auto: OnceLock::new(),
    }
}

fn backend(shell: &Path, work: &Path) -> Backend {
    sandboxed(shell, work, Sandboxing::On)
}

fn run(backend: &Backend, command: &str, seconds: u64) -> (Result<Exit, CommandError>, String) {
    let call = ShellCall::new(command.to_owned(), seconds);
    let stop = Stop::new(CancellationToken::new(), Instant::now() + call.timeout());
    let mut printed = Vec::new();
    let ended = backend.run(&call, Sandbox::Outside, &stop, &mut |bytes| {
        printed.extend_from_slice(bytes);
    });
    (ended, String::from_utf8(printed).unwrap())
}

#[test]
fn a_command_runs_in_the_workspace_without_provider_keys_and_reports_how_it_ended() {
    let root = crate::fixture::Scratch::created("backend");
    let work = root.join("work");
    fs::create_dir(&work).unwrap();
    let shell = backend(Path::new("/bin/sh"), &work);
    let (ended, printed) = run(
        &shell,
        "printf '%s:%s:' \"$CI\" \"${OPENROUTER_API_KEY-unset}\"; pwd; printf err >&2; exit 7",
        5,
    );
    assert_eq!(ended.unwrap(), Exit::Code(7));
    let work = fs::canonicalize(&work).unwrap();
    assert_eq!(
        printed,
        format!("adapter-fixture:unset:{}\nerr", work.display())
    );
    let began = Instant::now();
    let (ended, _) = run(&shell, "sleep 30", 1);
    assert!(
        matches!(ended, Err(CommandError::Stopped(Stopped::TimedOut))),
        "{ended:?}"
    );
    assert!(began.elapsed() < Duration::from_secs(10));
    let missing = backend(&work.join("no-shell"), &work);
    assert!(matches!(
        run(&missing, "true", 5).0,
        Err(CommandError::Start(_))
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
    let mut backend = backend(Path::new("/bin/sh"), &work);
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
    let mut backend = backend(Path::new("/bin/sh"), &work);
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
    assert_eq!(
        decide("CI=$((PATH=0)) cargo --version", &context).decision,
        Decision::Ask
    );
    context.mode = PermissionMode::AutoEdit;
    let staged = "mkdir stage && cp payload/cargo stage/cargo && cargo --version";
    assert_eq!(decide(staged, &context).decision, Decision::Ask);
}

/// Runs `command` where `sandbox` says, returning how it exited.
fn placed(backend: &Backend, command: &str, sandbox: Sandbox) -> Result<Exit, CommandError> {
    let call = ShellCall::new(command.to_owned(), 20);
    let stop = Stop::new(CancellationToken::new(), Instant::now() + call.timeout());
    backend.run(&call, sandbox, &stop, &mut |_| {})
}

#[cfg(target_os = "linux")]
#[test]
fn full_auto_runs_a_sandboxed_command_inside_and_another_as_you_git_writes_included() {
    let root = crate::fixture::Scratch::created("backend");
    let root = fs::canonicalize(&root).unwrap();
    let work = root.join("work");
    fs::create_dir(&work).unwrap();
    let mut backend = backend(Path::new("/bin/sh"), &work);
    backend.environment =
        Environment::new([("PATH".into(), std::env::var_os("PATH").unwrap())], &[]);
    assert_eq!(backend.full_auto(), Ok(FullAuto::Sandboxed));
    let outside = root.join("outside");
    let write = format!("echo x > {}", outside.display());
    assert_eq!(
        placed(&backend, &write, Sandbox::Sandboxed).unwrap(),
        Exit::Code(2)
    );
    assert!(!outside.exists());
    assert_eq!(
        placed(&backend, &write, Sandbox::Outside).unwrap(),
        Exit::Code(0)
    );
    assert!(outside.exists());
    let init = "git init --quiet && echo one > file";
    assert_eq!(
        placed(&backend, init, Sandbox::Outside).unwrap(),
        Exit::Code(0)
    );
    assert_ne!(
        placed(&backend, "git add file", Sandbox::Sandboxed).unwrap(),
        Exit::Code(0)
    );
    let commit =
        "git add file && git -c user.name=a -c user.email=a@example.com commit --quiet -m one";
    assert_eq!(
        placed(&backend, commit, Sandbox::Outside).unwrap(),
        Exit::Code(0)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn full_auto_without_bubblewrap_says_what_doctor_says_and_runs_nothing_inside() {
    let root = crate::fixture::Scratch::created("backend");
    let mut backend = backend(Path::new("/bin/sh"), &root);
    backend.environment = Environment::new([("PATH".into(), "/nonexistent".into())], &[]);
    assert_eq!(
        backend.full_auto(),
        Err("sandbox unavailable: bubblewrap isn't installed (sudo apt install bubblewrap). Full-auto needs --no-sandbox".to_owned())
    );
    assert!(matches!(
        placed(&backend, "true", Sandbox::Sandboxed),
        Err(CommandError::Start(_))
    ));
}

#[test]
fn full_auto_with_the_sandbox_off_runs_as_you() {
    let root = crate::fixture::Scratch::created("backend");
    let backend = sandboxed(Path::new("/bin/sh"), &root, Sandboxing::Off);
    assert_eq!(backend.full_auto(), Ok(FullAuto::Unsandboxed));
    assert_eq!(
        placed(&backend, "true", Sandbox::Outside).unwrap(),
        Exit::Code(0)
    );
}
