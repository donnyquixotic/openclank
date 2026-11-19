//! D81's tests inside the Linux sandbox: a stop reaches every process in
//! the command's PID namespace, interrupting first, and nothing outlives
//! the command or a killed `oclank`.

use std::thread;

use oclank_core::tools::Stopped;

use super::*;

/// Set in the environment of [`child`] when it is to run a command and be
/// killed.
const CHILD: &str = "OCLANK_SANDBOX_TEST_CHILD";

/// Whether a live process runs `sleep <duration>`, the duration serving as
/// a name no other test uses.
fn running(duration: &str) -> bool {
    let wanted = format!("sleep\0{duration}\0");
    fs::read_dir("/proc")
        .unwrap()
        .filter_map(Result::ok)
        .any(|entry| {
            fs::read(entry.path().join("cmdline")).is_ok_and(|line| line == wanted.as_bytes())
                && fs::read_to_string(entry.path().join("stat")).is_ok_and(|stat| {
                    stat.rsplit_once(") ")
                        .is_some_and(|(_, rest)| !rest.starts_with('Z'))
                })
        })
}

/// Waits up to `time` for `done`.
fn eventually(time: Duration, done: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + time;
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        thread::sleep(Duration::from_millis(5));
    }
    done()
}

/// How a run stopped by a cancel ended, and how long the stop took.
struct Ended {
    ended: Result<Exit, CommandError>,
    took: Duration,
}

/// Runs `command` in the sandbox under `shell`, cancelling it once `ready`
/// holds, or after a second without it.
fn cancelled_when(
    fixture: &Fixture,
    shell: &str,
    command: &str,
    ready: impl Fn() -> bool + Send + 'static,
) -> Ended {
    let stop = within(Duration::from_secs(20));
    let token = stop.cancel().clone();
    let canceller = thread::spawn(move || {
        let became_ready = eventually(Duration::from_secs(10), ready);
        token.cancel();
        became_ready.then(Instant::now)
    });
    let ended = runner::run(fixture.launch(shell, command), &stop, &mut |_| {});
    let cancelled_at = canceller
        .join()
        .unwrap()
        .expect("the command never got ready");
    Ended {
        ended,
        took: cancelled_at.elapsed(),
    }
}

/// Each scenario of the I1 spike, with the `sleep` durations it starts:
/// a foreground child, a background one, one that ignores INT and TERM,
/// two `setsid` children and a double-forked daemon.
fn scenarios(base: u32) -> [(String, Vec<String>); 5] {
    let mark = |n: u32| format!("{base}.{n}");
    let (one, two) = (mark(1), mark(2));
    [
        (format!("sleep {one}"), vec![one.clone()]),
        (format!("sleep {one} & wait"), vec![one.clone()]),
        (
            format!("trap '' INT TERM; sleep {one} & sleep {two}"),
            vec![one.clone(), two.clone()],
        ),
        (
            format!("setsid sleep {one} & setsid sleep {two} & wait"),
            vec![one.clone(), two.clone()],
        ),
        (
            format!("(setsid sh -c 'sleep {one}' &); sleep {two}"),
            vec![one, two],
        ),
    ]
}

fn all_running(marks: &[String]) -> impl Fn() -> bool + Send + 'static {
    let marks = marks.to_vec();
    move || marks.iter().all(|mark| running(mark))
}

fn none_within_a_second(marks: &[String]) -> bool {
    eventually(Duration::from_secs(1), || {
        !marks.iter().any(|mark| running(mark))
    })
}

#[test]
fn a_cancel_leaves_no_process_of_any_scenario() {
    let fixture = Fixture::new();
    for (command, marks) in scenarios(41) {
        let Ended { ended, .. } =
            cancelled_when(&fixture, "/bin/bash", &command, all_running(&marks));
        assert!(
            matches!(ended, Err(CommandError::Stopped(Stopped::Cancelled))),
            "{command}"
        );
        assert!(none_within_a_second(&marks), "{command}");
    }
}

#[test]
fn a_timeout_leaves_no_process_of_any_scenario() {
    let fixture = Fixture::new();
    for (command, marks) in scenarios(42) {
        let seen = thread::spawn({
            let started = all_running(&marks);
            move || eventually(Duration::from_secs(10), started)
        });
        let (ended, _) = fixture.run_until(&command, &within(Duration::from_millis(750)));
        assert!(seen.join().unwrap(), "{command} never started");
        assert!(
            matches!(ended, Err(CommandError::Stopped(Stopped::TimedOut))),
            "{command}"
        );
        assert!(none_within_a_second(&marks), "{command}");
    }
}

#[test]
fn a_stop_interrupts_inside_so_a_cleanup_handler_runs_and_one_that_ignores_it_is_killed() {
    let fixture = Fixture::new();
    let Ended { ended, .. } = cancelled_when(
        &fixture,
        "/bin/bash",
        "sh -c \"trap 'echo cleaned > cleaned; exit 1' INT; sleep 43.1 & wait\"",
        all_running(&["43.1".to_owned()]),
    );
    assert!(matches!(
        ended,
        Err(CommandError::Stopped(Stopped::Cancelled))
    ));
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("cleaned")).unwrap(),
        "cleaned\n"
    );
    let Ended { took, .. } = cancelled_when(
        &fixture,
        "/bin/bash",
        "trap '' INT; sleep 43.2",
        all_running(&["43.2".to_owned()]),
    );
    assert!(took < Duration::from_secs(1), "{took:?}");
}

#[test]
fn a_git_commit_stopped_in_its_hook_inside_leaves_no_index_lock() {
    for shell in ["/bin/bash", "/bin/sh"] {
        for command in ["git commit -qam two", "git commit -qam two; true"] {
            let fixture = Fixture::new();
            fixture.git(&["init", "--quiet"]);
            fs::write(fixture.workspace.join("file"), "one\n").unwrap();
            fixture.git(&["add", "file"]);
            fixture.git(&["commit", "--quiet", "-m", "one"]);
            fs::write(fixture.workspace.join("file"), "two\n").unwrap();
            // The hooks directory is read-only inside, so the hook is put
            // there from outside.
            let hook = fixture.workspace.join(".git/hooks/pre-commit");
            fs::write(&hook, "#!/bin/sh\n: > ready\nsleep 30\n").unwrap();
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
            let ready = fixture.workspace.join("ready");
            let Ended { ended, .. } =
                cancelled_when(&fixture, shell, command, move || ready.exists());
            assert!(
                matches!(ended, Err(CommandError::Stopped(Stopped::Cancelled))),
                "{shell} {command}: {ended:?}"
            );
            assert!(
                !fixture.workspace.join(".git/index.lock").exists(),
                "{shell} {command}"
            );
        }
    }
}

#[test]
fn stopping_one_command_touches_no_other_command_and_no_process_outside() {
    let fixture = Fixture::new();
    let mut outside = Command::new("sleep").arg("30").spawn().unwrap();
    thread::scope(|scope| {
        let other = scope.spawn(|| fixture.run("sleep 0.5; echo survived"));
        let Ended { ended, .. } = cancelled_when(
            &fixture,
            "/bin/bash",
            "sleep 44.1",
            all_running(&["44.1".to_owned()]),
        );
        assert!(matches!(
            ended,
            Err(CommandError::Stopped(Stopped::Cancelled))
        ));
        assert_eq!(
            other.join().unwrap(),
            (Exit::Code(0), "survived\n".to_owned())
        );
    });
    assert!(outside.try_wait().unwrap().is_none());
    outside.kill().unwrap();
    outside.wait().unwrap();
}

#[test]
fn nothing_a_command_leaves_in_the_background_runs_after_it_returns() {
    let fixture = Fixture::new();
    assert_eq!(fixture.run("sleep 45.1 & sleep 0.2").0, Exit::Code(0));
    assert!(none_within_a_second(&["45.1".to_owned()]));
}

/// Runs a sandboxed command until it is killed, when [`CHILD`] is set.
#[test]
fn child() {
    if std::env::var_os(CHILD).is_some() {
        let fixture = Fixture::new();
        fixture.run("sleep 46.1 & sleep 46.2");
    }
}

#[test]
fn nothing_outlives_an_oclank_killed_during_a_command() {
    // The child's own scratch directories land here and leave with it.
    let scratch = Scratch::created("sandbox-child");
    let mut killed = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "command::sandbox::tests::stopping::child",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env("TMPDIR", &*scratch)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let marks = ["46.1".to_owned(), "46.2".to_owned()];
    assert!(eventually(Duration::from_secs(10), all_running(&marks)));
    killed.kill().unwrap();
    killed.wait().unwrap();
    assert!(eventually(Duration::from_secs(2), || !marks
        .iter()
        .any(|mark| running(mark))));
}
