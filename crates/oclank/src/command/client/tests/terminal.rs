//! An owned controlling terminal distinguishes inherited shell execution from detached Git execution.

use super::*;
use crate::command::transport::Terminal as Mode;
use crate::native_fatal::terminal::Terminal;
use portable_pty::CommandBuilder;
use std::os::unix::process::CommandExt as _;

#[test]
fn git_has_no_controlling_terminal_while_shell_keeps_its_existing_terminal() {
    let root = Scratch::created("git-terminal");
    fs::create_dir(root.join("work")).unwrap();
    let mut command = CommandBuilder::new(std::env::current_exe().unwrap());
    command.env_clear();
    command.args([
        "--exact",
        "command::client::tests::native_client_fixture",
        "--nocapture",
    ]);
    command.env("OCLANK_CLIENT_ROOT", root.as_ref());
    command.env("OCLANK_CLIENT_CASE", "git-terminal");
    command.env("OCLANK_CLIENT_BINARY", binary());
    let mut terminal = Terminal::spawn(&root, command);
    assert_eq!(terminal.wait(), 0, "{}", terminal.shown());
    assert!(terminal.cooked());
}

pub(super) fn native(root: &Path, executable: &Path) {
    assert!(
        fs::File::open("/dev/tty").is_ok(),
        "owned PTY must be a controlling terminal"
    );
    for terminal in [Mode::Inherited, Mode::Detached] {
        let (writer, _) = writer(root);
        let mut input = spec(
            root,
            "if (exec 3<>/dev/tty) 2>/dev/null; then printf inherited; else printf detached; fi",
            10000,
        );
        input.terminal = terminal;
        let result = run(
            executable,
            &input,
            &writer.capture_context(),
            &stop(10000),
            |supervisor, command| {
                assert_ne!(supervisor.pid, command.pid);
                assert_eq!(command.pid, command.pgid);
                true
            },
        )
        .unwrap();
        let (account, stdout, _, _) = result.into_parts();
        let Account::Report { report, .. } = account else {
            panic!("terminal report missing");
        };
        assert_eq!(report.exit, Exit::Code(0));
        assert_eq!(report.ownership, Ownership::Known);
        assert_eq!(
            stdout.unwrap().info().inline.text,
            if terminal == Mode::Inherited {
                "inherited"
            } else {
                "detached"
            }
        );
    }
    detachment_failure(root, executable);
}

fn detachment_failure(root: &Path, executable: &Path) {
    let mut input = spec(root, ": > unexpected-target", 10000);
    input.terminal = Mode::Detached;
    let path = root.join("invalid-group-spec");
    crate::command::transport::write_spec(fs::File::create(&path).unwrap(), &input).unwrap();
    let diagnostic = root.join("invalid-group-diagnostic");
    let mut child = Guard(
        Command::new(executable)
            .arg("sandbox-exec")
            .env_clear()
            .process_group(0)
            .stdin(fs::File::open(path).unwrap())
            .stdout(Stdio::null())
            .stderr(fs::File::create(&diagnostic).unwrap())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            assert!(!status.success());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "detachment failure must be finite"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!root.join("unexpected-target").exists());
    assert!(fs::read_to_string(diagnostic).unwrap().contains("Terminal"));
}

#[test]
fn detached_git_cancellation_reaps_a_double_fork_without_owning_an_ipc_browser() {
    driver("git-detached-tree");
}

pub(super) fn cancel_tree(root: &Path, executable: &Path) {
    nix::unistd::mkfifo(
        &root.join("browser-ipc"),
        nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
    )
    .unwrap();
    let mut existing = Guard(
        Command::new("/bin/sh")
            .args([
                "-c",
                "read request < browser-ipc; : > external-seen; exec sleep 60",
            ])
            .current_dir(root)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let (writer, _) = writer(root);
    let mut input = spec(
        root,
        "printf 'open\\n' > browser-ipc; /usr/bin/setsid -f /bin/sh -c 'echo $$ > browser-pid && : > browser-ready; exec sleep 60'; exec sleep 60",
        10000,
    );
    input.terminal = Mode::Detached;
    let stopping = stop(10000);
    let token = stopping.cancel().clone();
    let ready = root.join("browser-ready");
    let external = root.join("external-seen");
    let canceller = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        while (!ready.exists() || !external.exists()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(ready.exists(), "double-fork browser did not start");
        assert!(
            external.exists(),
            "IPC browser did not acknowledge its request"
        );
        token.cancel();
    });
    let result = run(
        executable,
        &input,
        &writer.capture_context(),
        &stopping,
        |_, _| true,
    )
    .unwrap();
    canceller.join().unwrap();
    let (account, _, _, _) = result.into_parts();
    let Account::Report { report, .. } = account else {
        panic!("detached cancellation report missing");
    };
    assert_eq!(report.completion, Completion::Cancelled);
    assert_eq!(report.ownership, Ownership::Known);
    assert!(root.join("external-seen").exists());
    assert!(
        existing.0.try_wait().unwrap().is_none(),
        "IPC recipient is outside the supervisor's tree"
    );
    let browser: u32 = fs::read_to_string(root.join("browser-pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        !Path::new("/proc").join(browser.to_string()).exists(),
        "detached browser must be reaped"
    );
    existing.0.kill().unwrap();
    existing.0.wait().unwrap();
}

#[test]
fn detached_git_lost_supervisor_preserves_unknown_ownership() {
    driver("git-detached-lost");
}

pub(super) fn lost(root: &Path, executable: &Path) {
    let (writer, _) = writer(root);
    let mut input = spec(root, "exec sleep 60", 10000);
    input.terminal = Mode::Detached;
    let mut command_pid = None;
    let result = run(
        executable,
        &input,
        &writer.capture_context(),
        &stop(10000),
        |identity, command| {
            command_pid = Some(command.pid);
            rustix::process::kill_process(
                rustix::process::Pid::from_raw(i32::try_from(identity.pid).unwrap()).unwrap(),
                rustix::process::Signal::KILL,
            )
            .unwrap();
            true
        },
    )
    .unwrap();
    let (account, _, _, _) = result.into_parts();
    assert!(matches!(account, Account::Lost { pgid: Some(_), .. }));
    assert!(crate::command::fixture_process::member(
        Pid::from_raw(i32::try_from(command_pid.unwrap()).unwrap()),
        Instant::now() + Duration::from_secs(2)
    ));
    drop(Cleanup);
}
