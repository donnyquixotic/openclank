use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::*;
use crate::fixture::Scratch;

fn within(seconds: u64) -> Stop {
    Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(seconds),
    )
}

fn hooks(dir: &Scratch) -> Hooks {
    Hooks::open(dir, &[]).unwrap()
}

#[test]
fn a_hook_reads_its_input_in_its_folder_and_answers_on_each_stream_apart() {
    let dir = Scratch::created("hook");
    std::fs::write(dir.join("marker"), "here").unwrap();
    let command = if cfg!(windows) {
        "[Console]::Out.Write([Console]::In.ReadToEnd() + (Get-Content marker)); [Console]::Error.Write('why'); exit 2"
    } else {
        "cat; cat marker; printf why >&2; exit 2"
    };
    let exit = hooks(&dir)
        .run(command, &dir, br#"{"tool_name":"Bash"}"#, &within(30))
        .unwrap();
    assert_eq!(exit.code, Some(2));
    assert_eq!(
        String::from_utf8_lossy(&exit.stdout).trim_end(),
        r#"{"tool_name":"Bash"}here"#
    );
    assert_eq!(String::from_utf8_lossy(&exit.stderr), "why");
}

#[test]
fn a_hook_past_its_time_is_stopped_and_says_so() {
    let dir = Scratch::created("hook-slow");
    let command = if cfg!(windows) {
        "Start-Sleep -Seconds 30"
    } else {
        "sleep 30"
    };
    let began = Instant::now();
    let stopped = hooks(&dir).run(command, &dir, b"", &within(1));
    assert!(matches!(stopped, Err(HookError::TimedOut)), "{stopped:?}");
    assert!(began.elapsed() < Duration::from_secs(10));
}

#[test]
fn what_a_hook_leaves_running_holding_its_output_ends_when_it_exits() {
    let dir = Scratch::created("hook-left");
    let command = if cfg!(windows) {
        "Start-Process -NoNewWindow powershell.exe -ArgumentList '-Command','Start-Sleep 2; Set-Content late yes'; exit 0"
    } else {
        "sleep 30 & exit 0"
    };
    let began = Instant::now();
    let exit = hooks(&dir).run(command, &dir, b"", &within(20)).unwrap();
    assert_eq!(exit.code, Some(0));
    assert!(began.elapsed() < Duration::from_secs(10));
    if cfg!(windows) {
        thread::sleep(Duration::from_secs(3));
        assert!(!dir.join("late").exists(), "it ended with the hook's job");
    }
}

#[cfg(unix)]
#[test]
fn hooks_run_in_bash_when_bash_is_there_and_keep_a_bound_of_their_output() {
    let dir = Scratch::created("hook-bash");
    let exit = hooks(&dir)
        .run(
            "[[ 1 == 1 ]] && head -c 3000000 /dev/zero; exit 2",
            &dir,
            b"",
            &within(30),
        )
        .unwrap();
    assert_eq!(exit.code, Some(2));
    assert_eq!(exit.stdout.len(), 1024 * 1024);
}

#[test]
fn a_hook_doesnt_see_the_provider_keys_variables() {
    let dir = Scratch::created("hook-env");
    let command = if cfg!(windows) {
        "[Console]::Out.Write(\"[$env:SERVICE_KEY][$env:KEPT]\")"
    } else {
        "printf '[%s][%s]' \"${SERVICE_KEY-}\" \"${KEPT-}\""
    };
    let test_variables = [("SERVICE_KEY", "secret"), ("KEPT", "kept")]
        .map(|(name, value)| (name.into(), value.into()));
    let hooks = Hooks {
        shell: hooks(&dir).shell,
        environment: Environment::new(
            std::env::vars_os().chain(test_variables),
            &["SERVICE_KEY".to_owned()],
        ),
    };
    let exit = hooks.run(command, &dir, b"", &within(30)).unwrap();
    assert_eq!(String::from_utf8_lossy(&exit.stdout), "[][kept]");
}

#[cfg(target_os = "linux")]
#[test]
fn a_hook_that_leaves_a_process_of_another_session_holding_its_output_answers_at_once() {
    let dir = Scratch::created("hook-detached");
    let command = "setsid sleep 60 & printf 'no force pushes' >&2; exit 2";
    let began = Instant::now();
    let exit = hooks(&dir).run(command, &dir, b"", &within(30)).unwrap();
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
    assert_eq!(exit.code, Some(2));
    assert_eq!(String::from_utf8_lossy(&exit.stderr), "no force pushes");
}

#[cfg(unix)]
#[test]
fn a_child_with_its_output_redirected_ends_when_the_hook_exits() {
    let dir = Scratch::created("hook-redirected");
    let command = "sleep 30 >/dev/null 2>&1 & echo $! > pid; exit 0";
    let exit = hooks(&dir).run(command, &dir, b"", &within(20)).unwrap();
    assert_eq!(exit.code, Some(0));
    let pid = std::fs::read_to_string(dir.join("pid")).unwrap();
    let alive = || {
        std::process::Command::new("kill")
            .args(["-0", pid.trim()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    // Killed, it may wait a moment to be reaped.
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(!alive());
}

#[test]
fn a_hook_stopped_or_past_its_time_before_it_starts_starts_nothing() {
    let dir = Scratch::created("hook-unstarted");
    // A shell that can't start tells a start apart from none.
    let hooks = Hooks {
        shell: dir.join("no-shell"),
        environment: Environment::new(std::env::vars_os(), &[]),
    };
    let cancelled = within(30);
    cancelled.cancel().cancel();
    let ran = hooks.run("true", &dir, b"", &cancelled);
    assert!(matches!(ran, Err(HookError::Stopped)), "{ran:?}");
    let expired = Stop::new(CancellationToken::new(), Instant::now());
    let ran = hooks.run("true", &dir, b"", &expired);
    assert!(matches!(ran, Err(HookError::TimedOut)), "{ran:?}");
}

#[test]
fn hooks_get_the_git_setting_only_where_the_workspace_has_no_repository_of_its_own() {
    let dir = Scratch::created("hook");
    let set = |hooks: Hooks| {
        hooks
            .environment
            .variables()
            .values()
            .any(|value| value == "safe.bareRepository")
    };
    assert!(set(hooks(&dir)));
    std::fs::create_dir(dir.join(".git")).unwrap();
    std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    assert!(!set(hooks(&dir)));
}
