use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt as _;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use openclank_core::record::Exit;
use openclank_core::tools::Stop;
use openclank_core::tools::command::CommandError;
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "linux")]
use super::bubblewrap::status_in;
use super::*;
use crate::command::environment::Environment;
use crate::command::runner::{self, Launch};
use crate::fixture::Scratch;

mod escape;
#[cfg(target_os = "linux")]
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
        // Short enough for a Unix socket's path on macOS.
        let scratch = Scratch::created_in(Path::new("/tmp"), "sandbox");
        let root = fs::canonicalize(&scratch).unwrap();
        let (workspace, home) = (root.join("work"), root.join("home"));
        for directory in [&workspace, &home] {
            fs::create_dir(directory).unwrap();
        }
        let own: Vec<PathBuf> = own.iter().map(|path| workspace.join(path)).collect();
        let temp = TempDir::create().unwrap();
        let path = std::env::var_os("PATH");
        let mut sandbox =
            Sandbox::find(path.as_deref(), &workspace, temp.path(), &own, false).unwrap();
        sandbox.share_lock(&root.join("data"));
        Self {
            _scratch: scratch,
            workspace,
            home,
            temp,
            sandbox,
        }
    }

    /// The variables commands get: your `PATH`, the fixture's home, and
    /// Git kept from any configuration but the repository's own and from
    /// maintenance.
    fn environment(&self) -> Environment {
        let variables: [(&str, OsString); 11] = [
            ("PATH", std::env::var_os("PATH").unwrap_or_default()),
            ("HOME", self.home.clone().into()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
            // A commit would otherwise start Git's maintenance in the
            // background, which changes `.git` after the command returns.
            ("GIT_CONFIG_COUNT", "1".into()),
            ("GIT_CONFIG_KEY_0", "maintenance.auto".into()),
            ("GIT_CONFIG_VALUE_0", "false".into()),
            ("GIT_AUTHOR_NAME", "a".into()),
            ("GIT_AUTHOR_EMAIL", "a@example.com".into()),
            ("GIT_COMMITTER_NAME", "a".into()),
            ("GIT_COMMITTER_EMAIL", "a@example.com".into()),
        ];
        Environment::new(variables.map(|(name, value)| (name.into(), value)), &[])
    }

    /// Another sandbox on the workspace, sharing its lock.
    fn another(&self) -> Sandbox {
        let path = std::env::var_os("PATH");
        let mut another = Sandbox::find(
            path.as_deref(),
            &self.workspace,
            self.temp.path(),
            &[],
            false,
        )
        .unwrap();
        another.share_lock(&self.workspace.with_file_name("data"));
        another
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

#[cfg(target_os = "linux")]
#[test]
fn doctor_says_the_sandbox_works_with_bubblewraps_version_and_path_and_the_network() {
    let (off, on) = (status(false).unwrap(), status(true).unwrap());
    assert!(
        off.starts_with("works: bubblewrap ") && off.contains(" at /"),
        "{off}"
    );
    assert!(!off.contains("network"), "{off}");
    assert_eq!(on, format!("{off}, with network"));
}

#[cfg(target_os = "macos")]
#[test]
fn doctor_says_seatbelt_works_and_whether_with_the_network() {
    assert_eq!(status(false).unwrap(), "works: Seatbelt");
    assert_eq!(status(true).unwrap(), "works: Seatbelt, with network");
}

#[cfg(target_os = "linux")]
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
    let installed = Fixture::new().sandbox.launcher.clone();
    symlink(&installed, linked.join("bwrap")).unwrap();
    let temp = TempDir::create().unwrap();
    for first in [&planted, &linked] {
        let path = std::env::join_paths([first, &planted, installed.parent().unwrap()]).unwrap();
        let sandbox = Sandbox::find(Some(&path), &workspace, temp.path(), &[], false).unwrap();
        assert_eq!(sandbox.launcher, installed);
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

#[cfg(target_os = "linux")]
#[test]
fn doctor_never_runs_a_bubblewrap_in_the_directory_it_starts_in() {
    let scratch = Scratch::created("sandbox");
    let here = fs::canonicalize(&scratch).unwrap();
    let planted = here.join("bin");
    fs::create_dir(&planted).unwrap();
    let fake = planted.join("bwrap");
    fs::write(&fake, format!("#!/bin/sh\n: > {}/ran\n", here.display())).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    let installed = Fixture::new().sandbox.launcher.clone();
    let path = std::env::join_paths([&planted, installed.parent().unwrap()]).unwrap();
    let status = status_in(Some(&path), &[&here], false).unwrap();
    assert!(
        status.ends_with(&format!(" at {}", installed.display())),
        "{status}"
    );
    assert!(!here.join("ran").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn the_trust_question_never_runs_a_bubblewrap_in_the_folder_it_asks_about_from_below() {
    let scratch = Scratch::created("sandbox");
    let folder = fs::canonicalize(&scratch).unwrap();
    let here = folder.join("sub");
    let planted = folder.join("bin");
    for directory in [&here, &planted] {
        fs::create_dir(directory).unwrap();
    }
    let fake = planted.join("bwrap");
    fs::write(&fake, format!("#!/bin/sh\n: > {}/ran\n", folder.display())).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    let installed = Fixture::new().sandbox.launcher.clone();
    let path = std::env::join_paths([&planted, installed.parent().unwrap()]).unwrap();
    let status = status_in(Some(&path), &[&here, &folder], false).unwrap();
    assert!(
        status.ends_with(&format!(" at {}", installed.display())),
        "{status}"
    );
    assert!(!folder.join("ran").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn no_bubblewrap_on_the_path_is_said_so_with_what_to_do() {
    let temp = TempDir::create().unwrap();
    let found = Sandbox::find(
        Some(OsStr::new("/nonexistent")),
        temp.path(),
        temp.path(),
        &[],
        false,
    );
    assert!(matches!(found, Err(Unavailable::Missing)));
    assert_eq!(
        unavailable(&Unavailable::Missing),
        "unavailable: bubblewrap isn't installed. Install your distribution's bubblewrap package (with apt: sudo apt install bubblewrap), then switch to auto again; or run auto without the sandbox, as you: start with --mode auto --no-sandbox, or pick auto (no sandbox) in /permissions"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_sandbox_you_can_fix_says_where_and_one_you_cant_stays_short() {
    assert_eq!(
        unavailable(&Unavailable::Namespaces),
        "unavailable: this system stops bubblewrap creating a user namespace (Ubuntu's AppArmor restriction, or a container). See https://openclank.ai/docs/sandbox for the fix, then switch to auto again; or run auto without the sandbox, as you: start with --mode auto --no-sandbox, or pick auto (no sandbox) in /permissions"
    );
    assert_eq!(
        unavailable(&Unavailable::Processor),
        "unavailable: the sandbox has no socket filter for this processor. Auto mode runs here only without the sandbox, as you: start with --mode auto --no-sandbox, or pick auto (no sandbox) in /permissions"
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
    fixture.refuses(&["echo x > /tmp/openclank-sandbox-test"]);
}

#[cfg(target_os = "linux")]
#[test]
fn unix_stream_and_seqpacket_pairs_carry_data_both_ways_with_or_without_flags() {
    let (exit, printed) = Fixture::new().run(
        "python3 -c '
import socket
for kind in (socket.SOCK_STREAM, socket.SOCK_SEQPACKET):
    for flags in (0, socket.SOCK_NONBLOCK | socket.SOCK_CLOEXEC):
        a, b = socket.socketpair(socket.AF_UNIX, kind | flags)
        a.send(b\"ping\")
        b.send(b\"pong\")
        assert (b.recv(4), a.recv(4)) == (b\"ping\", b\"pong\")
print(\"carried\")'",
    );
    assert_eq!((exit, printed.trim()), (Exit::Code(0), "carried"));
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
fn a_command_runs_where_no_empty_git_can_be_made_only_when_a_command_couldnt_make_one() {
    let git = Path::new("/work/.git");
    let made = |kind| stood_in(Err(io::Error::from(kind)), git);
    assert!(made(io::ErrorKind::ReadOnlyFilesystem).is_ok());
    assert!(made(io::ErrorKind::AlreadyExists).is_ok());
    let Err(refused) = made(io::ErrorKind::PermissionDenied) else {
        panic!("a command ran where it could make a repository");
    };
    assert_eq!(
        refused.to_string(),
        "The sandbox can't make an empty `/work/.git`, which keeps commands from making a repository there (permission denied). Make the folder writable for you, or use another mode."
    );
}

#[test]
fn a_launch_makes_only_an_empty_git_and_follows_no_link_in_git_to_a_folder_outside() {
    let fixture = Fixture::new();
    let (exit, _) = fixture.run("true");
    assert_eq!(exit, Exit::Code(0));
    assert_eq!(
        listing(&fixture.workspace),
        BTreeMap::from([(fixture.workspace.join(".git"), Vec::new())])
    );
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
    // Bubblewrap reports its child's death by a signal as a shell would;
    // `sandbox-exec` becomes the shell, so the death is its own.
    let segv = if cfg!(target_os = "macos") {
        Exit::Signal(11)
    } else {
        Exit::Code(139)
    };
    assert_eq!(fixture.run("kill -SEGV $$").0, segv);
}

#[test]
fn nothing_runs_and_the_probe_refuses_when_a_protected_folder_is_reached_through_a_link_inside() {
    let fixture = Fixture::new();
    let (work, temp) = (&fixture.workspace, fixture.temp.path());
    let elsewhere = fixture.home.join("elsewhere");
    for folder in ["repo", "data"] {
        fs::create_dir_all(elsewhere.join(folder)).unwrap();
    }
    let sandbox = |own: &[PathBuf]| {
        let path = std::env::var_os("PATH");
        Sandbox::find(path.as_deref(), work, temp, own, false).unwrap()
    };
    // Each case: what it plants, OpenClank's own directories, the protected
    // path as written and the link on its way.
    let cases = [
        (
            work.join(".git"),
            vec![],
            work.join(".git"),
            work.join(".git"),
        ),
        (
            work.join(".openclank"),
            vec![],
            work.join(".openclank"),
            work.join(".openclank"),
        ),
        (
            work.join("store"),
            vec![],
            work.join("store/repo"),
            work.join("store"),
        ),
        (
            work.join("linked"),
            vec![work.join("linked/data")],
            work.join("linked/data"),
            work.join("linked"),
        ),
        (
            temp.join("linked"),
            vec![temp.join("linked/data")],
            temp.join("linked/data"),
            temp.join("linked"),
        ),
    ];
    for (planted, own, path, link) in cases {
        symlink(&elsewhere, &planted).unwrap();
        let git_file = path.starts_with(work.join("store"));
        if git_file {
            // The empty `.git` the launches before made.
            fs::remove_dir(work.join(".git")).unwrap();
            fs::write(work.join(".git"), "gitdir: store/repo\n").unwrap();
        }
        let sandbox = sandbox(&own);
        let refused = sandbox.launch(Path::new("/bin/sh"), "true", &fixture.environment());
        assert!(
            matches!(&refused, Err(NotRun::Linked { path: p, link: l }) if *p == path && *l == link),
            "{}",
            planted.display()
        );
        assert_eq!(
            sandbox.probe().unwrap_err().to_string(),
            format!(
                "Not run: the sandbox can't protect `{}`, because `{}` is a link a command could change. Replace the link with what it points to, or use another mode or auto (no sandbox).",
                path.display(),
                link.display()
            )
        );
        fs::remove_file(&planted).unwrap();
        if git_file {
            fs::remove_file(work.join(".git")).unwrap();
        }
    }
}

#[test]
fn links_above_the_writable_places_and_from_configuration_inside_or_out_of_openclank_still_run() {
    let fixture = Fixture::new();
    let (work, temp) = (&fixture.workspace, fixture.temp.path());
    let (linked_work, linked_temp) = (fixture.home.join("work"), fixture.home.join("temp"));
    symlink(work, &linked_work).unwrap();
    symlink(temp, &linked_temp).unwrap();
    fixture.git(&["init", "--quiet"]);
    fs::create_dir(work.join(".openclank")).unwrap();
    fs::write(work.join("policy.toml"), "deny = [\"make deploy\"]\n").unwrap();
    symlink("policy.toml", work.join("active.toml")).unwrap();
    symlink("../active.toml", work.join(".openclank/config.toml")).unwrap();
    // OpenClank's data directory, reached through the link outside, is
    // protected where it leads.
    fs::create_dir(work.join("own-data")).unwrap();
    let path = std::env::var_os("PATH");
    let own = [linked_work.join("own-data")];
    let sandbox = Sandbox::find(path.as_deref(), &linked_work, &linked_temp, &own, false).unwrap();
    let ran = |command: &str| {
        let launch = sandbox
            .launch(Path::new("/bin/sh"), command, &fixture.environment())
            .unwrap();
        runner::run(launch, &within(Duration::from_secs(20)), &mut |_| {}).unwrap()
    };
    assert_eq!(
        ran("echo a > in-workspace && echo b > \"$TMPDIR/in-temp\""),
        Exit::Code(0)
    );
    assert!(work.join("in-workspace").exists() && temp.join("in-temp").exists());
    assert_ne!(ran("mkdir own-data/sessions"), Exit::Code(0));
}
