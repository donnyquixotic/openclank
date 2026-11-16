use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read as _;
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::task::Poll;
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::fcntl::{FcntlArg, fcntl};
use nix::sys::wait::{WaitPidFlag, waitpid};
use nix::unistd::Pid;
use oclank_core::record::Exit;
use oclank_core::tools::Stopped;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::command::fixture_process::{Cleanup, Guard};
use crate::command::supervisor::{ChildDisposition, install_child_disposition};
use crate::command::transport::ReportFrame;
use crate::fixture::Scratch;

const FIXTURE: &str = "command::client::launch::tests::native_launch_fixture";

fn driver(case: &str) {
    let root = Scratch::created("client-launch");
    let executable = std::env::current_exe().unwrap();
    let binary = executable
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("oclank");
    assert!(binary.is_file(), "native binary was not built");
    let child = Command::new(executable)
        .args(["--exact", FIXTURE, "--nocapture"])
        .env_clear()
        .env("HOME", root.as_ref())
        .env("OCLANK_LAUNCH_ROOT", root.as_ref())
        .env("OCLANK_LAUNCH_CASE", case)
        .env("OCLANK_LAUNCH_BINARY", binary)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut child = Guard(child);
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "launch fixture deadline");
        std::thread::sleep(Duration::from_millis(1));
    };
    let mut errors = String::new();
    child
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut errors)
        .unwrap();
    assert!(
        status.success(),
        "launch fixture {case}: {status:?}\n{errors}"
    );
}

struct RestoreDisposition;

impl Drop for RestoreDisposition {
    fn drop(&mut self) {
        install_child_disposition(ChildDisposition::Waitable).unwrap();
    }
}

#[test]
fn native_launch_fixture() {
    let Ok(case) = std::env::var("OCLANK_LAUNCH_CASE") else {
        return;
    };
    let root = PathBuf::from(std::env::var_os("OCLANK_LAUNCH_ROOT").unwrap());
    nix::sys::prctl::set_child_subreaper(true).unwrap();
    let _cleanup = Cleanup;
    // Restore waitability before independent cleanup can confirm and signal numeric children.
    let _restore = RestoreDisposition;
    match case.as_str() {
        "stopped" => stopped(&root),
        "endpoints" => endpoints(&root),
        "ignored" => waitability(&root, ChildDisposition::Ignored),
        "nocldwait" => waitability(&root, ChildDisposition::NoChildWait),
        _ => panic!("unknown launch fixture"),
    }
    assert_eq!(
        waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)),
        Err(Errno::ECHILD)
    );
}

fn spec(root: &Path) -> SandboxSpec<'_> {
    SandboxSpec {
        terminal: transport::Terminal::Inherited,
        lookup: "/bin/sh".into(),
        argv: vec![
            "original word".into(),
            "-c".into(),
            ": > launched; exit 7".into(),
        ]
        .into(),
        cwd: root.to_str().unwrap().into(),
        environment: Cow::Owned(BTreeMap::from([(
            "HOME".into(),
            root.to_str().unwrap().into(),
        )])),
        timeout_ms: 2000,
        engine_pid: std::process::id(),
    }
}

fn stop() -> Stop {
    Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(5),
    )
}

fn script(root: &Path, body: &str) -> PathBuf {
    let path = root.join("supervisor");
    let quoted = root.to_str().unwrap().replace('\'', "'\\''");
    fs::write(&path, format!("#!/bin/sh\nroot='{quoted}'\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn stopped(root: &Path) {
    let executable = script(root, ": > \"$root/spawned\"");
    let cancelled = stop();
    cancelled.cancel().cancel();
    let expired = Stop::new(CancellationToken::new(), Instant::now());
    for (stop, expected) in [
        (&cancelled, Stopped::Cancelled),
        (&expired, Stopped::TimedOut),
    ] {
        assert!(
            matches!(spawn(&executable, &spec(root), stop), Err(Failure::Stopped(actual)) if actual == expected)
        );
        assert_eq!(
            waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)),
            Err(Errno::ECHILD)
        );
        assert!(!root.join("spawned").exists());
    }
    assert!(matches!(
        spawn(&root.join("absent"), &spec(root), &stop()),
        Err(Failure::Spawn(io::ErrorKind::NotFound))
    ));
}

fn until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !condition() {
        assert!(Instant::now() < deadline, "native launch progress deadline");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn drain(file: &mut File) -> Vec<u8> {
    let mut bytes = Vec::new();
    until(|| match file.read_to_end(&mut bytes) {
        Ok(_) => true,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            false
        }
        Err(error) => panic!("native pipe read: {error}"),
    });
    bytes
}

fn endpoints(root: &Path) {
    let executable = script(
        root,
        r#"
[ "$#" -eq 1 ] && [ "$1" = sandbox-exec ] || exit 91
[ "${HOME+x}" != x ] || exit 92
for entry in /proc/$PPID/fdinfo/*; do
    /bin/cat "$entry" > "$root/parent-${entry##*/}" 2>/dev/null || :
done
: > "$root/ready"
i=0
while [ ! -e "$root/read" ]; do
    i=$((i+1)); [ "$i" -lt 300 ] || exit 93
    /bin/sleep .01
done
/bin/cat > "$root/spec"
/bin/cat <&3 > "$root/control"
printf report
printf diagnostics >&2
"#,
    );
    let mut input = spec(root);
    input
        .environment
        .to_mut()
        .insert("PAD".into(), "x".repeat(131_072));
    let mut expected = Vec::new();
    transport::write_spec(&mut expected, &input).unwrap();
    let mut process = spawn(&executable, &input, &stop()).unwrap();
    until(|| root.join("ready").exists());
    assert_eq!(
        nix::unistd::getpgid(Some(Pid::from_raw(i32::try_from(process.pid).unwrap())))
            .unwrap()
            .as_raw(),
        i32::try_from(process.pid).unwrap()
    );
    check_endpoints(root, &process);
    fcntl(
        process.input.as_ref().unwrap().0.as_raw_fd(),
        FcntlArg::F_SETPIPE_SZ(4096),
    )
    .unwrap();
    process.deliver().unwrap();
    assert!(process.input.is_some());
    fs::write(root.join("read"), b"go").unwrap();
    until(|| {
        process.deliver().unwrap();
        process.input.is_none()
    });
    process.request_cancel();
    process.request_cancel();
    until(|| {
        process.send_cancel().unwrap();
        matches!(process.cancel, Cancel::Sent)
    });
    process.abandon();
    process.owner.terminal(Instant::now());
    until(|| process.owner.poll(Instant::now()).unwrap() == Poll::Ready(()));
    assert_eq!(fs::read(root.join("spec")).unwrap(), expected);
    assert_eq!(fs::read(root.join("control")).unwrap(), [1, 0, 0, 0, 1]);
    assert_eq!(drain(process.reports.as_mut().unwrap()), b"report");
    assert_eq!(drain(process.diagnostics.as_mut().unwrap()), b"diagnostics");
    process.close();
    assert!(
        process.input.is_none()
            && process.reports.is_none()
            && process.diagnostics.is_none()
            && process.control.is_none()
    );
}

fn check_endpoints(root: &Path, process: &Process) {
    let parent = [
        &process.input.as_ref().unwrap().0,
        process.reports.as_ref().unwrap(),
        process.diagnostics.as_ref().unwrap(),
        process.control.as_ref().unwrap(),
    ];
    for (child_fd, file) in parent.into_iter().enumerate() {
        let raw = file.as_raw_fd();
        let flags = fcntl(raw, FcntlArg::F_GETFL).unwrap();
        assert_ne!(flags & OFlag::O_NONBLOCK.bits(), 0);
        assert_ne!(fcntl(raw, FcntlArg::F_GETFD).unwrap() & libc::FD_CLOEXEC, 0);
        let snapshot = fs::read_to_string(root.join(format!("parent-{raw}"))).unwrap();
        let flags = snapshot
            .lines()
            .find_map(|line| line.strip_prefix("flags:\t"))
            .unwrap();
        assert_ne!(
            u32::from_str_radix(flags, 8).unwrap() & u32::try_from(libc::O_NONBLOCK).unwrap(),
            0
        );
        let pipe = fs::read_link(format!("/proc/self/fd/{raw}")).unwrap();
        assert_eq!(
            fs::read_link(format!("/proc/{}/fd/{child_fd}", process.pid)).unwrap(),
            pipe
        );
        for directory in [
            PathBuf::from("/proc/self/fd"),
            PathBuf::from(format!("/proc/{}/fd", process.pid)),
        ] {
            assert_eq!(
                fs::read_dir(directory)
                    .unwrap()
                    .filter(
                        |entry| fs::read_link(entry.as_ref().unwrap().path()).ok().as_ref()
                            == Some(&pipe)
                    )
                    .count(),
                1
            );
        }
    }
}

fn waitability(root: &Path, disposition: ChildDisposition) {
    install_child_disposition(disposition).unwrap();
    let mut proof = Command::new("/bin/true")
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    assert_eq!(proof.wait().unwrap_err().raw_os_error(), Some(libc::ECHILD));
    let binary = PathBuf::from(std::env::var_os("OCLANK_LAUNCH_BINARY").unwrap());
    let mut process = spawn(&binary, &spec(root), &stop()).unwrap();
    until(|| {
        process.deliver().unwrap();
        process.input.is_none()
    });
    process.owner.terminal(Instant::now());
    until(|| process.owner.poll(Instant::now()).unwrap() == Poll::Ready(()));
    assert!(root.join("launched").exists());
    let bytes = drain(process.reports.as_mut().unwrap());
    assert_eq!(drain(process.diagnostics.as_mut().unwrap()), [] as [u8; 0]);
    let mut reports = io::Cursor::new(bytes);
    let mut terminal = false;
    while let Some(frame) = transport::read_report(&mut reports).unwrap() {
        if let ReportFrame::Report(report) = frame {
            assert_eq!(report.exit, Exit::Code(7));
            terminal = true;
        }
    }
    assert!(terminal);
    process.close();
}

#[test]
fn stopped_native_launch_creates_no_child() {
    driver("stopped");
}
#[test]
fn native_launch_prepares_and_closes_private_endpoints() {
    driver("endpoints");
}
#[test]
fn native_launch_clears_inherited_ignored_sigchld() {
    driver("ignored");
}
#[test]
fn native_launch_clears_inherited_no_child_wait() {
    driver("nocldwait");
}
