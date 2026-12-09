use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::process::Child;
use std::time::Instant;

use openclank_core::tools::Stopped;
use rustix::process::test_kill_process;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::fixture::Scratch;

/// Runs `command` in `workspace` until `stop`, returning how it ended and
/// what it printed.
fn run_in(workspace: &Path, command: &str, stop: &Stop) -> (Result<Exit, CommandError>, String) {
    let environment = Environment::new(
        [
            ("PATH", std::env::var_os("PATH").unwrap_or_default()),
            ("CI", "runner".into()),
            ("OPENROUTER_API_KEY", "ours".into()),
        ]
        .map(|(name, value): (&str, OsString)| (name.into(), value)),
        &["OPENROUTER_API_KEY".to_owned()],
    );
    let mut printed = Vec::new();
    let ended = run(
        Launch::plain(Path::new("/bin/sh"), command, workspace, &environment),
        stop,
        &mut |bytes| printed.extend_from_slice(bytes),
    );
    (ended, String::from_utf8(printed).unwrap())
}

fn within(seconds: u64) -> Stop {
    Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(seconds),
    )
}

/// Whether the process whose pid `file` holds is gone, waiting up to two
/// seconds for it to be reaped.
fn gone(file: &Path) -> bool {
    let pid: i32 = fs::read_to_string(file).unwrap().trim().parse().unwrap();
    let pid = Pid::from_raw(pid).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if test_kill_process(pid) == Err(Errno::SRCH) {
            return true;
        }
        thread::sleep(POLL);
    }
    false
}

#[test]
fn both_streams_arrive_on_one_pipe_in_the_workspace_with_your_environment() {
    let workspace = Scratch::created("runner");
    let (ended, printed) = run_in(
        &workspace,
        "printf '%s:%s:' \"$CI\" \"${OPENROUTER_API_KEY-unset}\"; pwd; printf err >&2; exit 3",
        &within(10),
    );
    assert_eq!(ended.unwrap(), Exit::Code(3));
    let workspace = fs::canonicalize(&workspace).unwrap();
    assert_eq!(
        printed,
        format!("runner:unset:{}\nerr", workspace.display())
    );
}

#[test]
fn a_shell_killed_by_a_signal_reports_it() {
    let workspace = Scratch::created("runner");
    let (ended, _) = run_in(&workspace, "kill -TERM $$", &within(10));
    assert_eq!(ended.unwrap(), Exit::Signal(15));
}

#[test]
fn what_the_shell_leaves_running_is_killed_when_it_exits() {
    let workspace = Scratch::created("runner");
    let began = Instant::now();
    let (ended, _) = run_in(&workspace, "sleep 30 & echo $! > pid", &within(20));
    assert_eq!(ended.unwrap(), Exit::Code(0));
    assert!(began.elapsed() < Duration::from_secs(10));
    assert!(gone(&workspace.join("pid")));
}

#[test]
fn a_timeout_kills_the_whole_group_and_keeps_the_output() {
    let workspace = Scratch::created("runner");
    let stop = Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_millis(500),
    );
    let (ended, printed) = run_in(
        &workspace,
        "sleep 30 & echo $! > pid; echo started; sleep 30",
        &stop,
    );
    assert!(matches!(
        ended,
        Err(CommandError::Stopped(Stopped::TimedOut))
    ));
    assert_eq!(printed, "started\n");
    assert!(gone(&workspace.join("pid")));
}

#[test]
fn a_command_that_never_stops_printing_still_times_out() {
    let workspace = Scratch::created("runner");
    let stop = Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_millis(500),
    );
    let began = Instant::now();
    let mut printed = 0;
    let ended = run(
        Launch::plain(
            Path::new("/bin/sh"),
            "yes",
            &workspace,
            &Environment::new([("PATH".into(), "/usr/bin:/bin".into())], &[]),
        ),
        &stop,
        &mut |bytes| printed += bytes.len(),
    );
    assert!(matches!(
        ended,
        Err(CommandError::Stopped(Stopped::TimedOut))
    ));
    assert!(printed > 0);
    assert!(began.elapsed() < Duration::from_secs(5));
}

/// How a command cancelled once it was ready ended.
struct Cancelled {
    ended: Result<Exit, CommandError>,
    /// From the cancel to the run's return.
    took: Duration,
    printed: Vec<u8>,
}

/// Runs `command` in `workspace` under `shell` with your `PATH` and `extra`,
/// cancelling it once the file `ready` appears there.
fn cancelled_once_ready(
    shell: &Path,
    workspace: &Path,
    command: &str,
    extra: &[(&str, &OsStr)],
) -> Cancelled {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let environment = Environment::new(
        std::iter::once(&("PATH", path.as_os_str()))
            .chain(extra)
            .map(|&(name, value)| (name.into(), value.to_owned())),
        &[],
    );
    let launch = Launch::plain(shell, command, workspace, &environment);
    launched_and_cancelled_once_ready(launch, workspace)
}

/// Runs `launch`, cancelling it once the file `ready` appears in
/// `workspace`.
fn launched_and_cancelled_once_ready(launch: Launch, workspace: &Path) -> Cancelled {
    // The longest timeout a model may set: a cancel doesn't wait on it.
    let stop = within(3600);
    let token = stop.cancel().clone();
    let ready = workspace.join("ready");
    let canceller = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        token.cancel();
        ready.exists().then(Instant::now)
    });
    let mut printed = Vec::new();
    let ended = run(launch, &stop, &mut |bytes| printed.extend_from_slice(bytes));
    let cancelled_at = canceller
        .join()
        .unwrap()
        .expect("the command never got ready");
    Cancelled {
        ended,
        took: cancelled_at.elapsed(),
        printed,
    }
}

#[test]
fn a_cancel_kills_the_whole_group_within_the_grace_when_the_interrupt_is_ignored() {
    let workspace = Scratch::created("runner");
    let Cancelled { ended, took, .. } = cancelled_once_ready(
        Path::new("/bin/sh"),
        &workspace,
        "trap '' INT TERM; sleep 30 & echo $! > pid; : > ready; sleep 30",
        &[],
    );
    assert!(matches!(
        ended,
        Err(CommandError::Stopped(Stopped::Cancelled))
    ));
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert!(gone(&workspace.join("pid")));
}

/// A shell that, interrupted, prints 128 KiB, more than a pipe holds,
/// before it marks itself cleaned up.
const CLEANUP: &str = "trap 'head -c 131072 /dev/zero; echo cleaned > cleaned; exit 1' INT";

#[test]
fn a_cancel_interrupts_first_and_passes_on_what_the_cleanup_prints() {
    let workspace = Scratch::created("runner");
    let Cancelled { ended, printed, .. } = cancelled_once_ready(
        Path::new("/bin/sh"),
        &workspace,
        &format!("sh -c \"{CLEANUP}; sleep 30 & : > ready; wait\""),
        &[],
    );
    assert!(matches!(
        ended,
        Err(CommandError::Stopped(Stopped::Cancelled))
    ));
    assert_eq!(printed.len(), 131_072);
    assert_eq!(
        fs::read_to_string(workspace.join("cleaned")).unwrap(),
        "cleaned\n"
    );
}

#[test]
fn a_timeout_interrupts_first_and_passes_on_what_the_cleanup_prints() {
    let workspace = Scratch::created("runner");
    let stop = Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_millis(500),
    );
    let (ended, printed) = run_in(&workspace, &format!("{CLEANUP}; sleep 30 & wait"), &stop);
    assert!(matches!(
        ended,
        Err(CommandError::Stopped(Stopped::TimedOut))
    ));
    assert_eq!(printed.len(), 131_072);
    assert!(workspace.join("cleaned").exists());
}

#[test]
fn a_drain_passes_on_what_is_buffered_and_stops_at_an_empty_pipe_still_held_open() {
    let (mut reader, mut writer) = io::pipe().unwrap();
    rustix::io::ioctl_fionbio(&reader, true).unwrap();
    let mut buffer = vec![0; 4];
    let mut printed = Vec::new();
    // The last read found nothing; what was written since still comes back.
    assert!(read(&mut reader, &mut buffer, &mut |_| {}) == Pipe::Waiting);
    io::Write::write_all(&mut writer, b"cleaned up").unwrap();
    drain(&mut reader, &mut buffer, &mut |bytes| {
        printed.extend_from_slice(bytes);
    });
    assert_eq!(printed, b"cleaned up");
}

/// A repository in `workspace` with one commit, a changed file and a
/// pre-commit hook that marks itself started and then sleeps, configured
/// only by `environment`.
fn repository_with_a_slow_hook(workspace: &Path, environment: &[(&str, &OsStr)]) {
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(workspace)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .envs(environment.iter().copied())
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    };
    git(&["init", "--quiet"]);
    fs::write(workspace.join("file"), "one\n").unwrap();
    git(&["add", "file"]);
    git(&["commit", "--quiet", "-m", "one"]);
    fs::write(workspace.join("file"), "two\n").unwrap();
    let hook = workspace.join(".git/hooks/pre-commit");
    fs::write(&hook, "#!/bin/sh\n: > ready\nsleep 30\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_git_commit_stopped_in_its_hook_leaves_no_index_lock() {
    let scratch = Scratch::created("runner");
    let home = scratch.join("home");
    fs::create_dir(&home).unwrap();
    let environment = [
        ("HOME", home.as_os_str()),
        ("GIT_CONFIG_NOSYSTEM", OsStr::new("1")),
        ("GIT_CONFIG_GLOBAL", OsStr::new("/dev/null")),
        ("GIT_AUTHOR_NAME", OsStr::new("a")),
        ("GIT_AUTHOR_EMAIL", OsStr::new("a@example.com")),
        ("GIT_COMMITTER_NAME", OsStr::new("a")),
        ("GIT_COMMITTER_EMAIL", OsStr::new("a@example.com")),
    ];
    for shell in ["/bin/bash", "/bin/sh"] {
        for command in ["git commit -qam two", "git commit -qam two; true"] {
            let workspace = scratch.join(format!("{}-{}", shell.len(), command.len()));
            fs::create_dir(&workspace).unwrap();
            repository_with_a_slow_hook(&workspace, &environment);
            let Cancelled { ended, .. } =
                cancelled_once_ready(Path::new(shell), &workspace, command, &environment);
            assert!(
                matches!(ended, Err(CommandError::Stopped(Stopped::Cancelled))),
                "{shell} {command}: {ended:?}"
            );
            assert!(
                !workspace.join(".git/index.lock").exists(),
                "{shell} {command}"
            );
        }
    }
}

/// A process outside any command, in a group of its own, killed when dropped.
struct Outside(Child);

impl Outside {
    fn start() -> Self {
        Self(
            Command::new("sleep")
                .arg("30")
                .process_group(0)
                .spawn()
                .unwrap(),
        )
    }

    fn running(&mut self) -> bool {
        self.0.try_wait().unwrap().is_none()
    }
}

impl Drop for Outside {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

#[test]
fn a_stop_reaches_no_process_outside_the_command() {
    let workspace = Scratch::created("runner");
    let mut outside = Outside::start();
    let Cancelled { ended, .. } =
        cancelled_once_ready(Path::new("/bin/sh"), &workspace, ": > ready; sleep 30", &[]);
    assert!(matches!(
        ended,
        Err(CommandError::Stopped(Stopped::Cancelled))
    ));
    thread::sleep(Duration::from_millis(100));
    assert!(outside.running());
}

#[test]
fn a_command_can_signal_a_process_it_did_not_start() {
    let workspace = Scratch::created("runner");
    let mut outside = Outside::start();
    let command = format!("kill -TERM {}", outside.0.id());
    let (ended, _) = run_in(&workspace, &command, &within(10));
    assert_eq!(ended.unwrap(), Exit::Code(0));
    assert_eq!(outside.0.wait().unwrap().signal(), Some(15));
}

#[test]
fn a_missing_shell_does_not_start() {
    let workspace = Scratch::created("runner");
    let ended = run(
        Launch::plain(
            &workspace.join("no-shell"),
            "true",
            &workspace,
            &Environment::new([], &[]),
        ),
        &within(10),
        &mut |_| {},
    );
    assert!(matches!(ended, Err(CommandError::Start(_))));
}

#[cfg(target_os = "linux")]
#[test]
fn a_stop_that_cannot_list_a_namespace_interrupts_nothing_and_kills_at_once() {
    // Outside bubblewrap the shell's child shares this namespace, which a
    // namespace stop refuses to treat as the command's.
    let workspace = Scratch::created("runner");
    let environment = Environment::new([("PATH".into(), "/usr/bin:/bin".into())], &[]);
    let mut launch = Launch::plain(
        Path::new("/bin/sh"),
        "trap 'echo cleaned > cleaned' INT; sleep 30 & : > ready; wait",
        &workspace,
        &environment,
    );
    launch.reach = Reach::Namespace;
    let Cancelled { ended, took, .. } = launched_and_cancelled_once_ready(launch, &workspace);
    assert!(matches!(
        ended,
        Err(CommandError::Stopped(Stopped::Cancelled))
    ));
    assert!(!workspace.join("cleaned").exists());
    // Waiting the grace for a shell that was never interrupted would take
    // all of it.
    assert!(took < GRACE, "{took:?}");
}
