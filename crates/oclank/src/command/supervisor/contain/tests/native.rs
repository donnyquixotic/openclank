use std::fs;
use std::io::{Read, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

const FIXTURE: &str = "command::supervisor::contain::tests::native::native_containment_fixture";

fn command(role: &str, root: &Path) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", FIXTURE, "--nocapture"])
        .env_clear()
        .env("HOME", root)
        .env("OCLANK_CONTAIN_ROLE", role)
        .env("OCLANK_CONTAIN_ROOT", root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn until(timeout: Duration, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !ready() {
        assert!(Instant::now() < deadline, "native fixture deadline");
        std::thread::sleep(Duration::from_millis(1));
    }
}

struct ChildGuard(Option<Child>);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            let deadline = Instant::now() + Duration::from_secs(2);
            if let Ok(raw) = i32::try_from(child.id())
                && cleanup_can_signal(Pid::from_raw(raw), deadline)
            {
                let _ = child.kill();
            }
            while Instant::now() < deadline {
                match child.try_wait() {
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Ok(Some(_)) | Err(_) => break,
                    Ok(None) => std::thread::sleep(Duration::from_millis(1)),
                }
            }
        }
    }
}

struct TreeCleanup;

impl Drop for TreeCleanup {
    fn drop(&mut self) {
        let deadline = Instant::now() + BUDGET;
        while Instant::now() < deadline {
            cleanup_direct_children(deadline);
            match waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)) {
                Err(Errno::ECHILD) => break,
                Ok(WaitStatus::StillAlive) => std::thread::sleep(Duration::from_millis(1)),
                Ok(_) | Err(_) => {}
            }
        }
    }
}

fn cleanup_direct_children(deadline: Instant) {
    let Ok(entries) = fs::read_dir("/proc") else {
        return;
    };
    for entry in entries.flatten() {
        if Instant::now() >= deadline {
            break;
        }
        let Some(raw) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i32>().ok())
        else {
            continue;
        };
        if raw <= 0 {
            continue;
        }
        let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let parent = stat
            .rsplit_once(')')
            .and_then(|(_, tail)| tail.split_ascii_whitespace().nth(1))
            .and_then(|value| value.parse::<i32>().ok());
        if parent == Some(getpid().as_raw())
            && cleanup_can_signal(Pid::from_raw(raw), deadline)
            && let Some(pid) = rustix::process::Pid::from_raw(raw)
        {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
    }
}

fn cleanup_can_signal(pid: Pid, deadline: Instant) -> bool {
    if pid.as_raw() <= 0 {
        return false;
    }
    while Instant::now() < deadline {
        match waitid(
            Id::Pid(pid),
            WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT,
        ) {
            Ok(_) => return true,
            Err(Errno::EINTR) => {}
            Err(_) => return false,
        }
    }
    false
}

#[test]
#[expect(
    clippy::zombie_processes,
    reason = "The intermediaries exit so the subreaper, not their parent, reaps these children."
)]
fn native_containment_fixture() {
    let Ok(role) = std::env::var("OCLANK_CONTAIN_ROLE") else {
        return;
    };
    let root = std::env::var_os("OCLANK_CONTAIN_ROOT").unwrap();
    let root = Path::new(&root);
    match role.as_str() {
        "reaper" => reaper(root),
        "forker" => {
            let _orphan = command("middle", root).spawn().unwrap();
        }
        "middle" => {
            let _orphan = command("leaf", root).spawn().unwrap();
        }
        "leaf" => leaf(root),
        _ => panic!("unknown native fixture role"),
    }
}

fn leaf(root: &Path) {
    nix::unistd::setsid().unwrap();
    let term = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGTERM, Arc::clone(&term)).unwrap();
    fs::write(root.join("leaf.tmp"), std::process::id().to_string()).unwrap();
    fs::rename(root.join("leaf.tmp"), root.join("leaf")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut acknowledged = false;
    while Instant::now() < deadline {
        if term.load(Ordering::SeqCst) && !acknowledged {
            fs::write(root.join("term-seen"), b"ignored").unwrap();
            acknowledged = true;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn reaper(root: &Path) {
    nix::sys::prctl::set_child_subreaper(true).unwrap();
    let _cleanup = TreeCleanup;
    let mut child = ChildGuard(Some(
        command("forker", root).process_group(0).spawn().unwrap(),
    ));
    let original_group = child.0.as_ref().unwrap().id();
    until(Duration::from_secs(5), || {
        child.0.as_mut().unwrap().try_wait().unwrap().is_some()
    });
    until(Duration::from_secs(5), || root.join("leaf").exists());
    let raw = fs::read_to_string(root.join("leaf"))
        .unwrap()
        .parse::<i32>()
        .unwrap();
    assert!(raw > 0);
    let pid = Pid::from_raw(raw);
    until(Duration::from_secs(5), || {
        let stat = fs::read_to_string(format!("/proc/{raw}/stat")).unwrap();
        proc::parent(stat.as_bytes(), pid).unwrap() == getpid()
    });
    let group = nix::unistd::getpgid(Some(pid)).unwrap();
    assert_eq!(group, pid);
    assert_ne!(u32::try_from(group.as_raw()).unwrap(), original_group);
    rustix::process::kill_process(signal_target(pid).unwrap(), rustix::process::Signal::TERM)
        .unwrap();
    until(Duration::from_secs(5), || root.join("term-seen").exists());
    assert!(Path::new(&format!("/proc/{raw}")).exists());
    contain_descendants().unwrap();
    assert!(!Path::new(&format!("/proc/{raw}")).exists());
    assert_eq!(
        waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)),
        Err(Errno::ECHILD)
    );
    fs::write(root.join("result"), b"reaped detached double-fork leaf").unwrap();
}

#[test]
fn native_containment_reaps_double_fork_setsid_term_ignoring_descendants() {
    let root = crate::fixture::Scratch::created("contain-native");
    let mut child = ChildGuard(Some(
        command("reaper", &root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    ));
    until(Duration::from_secs(15), || {
        child.0.as_mut().unwrap().try_wait().unwrap().is_some()
    });
    let mut fixture = child.0.take().unwrap();
    let status = fixture.wait().unwrap();
    let mut errors = String::new();
    fixture
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut errors)
        .unwrap();
    assert!(status.success(), "native fixture: {status:?}\n{errors}");
    assert_eq!(
        fs::read(root.join("result")).unwrap(),
        b"reaped detached double-fork leaf"
    );
}

#[test]
fn membership_does_not_reap() {
    assert_eq!(membership(getpid()), Err(Errno::ECHILD));
    let root = crate::fixture::Scratch::created("contain-membership");
    let mut child = ChildGuard(Some(
        Command::new("/bin/sh")
            .args(["-c", "read line; exit 7"])
            .env_clear()
            .env("HOME", &*root)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    ));
    let raw = i32::try_from(child.0.as_ref().unwrap().id()).unwrap();
    let pid = Pid::from_raw(raw);
    let mut input = child.0.as_mut().unwrap().stdin.take().unwrap();
    let (release, receiver) = std::sync::mpsc::sync_channel(1);
    let watchdog = std::thread::spawn(move || {
        let _ = receiver.recv_timeout(Duration::from_secs(5));
        input.write_all(b"ready\n")
    });
    assert_eq!(membership(pid), Ok(()));
    assert!(child.0.as_mut().unwrap().try_wait().unwrap().is_none());
    assert_eq!(membership(getpid()), Err(Errno::ECHILD));
    release.send(()).unwrap();
    watchdog.join().unwrap().unwrap();
    until(Duration::from_secs(5), || {
        match waitid(
            Id::Pid(pid),
            WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT,
        )
        .unwrap()
        {
            WaitStatus::Exited(_, 7) => true,
            WaitStatus::StillAlive => false,
            other => panic!("unexpected fixture status: {other:?}"),
        }
    });
    assert_eq!(membership(pid), Ok(()));
    assert_eq!(membership(pid), Ok(()));
    let status = child.0.as_mut().unwrap().wait().unwrap();
    assert_eq!(status.code(), Some(7));
}
