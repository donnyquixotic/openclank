use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt as _;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::process::Command;
use std::time::{Duration, Instant};

use oclank_core::record::Exit;
use oclank_core::tools::Stop;
use oclank_core::tools::command::CommandError;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::command::runner;
use crate::fixture::Scratch;

mod escape;
mod stopping;

/// A workspace, a temp directory and a home outside both, with the sandbox
/// for the first two.
struct Fixture {
    _scratch: Scratch,
    workspace: PathBuf,
    home: PathBuf,
    temp: TempDir,
    sandbox: Sandbox,
}

impl Fixture {
    fn new() -> Self {
        Self::owning(&[])
    }

    /// As [`Fixture::new`], with OpenClank's own directories at `own`
    /// under the workspace.
    fn owning(own: &[&str]) -> Self {
        let scratch = Scratch::created("sandbox");
        let root = fs::canonicalize(&scratch).unwrap();
        let (workspace, home) = (root.join("work"), root.join("home"));
        for directory in [&workspace, &home] {
            fs::create_dir(directory).unwrap();
        }
        let own: Vec<PathBuf> = own.iter().map(|path| workspace.join(path)).collect();
        let temp = TempDir::create().unwrap();
        let path = std::env::var_os("PATH");
        let sandbox = Sandbox::find(path.as_deref(), &workspace, temp.path(), &own).unwrap();
        Self {
            _scratch: scratch,
            workspace,
            home,
            temp,
            sandbox,
        }
    }

    /// Sets the sandbox up again, as a new session would, finding what the
    /// workspace holds now.
    fn again(&mut self) {
        let path = std::env::var_os("PATH");
        let own = self.sandbox.own.clone();
        self.sandbox =
            Sandbox::find(path.as_deref(), &self.workspace, self.temp.path(), &own).unwrap();
    }

    /// The variables commands get: your `PATH`, the fixture's home, and
    /// Git kept from any configuration but the repository's own.
    fn environment(&self) -> Environment {
        let variables: [(&str, OsString); 8] = [
            ("PATH", std::env::var_os("PATH").unwrap_or_default()),
            ("HOME", self.home.clone().into()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
            ("GIT_AUTHOR_NAME", "a".into()),
            ("GIT_AUTHOR_EMAIL", "a@example.com".into()),
            ("GIT_COMMITTER_NAME", "a".into()),
            ("GIT_COMMITTER_EMAIL", "a@example.com".into()),
        ];
        Environment::new(variables.map(|(name, value)| (name.into(), value)), &[])
    }

    fn launch(&self, shell: &str, command: &str) -> Launch {
        self.sandbox
            .launch(Path::new(shell), command, &self.environment())
            .unwrap()
    }

    /// Runs `command` under bash in the sandbox until `stop`.
    fn run_until(&self, command: &str, stop: &Stop) -> (Result<Exit, CommandError>, String) {
        let mut printed = Vec::new();
        let ended = runner::run(self.launch("/bin/bash", command), stop, &mut |bytes| {
            printed.extend_from_slice(bytes);
        });
        (ended, String::from_utf8_lossy(&printed).into_owned())
    }

    /// Runs `command` under bash in the sandbox to its end.
    fn run(&self, command: &str) -> (Exit, String) {
        let (ended, printed) = self.run_until(command, &within(Duration::from_secs(20)));
        (ended.unwrap(), printed)
    }

    /// Runs each of `commands` in the sandbox and checks that it fails.
    fn refuses(&self, commands: &[&str]) {
        for command in commands {
            let (exit, printed) = self.run(command);
            assert_ne!(exit, Exit::Code(0), "`{command}` ran: {printed}");
        }
    }

    /// Runs `git` outside the sandbox in the workspace.
    fn git(&self, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(&self.workspace)
            .env_clear()
            .envs(self.environment().variables())
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }
}

/// What `dir` holds, links not followed: each path under it with a file's
/// content or a link's target.
fn listing(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let kind = fs::symlink_metadata(&path).unwrap().file_type();
        if kind.is_dir() {
            found.extend(listing(&path));
            found.insert(path, Vec::new());
        } else if kind.is_symlink() {
            found.insert(
                path.clone(),
                fs::read_link(&path).unwrap().into_os_string().into_vec(),
            );
        } else {
            found.insert(path.clone(), fs::read(&path).unwrap());
        }
    }
    found
}

fn within(time: Duration) -> Stop {
    Stop::new(CancellationToken::new(), Instant::now() + time)
}

#[test]
fn doctor_says_the_sandbox_works_with_bubblewraps_version_and_path() {
    let status = status();
    assert!(
        status.starts_with("works: bubblewrap ") && status.contains(" at /"),
        "{status}"
    );
}

#[test]
fn a_bubblewrap_in_the_workspace_never_runs_even_behind_a_link_swapped_later() {
    let scratch = Scratch::created("sandbox");
    let root = fs::canonicalize(&scratch).unwrap();
    let workspace = root.join("work");
    let (planted, linked) = (workspace.join("planted"), workspace.join("linked"));
    for directory in [&planted, &linked] {
        fs::create_dir_all(directory).unwrap();
    }
    let fake = planted.join("bwrap");
    fs::write(&fake, format!("#!/bin/sh\n: > {}/ran\n", root.display())).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    let installed = Fixture::new().sandbox.bwrap;
    symlink(&installed, linked.join("bwrap")).unwrap();
    let temp = TempDir::create().unwrap();
    for first in [&planted, &linked] {
        let path = std::env::join_paths([first, &planted, installed.parent().unwrap()]).unwrap();
        let sandbox = Sandbox::find(Some(&path), &workspace, temp.path(), &[]).unwrap();
        assert_eq!(sandbox.bwrap, installed);
        fs::remove_file(linked.join("bwrap")).unwrap();
        symlink(&fake, linked.join("bwrap")).unwrap();
        let ran = runner::run(
            sandbox
                .launch(Path::new("/bin/sh"), "true", &Environment::new([], &[]))
                .unwrap(),
            &within(Duration::from_secs(20)),
            &mut |_| {},
        );
        assert_eq!(ran.unwrap(), Exit::Code(0));
        assert!(!root.join("ran").exists());
        fs::remove_file(linked.join("bwrap")).unwrap();
        symlink(&installed, linked.join("bwrap")).unwrap();
    }
}

#[test]
fn doctor_never_runs_a_bubblewrap_in_the_directory_it_starts_in() {
    let scratch = Scratch::created("sandbox");
    let here = fs::canonicalize(&scratch).unwrap();
    let planted = here.join("bin");
    fs::create_dir(&planted).unwrap();
    let fake = planted.join("bwrap");
    fs::write(&fake, format!("#!/bin/sh\n: > {}/ran\n", here.display())).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    let installed = Fixture::new().sandbox.bwrap;
    let path = std::env::join_paths([&planted, installed.parent().unwrap()]).unwrap();
    let status = status_in(Some(&path), &here);
    assert!(
        status.ends_with(&format!(" at {}", installed.display())),
        "{status}"
    );
    assert!(!here.join("ran").exists());
}

#[test]
fn no_bubblewrap_on_the_path_is_said_so() {
    let temp = TempDir::create().unwrap();
    let found = Sandbox::find(
        Some(OsStr::new("/nonexistent")),
        temp.path(),
        temp.path(),
        &[],
    );
    assert!(matches!(found, Err(Unavailable::Missing)));
    assert_eq!(
        Unavailable::Missing.to_string(),
        "bubblewrap isn't installed (sudo apt install bubblewrap)"
    );
}

#[test]
fn commands_write_the_workspace_and_the_temp_directory_where_tmpdir_points() {
    let fixture = Fixture::new();
    let (exit, printed) = fixture
        .run("echo a > in-workspace && echo b > \"$TMPDIR/in-temp\" && printf %s \"$TMPDIR\"");
    assert_eq!(exit, Exit::Code(0), "{printed}");
    assert_eq!(printed, fixture.temp.path().display().to_string());
    assert!(fixture.workspace.join("in-workspace").exists());
    assert!(fixture.temp.path().join("in-temp").exists());
    fixture.refuses(&["echo x > /tmp/oclank-sandbox-test"]);
}

#[test]
fn git_reads_inside_but_whatever_writes_git_fails_and_leaves_it_unchanged() {
    let fixture = Fixture::new();
    fixture.git(&["init", "--quiet"]);
    fs::write(fixture.workspace.join("file"), "one\n").unwrap();
    fixture.git(&["add", "file"]);
    fixture.git(&["commit", "--quiet", "-m", "one"]);
    fs::write(fixture.workspace.join("file"), "two\n").unwrap();
    let git = fixture.workspace.join(".git");
    let before = listing(&git);
    let (exit, printed) = fixture.run("git status --short && git diff --stat && git log --oneline");
    assert_eq!(exit, Exit::Code(0), "{printed}");
    assert!(
        printed.contains(" M file") && printed.contains(" one"),
        "{printed}"
    );
    fixture.refuses(&[
        "git add file",
        "git commit --quiet -am two",
        "git switch --quiet -c topic",
    ]);
    assert_eq!(listing(&git), before);
}

#[test]
fn a_launch_creates_nothing_and_follows_no_link_in_git_to_a_folder_outside() {
    let fixture = Fixture::new();
    let (exit, _) = fixture.run("true");
    assert_eq!(exit, Exit::Code(0));
    assert!(listing(&fixture.workspace).is_empty());
    fixture.git(&["init", "--quiet"]);
    let outside = fixture.home.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::create_dir(fixture.workspace.join(".git/worktrees")).unwrap();
    symlink(&outside, fixture.workspace.join(".git/worktrees/x")).unwrap();
    let before = listing(&fixture.workspace);
    let (exit, _) = fixture.run("true");
    assert_eq!(exit, Exit::Code(0));
    assert_eq!(listing(&fixture.workspace), before);
    assert!(listing(&outside).is_empty());
}

#[test]
fn a_command_reports_its_exit_its_output_and_a_signal_death_as_a_shell_would() {
    let fixture = Fixture::new();
    assert_eq!(
        fixture.run("printf out; printf err >&2; exit 3"),
        (Exit::Code(3), "outerr".to_owned())
    );
    assert_eq!(fixture.run("kill -SEGV $$").0, Exit::Code(139));
}
