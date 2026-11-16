use std::ffi::OsString;
use std::fs;
use std::time::Instant;

use oclank_core::tools::Stopped;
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
        Path::new("/bin/sh"),
        command,
        workspace,
        &environment,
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
        Path::new("/bin/sh"),
        "yes",
        &workspace,
        &Environment::new([("PATH".into(), "/usr/bin:/bin".into())], &[]),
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

#[test]
fn a_cancel_kills_the_whole_group() {
    let workspace = Scratch::created("runner");
    let stop = within(20);
    let token = stop.cancel().clone();
    let ready = workspace.join("pid");
    let canceller = thread::spawn(move || {
        while !ready.exists() {
            thread::sleep(POLL);
        }
        token.cancel();
    });
    let began = Instant::now();
    let (ended, _) = run_in(
        &workspace,
        "trap '' TERM; sleep 30 & echo $! > pid.tmp; mv pid.tmp pid; sleep 30",
        &stop,
    );
    canceller.join().unwrap();
    assert!(matches!(
        ended,
        Err(CommandError::Stopped(Stopped::Cancelled))
    ));
    assert!(began.elapsed() < Duration::from_secs(10));
    assert!(gone(&workspace.join("pid")));
}

#[test]
fn a_missing_shell_does_not_start() {
    let workspace = Scratch::created("runner");
    let ended = run(
        &workspace.join("no-shell"),
        "true",
        &workspace,
        &Environment::new([], &[]),
        &within(10),
        &mut |_| {},
    );
    assert!(matches!(ended, Err(CommandError::Start(_))));
}
