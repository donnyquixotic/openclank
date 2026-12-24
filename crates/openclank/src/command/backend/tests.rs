use std::ffi::OsString;
use std::fs;
use std::time::{Duration, Instant};

use openclank_core::record::Exit;
use openclank_core::tools::Stopped;
use tokio_util::sync::CancellationToken;

use super::*;

/// A backend for `shell` in `work`, given a provider key it must not pass,
/// with auto run as `runs` says.
fn sandboxed(shell: &Path, work: &Path, runs: AutoRuns) -> Backend {
    Backend {
        shell: shell.to_owned(),
        runs_in: Shell::Bash,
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
        unsandboxed: (runs == AutoRuns::Unsandboxed).into(),
        network: Arc::new((runs == AutoRuns::SandboxedWithNetwork).into()),
        #[cfg(unix)]
        own: Vec::new(),
        data: work.join("../data"),
        #[cfg(unix)]
        temp: TempDir::create().unwrap(),
        sandbox: OnceLock::new(),
    }
}

fn backend(shell: &Path, work: &Path) -> Backend {
    sandboxed(shell, work, AutoRuns::Sandboxed)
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

    use openclank_core::permissions::{Context, Decision, Rules, decide};
    use openclank_core::record::PermissionMode;
    use openclank_core::workspace::Workspace;

    let root = crate::fixture::Scratch::created("version");
    let (work, installed) = (root.join("work"), root.join("installed"));
    for program in [
        work.join("bin/make"),
        work.join("payload/git"),
        work.join("bin/--version"),
        work.join("0/git"),
        installed.join("git"),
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
        shell: Shell::Bash,
    };
    assert_eq!(decide("git --version", &context).decision, Decision::Allow);
    // Listed, but the project supplies it, through a link into the workspace.
    assert_eq!(decide("make --version", &context).decision, Decision::Ask);
    // The shell runs the project's `--version` here, not the installed `time`.
    assert_eq!(decide("time --version", &context).decision, Decision::Ask);
    assert_eq!(
        decide("time --version git --version", &context).decision,
        Decision::Ask
    );
    // The assignment sets PATH to the project's `0` before `git` is found.
    assert_eq!(
        decide("CI=$((PATH=0)) git --version", &context).decision,
        Decision::Ask
    );
    context.mode = PermissionMode::Allow;
    let staged = "mkdir stage && cp payload/git stage/git && git --version";
    assert_eq!(decide(staged, &context).decision, Decision::Ask);
}

/// Runs `command` where `sandbox` says, returning how it exited.
fn placed(backend: &Backend, command: &str, sandbox: Sandbox) -> Result<Exit, CommandError> {
    let call = ShellCall::new(command.to_owned(), 20);
    let stop = Stop::new(CancellationToken::new(), Instant::now() + call.timeout());
    backend.run(&call, sandbox, &stop, &mut |_| {})
}

#[cfg(unix)]
#[test]
fn what_a_sandboxed_command_writes_to_tmpdir_is_inside_the_workspace_the_file_tools_use() {
    let root = crate::fixture::Scratch::created("backend");
    let work = root.join("work");
    fs::create_dir(&work).unwrap();
    let mut workspace = Workspace::open(&work, &[]).unwrap();
    let backend = open(&mut workspace, &[], false, &[], &root).unwrap();
    assert_eq!(backend.auto(), Ok(AutoRuns::Sandboxed));
    let call = ShellCall::new(
        "echo x > \"$TMPDIR/made\" && printf %s \"$TMPDIR\"".to_owned(),
        20,
    );
    let stop = Stop::new(CancellationToken::new(), Instant::now() + call.timeout());
    let mut printed = Vec::new();
    let ended = backend.run(&call, Sandbox::Sandboxed, &stop, &mut |bytes| {
        printed.extend_from_slice(bytes);
    });
    assert_eq!(ended.unwrap(), Exit::Code(0));
    let made = Path::new(std::str::from_utf8(&printed).unwrap()).join("made");
    let located = workspace.locate(made.to_str().unwrap()).unwrap();
    assert!(located.inside());
    assert_eq!(fs::read_to_string(located.path()).unwrap(), "x\n");
}

#[cfg(unix)]
#[test]
fn auto_with_the_network_on_reaches_the_network_from_the_sandbox() {
    let root = crate::fixture::Scratch::created("backend");
    let work = root.join("work");
    fs::create_dir(&work).unwrap();
    let mut backend = sandboxed(
        Path::new("/bin/bash"),
        &work,
        AutoRuns::SandboxedWithNetwork,
    );
    backend.environment =
        Environment::new([("PATH".into(), std::env::var_os("PATH").unwrap())], &[]);
    assert_eq!(backend.auto(), Ok(AutoRuns::SandboxedWithNetwork));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let connect = format!(
        "exec 3<>/dev/tcp/127.0.0.1/{}",
        listener.local_addr().unwrap().port()
    );
    assert_eq!(
        placed(&backend, &connect, Sandbox::SandboxedWithNetwork).unwrap(),
        Exit::Code(0)
    );
}

#[cfg(unix)]
#[test]
fn the_network_turned_on_or_off_mid_session_reaches_the_next_sandboxed_command() {
    let root = crate::fixture::Scratch::created("backend");
    let work = root.join("work");
    fs::create_dir(&work).unwrap();
    let mut backend = sandboxed(Path::new("/bin/bash"), &work, AutoRuns::Sandboxed);
    backend.environment =
        Environment::new([("PATH".into(), std::env::var_os("PATH").unwrap())], &[]);
    assert_eq!(backend.auto(), Ok(AutoRuns::Sandboxed));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let connect = format!(
        "exec 3<>/dev/tcp/127.0.0.1/{}",
        listener.local_addr().unwrap().port()
    );
    let reaches = |sandbox| placed(&backend, &connect, sandbox).unwrap() == Exit::Code(0);
    assert!(!reaches(Sandbox::Sandboxed));
    backend.set_network(true);
    assert_eq!(backend.auto(), Ok(AutoRuns::SandboxedWithNetwork));
    assert!(reaches(Sandbox::SandboxedWithNetwork));
    backend.set_network(false);
    assert_eq!(backend.auto(), Ok(AutoRuns::Sandboxed));
    assert!(!reaches(Sandbox::Sandboxed));
}

#[cfg(target_os = "linux")]
#[test]
fn the_network_turned_on_or_off_while_the_sandbox_first_starts_reaches_it() {
    use std::os::unix::fs::PermissionsExt;

    for (before, runs) in [
        (AutoRuns::Sandboxed, AutoRuns::SandboxedWithNetwork),
        (AutoRuns::SandboxedWithNetwork, AutoRuns::Sandboxed),
    ] {
        let root = crate::fixture::Scratch::created("backend");
        let (work, bin) = (root.join("work"), root.join("bin"));
        fs::create_dir(&work).unwrap();
        fs::create_dir(&bin).unwrap();
        let path = std::env::var("PATH").unwrap();
        // Holds the first start until the network has been switched.
        let (asked, go) = (root.join("asked"), root.join("go"));
        let held = format!(
            "#!/bin/sh\nPATH='{path}'\n: > '{}'\nuntil [ -e '{}' ]; do sleep 0.01; done\nexec bwrap \"$@\"\n",
            asked.display(),
            go.display()
        );
        fs::write(bin.join("bwrap"), held).unwrap();
        fs::set_permissions(bin.join("bwrap"), fs::Permissions::from_mode(0o755)).unwrap();
        let mut backend = sandboxed(Path::new("/bin/bash"), &work, before);
        let path = format!("{}:{path}", bin.display()).into();
        backend.environment = Environment::new([("PATH".into(), path)], &[]);
        std::thread::scope(|scope| {
            let starting = scope.spawn(|| backend.auto());
            let deadline = Instant::now() + Duration::from_secs(20);
            while !asked.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(
                backend.set_network(runs == AutoRuns::SandboxedWithNetwork),
                runs
            );
            fs::write(&go, "").unwrap();
            starting.join().unwrap().unwrap();
        });
        assert!(asked.exists());
        assert_eq!(backend.auto(), Ok(runs));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let connect = format!(
            "exec 3<>/dev/tcp/127.0.0.1/{}",
            listener.local_addr().unwrap().port()
        );
        let reached = placed(&backend, &connect, Sandbox::Sandboxed).unwrap() == Exit::Code(0);
        assert_eq!(reached, runs == AutoRuns::SandboxedWithNetwork, "{runs:?}");
    }
}

#[test]
fn the_network_setting_leaves_auto_without_the_sandbox_as_you() {
    let backend = sandboxed(Path::new("/bin/sh"), Path::new("."), AutoRuns::Unsandboxed);
    assert_eq!(backend.set_network(true), AutoRuns::Unsandboxed);
    assert_eq!(backend.auto(), Ok(AutoRuns::Unsandboxed));
}

#[cfg(unix)]
#[test]
fn auto_runs_a_sandboxed_command_inside_and_another_as_you_git_writes_included() {
    let root = crate::fixture::Scratch::created("backend");
    let root = fs::canonicalize(&root).unwrap();
    let work = root.join("work");
    fs::create_dir(&work).unwrap();
    let mut backend = backend(Path::new("/bin/sh"), &work);
    backend.environment =
        Environment::new([("PATH".into(), std::env::var_os("PATH").unwrap())], &[]);
    assert_eq!(backend.auto(), Ok(AutoRuns::Sandboxed));
    let outside = root.join("outside");
    let write = format!("echo x > {}", outside.display());
    assert_ne!(
        placed(&backend, &write, Sandbox::Sandboxed).unwrap(),
        Exit::Code(0)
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

#[cfg(unix)]
#[test]
fn auto_keeps_an_empty_git_where_there_is_none_until_it_ends_whatever_ends_beside_it() {
    let root = crate::fixture::Scratch::created("backend");
    let work = root.join("work");
    fs::create_dir(&work).unwrap();
    let mut backend = backend(Path::new("/bin/sh"), &work);
    backend.environment =
        Environment::new([("PATH".into(), std::env::var_os("PATH").unwrap())], &[]);
    assert_eq!(backend.auto(), Ok(AutoRuns::Sandboxed));
    std::thread::scope(|scope| {
        let late = "sleep 2 && git init --quiet";
        let running = scope.spawn(|| placed(&backend, late, Sandbox::Sandboxed));
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(
            placed(&backend, "true", Sandbox::Sandboxed).unwrap(),
            Exit::Code(0)
        );
        assert_ne!(running.join().unwrap().unwrap(), Exit::Code(0));
    });
    let git = work.join(".git");
    assert!(fs::read_dir(&git).unwrap().next().is_none());
    drop(backend);
    assert!(fs::symlink_metadata(&git).is_err());
}

#[test]
fn a_command_outside_the_sandbox_makes_no_git_where_there_is_none() {
    let root = crate::fixture::Scratch::created("backend");
    let work = root.join("work");
    fs::create_dir(&work).unwrap();
    let backend = backend(Path::new("/bin/sh"), &work);
    assert_eq!(
        placed(&backend, "true", Sandbox::Outside).unwrap(),
        Exit::Code(0)
    );
    assert!(fs::symlink_metadata(work.join(".git")).is_err());
}

#[cfg(unix)]
#[test]
fn a_protected_folder_reached_through_a_link_inside_stops_auto_and_its_commands_alone() {
    use std::os::unix::fs::symlink;

    let root = crate::fixture::Scratch::created("backend");
    let root = fs::canonicalize(&root).unwrap();
    let (work, elsewhere) = (root.join("work"), root.join("elsewhere"));
    for folder in [&work, &elsewhere] {
        fs::create_dir(folder).unwrap();
    }
    let path = || Environment::new([("PATH".into(), std::env::var_os("PATH").unwrap())], &[]);
    let link = work.join(".openclank");
    let message = format!(
        "Not run: the sandbox can't protect `{0}`, because `{0}` is a link a command could change. Replace the link with what it points to, or use another mode or auto (no sandbox).",
        link.display()
    );
    let mut entered = backend(Path::new("/bin/sh"), &work);
    entered.environment = path();
    symlink(&elsewhere, &link).unwrap();
    assert_eq!(entered.auto(), Err(message.clone()));
    // Once the link is replaced as the message says, the next try enters.
    fs::remove_file(&link).unwrap();
    assert_eq!(entered.auto(), Ok(AutoRuns::Sandboxed));
    symlink(&elsewhere, &link).unwrap();
    assert!(matches!(
        placed(&entered, "true", Sandbox::Sandboxed),
        Err(CommandError::NotRun(why)) if why == message
    ));
    assert_eq!(
        placed(&entered, "true", Sandbox::Outside).unwrap(),
        Exit::Code(0)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn auto_without_bubblewrap_says_what_doctor_says_and_runs_nothing_inside() {
    let root = crate::fixture::Scratch::created("backend");
    let mut backend = backend(Path::new("/bin/sh"), &root);
    backend.environment = Environment::new([("PATH".into(), "/nonexistent".into())], &[]);
    let refused = "sandbox unavailable: bubblewrap isn't installed. Install your distribution's bubblewrap package (with apt: sudo apt install bubblewrap), then switch to auto again; or run auto without the sandbox, as you: start with --mode auto --no-sandbox, or pick auto (no sandbox) in /permissions".to_owned();
    assert_eq!(backend.auto(), Err(refused.clone()));
    assert!(matches!(
        placed(&backend, "true", Sandbox::Sandboxed),
        Err(CommandError::Start(_))
    ));
    // Auto without the sandbox needs none.
    assert_eq!(
        backend.switch(ModeChoice::AutoWithoutSandbox),
        Ok(AutoRuns::Unsandboxed)
    );
    assert_eq!(backend.auto(), Ok(AutoRuns::Unsandboxed));
    // The way back is refused and leaves it off.
    assert_eq!(backend.switch(PermissionMode::Auto.into()), Err(refused));
    assert_eq!(backend.auto(), Ok(AutoRuns::Unsandboxed));
    // Any other mode starts nothing, so it's taken, and auto fails after it.
    assert_eq!(
        backend.switch(PermissionMode::Ask.into()),
        Ok(AutoRuns::Sandboxed)
    );
    assert!(backend.auto().is_err());
}

/// Set for [`in_a_home_folder`], whose home folder is a made one.
const AT_HOME: &str = "OPENCLANK_TEST_AT_HOME";

/// Checks auto in the home folder, when [`AT_HOME`] is set.
#[test]
fn in_a_home_folder() {
    if std::env::var_os(AT_HOME).is_some() {
        auto_runs_only_without_the_sandbox(&std::env::home_dir().unwrap());
    }
}

#[test]
fn at_home_and_a_root_auto_runs_only_without_the_sandbox() {
    auto_runs_only_without_the_sandbox(Path::new("/"));
    let home = crate::fixture::Scratch::created("backend-home");
    let ran = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "command::backend::tests::in_a_home_folder"])
        .env(AT_HOME, "1")
        .env("HOME", &*home)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&ran.stdout);
    assert!(ran.status.success() && said.contains("1 passed"), "{said}");
}

/// Checks each switch in `folder`, and a command of an agent, which stays in
/// auto when you leave it.
fn auto_runs_only_without_the_sandbox(folder: &Path) {
    let backend = backend(Path::new("/bin/sh"), folder);
    let refused = |answer: Result<AutoRuns, String>| {
        answer.is_err_and(|why| why.starts_with("Auto's sandbox can't protect your home folder"))
    };
    assert!(refused(backend.switch(PermissionMode::Auto.into())));
    assert_eq!(
        backend.switch(ModeChoice::AutoWithoutSandbox),
        Ok(AutoRuns::Unsandboxed)
    );
    assert_eq!(backend.auto(), Ok(AutoRuns::Unsandboxed));
    assert!(refused(backend.switch(PermissionMode::Auto.into())));
    assert_eq!(backend.auto(), Ok(AutoRuns::Unsandboxed));
    backend.switch(PermissionMode::Ask.into()).unwrap();
    assert!(refused(backend.auto()));
}

#[cfg(unix)]
#[test]
fn the_sandbox_turned_back_on_keeps_commands_in_and_off_again_lets_them_out() {
    let root = crate::fixture::Scratch::created("backend");
    let work = root.join("work");
    fs::create_dir(&work).unwrap();
    let outside = root.join("outside");
    let command = format!("echo x > ran && echo x > {}", outside.display());
    let gets_out = |backend: &Backend, sandbox| {
        let ended = placed(backend, &command, sandbox).unwrap();
        fs::remove_file(work.join("ran")).unwrap();
        let made = fs::remove_file(&outside).is_ok();
        assert_eq!(ended == Exit::Code(0), made);
        made
    };
    // Auto starts the sandbox at the switch, and after ask the next command
    // in auto, an agent's, starts it.
    for back in [PermissionMode::Auto, PermissionMode::Ask] {
        let mut backend = backend(Path::new("/bin/sh"), &work);
        backend.environment =
            Environment::new([("PATH".into(), std::env::var_os("PATH").unwrap())], &[]);
        for round in 0..2 {
            backend.switch(ModeChoice::AutoWithoutSandbox).unwrap();
            assert_eq!(backend.auto(), Ok(AutoRuns::Unsandboxed));
            assert!(gets_out(&backend, Sandbox::Outside), "{back:?} {round}");
            backend.switch(back.into()).unwrap();
            assert_eq!(backend.auto(), Ok(AutoRuns::Sandboxed));
            assert!(!gets_out(&backend, Sandbox::Sandboxed), "{back:?} {round}");
        }
        // A command decided in the sandbox stays in it once it's off.
        backend.switch(ModeChoice::AutoWithoutSandbox).unwrap();
        assert!(!gets_out(&backend, Sandbox::Sandboxed));
    }
}

/// Copies the sample `name` to `to`, outside the sandbox.
#[cfg(unix)]
fn place(name: &str, to: &Path) {
    let sample = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/samples")
        .join(name);
    let copied = std::process::Command::new("cp")
        .arg("-R")
        .args([&sample, to])
        .status()
        .unwrap();
    assert!(copied.success());
}

#[cfg(unix)]
#[test]
fn auto_builds_and_tests_the_rust_and_node_samples_with_dependencies_put_in_place_outside() {
    let root = crate::fixture::Scratch::created("backend");
    let root = fs::canonicalize(&root).unwrap();
    let (work, deps, home) = (root.join("work"), root.join("deps"), root.join("home"));
    for directory in [&work, &deps, &home] {
        fs::create_dir(directory).unwrap();
    }
    place("rust", &work);
    place("node", &work);
    // Cargo reads its dependency outside the workspace, as from its cache;
    // npm's sits in `node_modules`, where an install outside puts it.
    place("greeting-rs", &deps.join("greeting"));
    fs::create_dir(work.join("node/node_modules")).unwrap();
    place("greeting-js", &work.join("node/node_modules/greeting"));
    let mut backend = backend(Path::new("/bin/sh"), &work);
    // Rustup's proxies find the toolchain through these.
    let passed = ["PATH", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN"]
        .into_iter()
        .filter_map(|name| Some((name.into(), std::env::var_os(name)?)));
    backend.environment = Environment::new(passed.chain([("HOME".into(), home.into())]), &[]);
    assert_eq!(backend.auto(), Ok(AutoRuns::Sandboxed));
    for build in [
        "cd rust && cargo build && cargo test",
        "cd node && npm test",
    ] {
        let call = ShellCall::new(build.to_owned(), 300);
        let stop = Stop::new(CancellationToken::new(), Instant::now() + call.timeout());
        let mut printed = Vec::new();
        let ended = backend.run(&call, Sandbox::Sandboxed, &stop, &mut |bytes| {
            printed.extend_from_slice(bytes);
        });
        let printed = String::from_utf8_lossy(&printed);
        assert_eq!(ended.unwrap(), Exit::Code(0), "{build}: {printed}");
    }
}

#[test]
fn commands_get_the_git_setting_only_where_the_workspace_has_no_repository_of_its_own() {
    for own in [false, true] {
        let root = crate::fixture::Scratch::created("backend");
        let work = root.join("work");
        fs::create_dir(&work).unwrap();
        if own {
            fs::create_dir(work.join(".git")).unwrap();
            fs::write(work.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        }
        let mut workspace = Workspace::open(&work, &[]).unwrap();
        let backend = open(&mut workspace, &[], false, &[], &root).unwrap();
        let call = ShellCall::new("env".to_owned(), 20);
        let stop = Stop::new(CancellationToken::new(), Instant::now() + call.timeout());
        let mut printed = Vec::new();
        backend
            .run(&call, Sandbox::Outside, &stop, &mut |bytes| {
                printed.extend_from_slice(bytes);
            })
            .unwrap();
        let printed = String::from_utf8(printed).unwrap();
        assert_eq!(
            printed.contains("=safe.bareRepository\n"),
            !own,
            "{printed}"
        );
    }
}
