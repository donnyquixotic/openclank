use std::fs;
use std::time::Instant;

use openclank_core::tools::Stopped;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::fixture::{Scratch, ends_within};

/// Runs `command` in PowerShell in `workspace` until `stop`, returning how
/// it ended and what it printed.
fn run_in(workspace: &Path, command: &str, stop: &Stop) -> (Result<Exit, CommandError>, String) {
    let (shell, _) = crate::command::shell(std::env::var_os("PATH").as_deref(), workspace).unwrap();
    run_with(&shell, workspace, command, stop)
}

/// Runs `command` in the PowerShell at `shell`.
fn run_with(
    shell: &Path,
    workspace: &Path,
    command: &str,
    stop: &Stop,
) -> (Result<Exit, CommandError>, String) {
    let environment = Environment::new(std::env::vars_os(), &[]);
    let mut printed = Vec::new();
    let ended = run(
        Launch::plain(shell, command, workspace, &environment),
        stop,
        &mut |bytes| printed.extend_from_slice(bytes),
    );
    (ended, String::from_utf8_lossy(&printed).into_owned())
}

fn within(seconds: u64) -> Stop {
    Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(seconds),
    )
}

/// A command that starts a PowerShell sleeping a minute, writes its process
/// id to `pid` in the workspace, then runs `then`.
fn starting_a_sleeper(then: &str) -> String {
    format!(
        "$p = Start-Process -PassThru -NoNewWindow powershell -ArgumentList '-NoProfile','-Command','Start-Sleep 60'; Set-Content pid $p.Id; {then}"
    )
}

/// Whether the process whose id `file` holds ends within a second.
fn gone(file: &Path) -> bool {
    let pid = fs::read_to_string(file).unwrap().trim().parse().unwrap();
    ends_within(pid, Duration::from_secs(1))
}

#[test]
fn both_streams_arrive_on_one_pipe_in_the_workspace() {
    let workspace = Scratch::created("runner");
    let (ended, printed) = run_in(
        &workspace,
        "Write-Output out; [Console]::Error.WriteLine('err'); Write-Output (Get-Location).Path",
        &within(30),
    );
    assert_eq!(ended.unwrap(), Exit::Code(0));
    assert!(
        printed.contains("out") && printed.contains("err"),
        "{printed}"
    );
    assert!(
        printed.contains(&*workspace.file_name().unwrap().to_string_lossy()),
        "{printed}"
    );
}

#[test]
fn windows_powershell_and_powershell_7_each_run_a_command_and_a_script() {
    let workspace = Scratch::created("runner");
    fs::write(workspace.join("shim.ps1"), "Write-Output shimmed").unwrap();
    let windows = Path::new(&std::env::var_os("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let (found, kind) =
        crate::command::shell(std::env::var_os("PATH").as_deref(), &workspace).unwrap();
    assert_eq!(kind, openclank_core::tools::command::Shell::PowerShell);
    for (shell, major) in [(windows, "5"), (found, "7")] {
        let (ended, printed) = run_with(
            &shell,
            &workspace,
            r"$PSVersionTable.PSVersion.Major; .\shim.ps1; [Console]::WriteLine([char]0x00E9); Write-Output ([char]0x00FC)",
            &within(30),
        );
        assert_eq!(ended.unwrap(), Exit::Code(0), "{}", shell.display());
        assert!(printed.starts_with(major), "{}: {printed}", shell.display());
        assert!(
            printed.contains('\u{e9}') && printed.contains('\u{fc}'),
            "{}: {printed}",
            shell.display()
        );
        assert!(
            printed.contains("shimmed"),
            "{}: {printed}",
            shell.display()
        );
    }
}

#[test]
fn the_exit_status_is_powershells_own() {
    let workspace = Scratch::created("runner");
    let status = |command| run_in(&workspace, command, &within(30)).0.unwrap();
    assert_ne!(status("cmd /c exit 3"), Exit::Code(0));
    assert_eq!(status("cmd /c exit 3; Write-Output after"), Exit::Code(0));
    assert_eq!(status("exit 7"), Exit::Code(7));
}

#[test]
fn what_the_program_leaves_running_ends_when_it_exits() {
    let workspace = Scratch::created("runner");
    let (ended, _) = run_in(&workspace, &starting_a_sleeper("exit 0"), &within(30));
    assert_eq!(ended.unwrap(), Exit::Code(0));
    assert!(gone(&workspace.join("pid")));
}

#[test]
fn a_timeout_ends_the_command() {
    let workspace = Scratch::created("runner");
    let started = Instant::now();
    let (ended, _) = run_in(&workspace, "Start-Sleep 60", &within(1));
    assert!(matches!(
        ended,
        Err(CommandError::Stopped(Stopped::TimedOut))
    ));
    // Well before the command would have ended by itself.
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[test]
fn a_cancel_ends_everything_the_command_started_at_once_and_keeps_the_output() {
    let workspace = Scratch::created("runner");
    let token = CancellationToken::new();
    // The longest timeout a model may set: a cancel doesn't wait on it.
    let stop = Stop::new(token.clone(), Instant::now() + Duration::from_secs(3600));
    let pid = workspace.join("pid");
    let watched = pid.clone();
    let cancel = thread::spawn(move || {
        while !watched.exists() {
            thread::sleep(POLL);
        }
        token.cancel();
        Instant::now()
    });
    // Printed before `pid` is written, so before the cancel, however long
    // PowerShell takes to start.
    let command = format!(
        "Write-Output ready; {}",
        starting_a_sleeper("Start-Sleep 60")
    );
    let (ended, printed) = run_in(&workspace, &command, &stop);
    let cancelled = cancel.join().unwrap();
    assert!(matches!(
        ended,
        Err(CommandError::Stopped(Stopped::Cancelled))
    ));
    assert!(cancelled.elapsed() < Duration::from_secs(1));
    assert!(printed.contains("ready"), "{printed}");
    assert!(gone(&pid));
}

#[test]
fn a_stop_during_output_faster_than_it_is_read_leaves_little_to_pass_on() {
    const CANCELLED_AT: usize = 25;
    let workspace = Scratch::created("runner");
    let token = CancellationToken::new();
    let stop = Stop::new(token.clone(), Instant::now() + Duration::from_secs(300));
    let (shell, _) =
        crate::command::shell(std::env::var_os("PATH").as_deref(), &workspace).unwrap();
    let environment = Environment::new(std::env::vars_os(), &[]);
    let mut chunks = 0;
    let ended = run(
        Launch::plain(
            &shell,
            "while ($true) { 'x' * 65536 }",
            &workspace,
            &environment,
        ),
        &stop,
        // Slower than the command writes, and cancelled half a second in,
        // long enough for output to pile up unless the command is held back.
        &mut |_| {
            chunks += 1;
            thread::sleep(Duration::from_millis(20));
            if chunks == CANCELLED_AT {
                token.cancel();
            }
        },
    );
    assert!(matches!(
        ended,
        Err(CommandError::Stopped(Stopped::Cancelled))
    ));
    // What waited in the queue, the bufferful its reader held and what was
    // left in the pipe, which is counted rather than timed: how long the
    // command takes to end is up to the computer.
    let after = chunks - CANCELLED_AT;
    assert!(after <= 2 * QUEUED, "{after} bufferfuls after the cancel");
}
