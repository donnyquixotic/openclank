use std::cell::{Cell, RefCell};
use std::io::{self, Read as _};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction};
use nix::sys::wait::{Id, WaitPidFlag, waitid};
use nix::unistd::{Pid, getppid};

use super::{Cause, identity, initialize};

#[derive(Clone, Copy)]
pub(crate) enum Disposition {
    Waitable,
    Ignored,
    NoChildWait,
}

#[expect(
    unsafe_code,
    reason = "The audited Linux supervisor fixture establishes fixed child-creation dispositions in an isolated process."
)]
pub(crate) fn install(disposition: Disposition) -> Result<(), Errno> {
    let (handler, flags) = match disposition {
        Disposition::Waitable => (SigHandler::SigDfl, SaFlags::empty()),
        Disposition::Ignored => (SigHandler::SigIgn, SaFlags::empty()),
        Disposition::NoChildWait => (SigHandler::SigDfl, SaFlags::SA_NOCLDWAIT),
    };
    let action = SigAction::new(handler, flags, SigSet::empty());
    // SAFETY: This isolated fixture uses initialized actions and kernel sentinels only, never a Rust callback or a previous handler.
    unsafe { sigaction(Signal::SIGCHLD, &action) }.map(|_previous| ())
}

struct Target(Option<Pid>);

impl Target {
    fn cleanup(
        &mut self,
        restore: impl FnOnce() -> Result<(), Errno>,
        query: impl FnOnce(Pid) -> Result<(), Errno>,
        signal: impl FnOnce(Pid) -> Result<(), Errno>,
    ) -> Result<(), Errno> {
        let Some(pid) = self.0 else {
            return Ok(());
        };
        if pid.as_raw() <= 0 {
            return Err(Errno::EINVAL);
        }
        restore()?;
        match query(pid) {
            Ok(()) => signal(pid),
            Err(Errno::ECHILD) => {
                self.0 = None;
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

fn member(pid: Pid) -> Result<(), Errno> {
    if pid.as_raw() <= 0 {
        return Err(Errno::EINVAL);
    }
    waitid(
        Id::Pid(pid),
        WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT,
    )
    .map(|_| ())
}

struct Probe {
    child: Child,
    target: Target,
}

impl Probe {
    fn start(root: &Path, script: &str) -> Self {
        let child = Command::new("/bin/sh")
            .args(["-c", script])
            .env_clear()
            .env("HOME", root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = Pid::from_raw(i32::try_from(child.id()).unwrap());
        Self {
            child,
            target: Target(Some(pid)),
        }
    }

    fn outcome(&mut self) -> io::Result<std::process::ExitStatus> {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    self.target.0 = None;
                    return Ok(status);
                }
                Err(error) if error.raw_os_error() == Some(libc::ECHILD) => {
                    self.target.0 = None;
                    return Err(error);
                }
                Err(error) if error.kind() != io::ErrorKind::Interrupted => return Err(error),
                Ok(None) | Err(_) => {}
            }
            assert!(Instant::now() < deadline, "probe deadline");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(2);
        let _ = self.target.cleanup(
            || install(Disposition::Waitable),
            member,
            |pid| {
                let pid = rustix::process::Pid::from_raw(pid.as_raw()).ok_or(Errno::EINVAL)?;
                rustix::process::kill_process(pid, rustix::process::Signal::KILL)
                    .map_err(|error| Errno::from_raw(error.raw_os_error()))
            },
        );
        while self.target.0.is_some() && Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(Some(_)) | Err(_) => {
                    self.target.0 = None;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }
}

#[test]
fn native_child_reaping_fixture() {
    let Ok(mode) = std::env::var("OCLANK_REAPING_MODE") else {
        return;
    };
    let root = std::env::var_os("OCLANK_REAPING_HOME").unwrap();
    if mode == "identity" {
        let before = identity().unwrap();
        let name = c"\xff ) name";
        std::fs::write("/proc/self/comm", name.to_bytes()).unwrap();
        assert_eq!(
            std::fs::read("/proc/self/comm").unwrap(),
            [name.to_bytes(), b"\n"].concat()
        );
        let stat = std::fs::read("/proc/self/stat").unwrap();
        assert!(
            stat.windows(name.to_bytes().len())
                .any(|bytes| bytes == name.to_bytes())
        );
        assert_eq!(identity().unwrap(), before);
        return;
    }
    if mode == "wrong-parent" {
        assert!(matches!(
            initialize(u32::try_from(getppid().as_raw()).unwrap() + 1),
            Err(Cause::Parent)
        ));
        return;
    }
    let disposition = match mode.as_str() {
        "ignored" => Disposition::Ignored,
        "nocldwait" => Disposition::NoChildWait,
        _ => panic!("unknown fixture mode"),
    };
    install(disposition).unwrap();
    let mut before = Probe::start(Path::new(&root), "exit 17");
    assert_eq!(
        before.outcome().unwrap_err().raw_os_error(),
        Some(libc::ECHILD)
    );
    assert!(before.target.0.is_none());
    nix::sys::prctl::set_child_subreaper(false).unwrap();
    nix::sys::prctl::set_pdeathsig(None::<Signal>).unwrap();
    assert!(!nix::sys::prctl::get_child_subreaper().unwrap());
    assert_eq!(nix::sys::prctl::get_pdeathsig().unwrap(), None);
    initialize(u32::try_from(getppid().as_raw()).unwrap()).unwrap();
    assert!(nix::sys::prctl::get_child_subreaper().unwrap());
    assert_eq!(
        nix::sys::prctl::get_pdeathsig().unwrap(),
        Some(Signal::SIGKILL)
    );
    let mut after = Probe::start(Path::new(&root), "exit 23");
    assert_eq!(after.outcome().unwrap().code(), Some(23));
    assert!(after.target.0.is_none());
}

struct Fixture(Child);

impl Drop for Fixture {
    fn drop(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(2);
        let pid = Pid::from_raw(i32::try_from(self.0.id()).unwrap());
        if member(pid).is_ok() {
            let _ = self.0.kill();
        }
        while Instant::now() < deadline {
            match self.0.try_wait() {
                Ok(Some(_)) | Err(_) => break,
                Ok(None) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }
}

fn fixture(mode: &str) {
    let root = crate::fixture::Scratch::created("supervisor-reaping");
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "command::supervisor::entry::tests::native_child_reaping_fixture",
            "--nocapture",
        ])
        .env_clear()
        .env("HOME", &*root)
        .env("OCLANK_REAPING_MODE", mode)
        .env("OCLANK_REAPING_HOME", &*root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut child = Fixture(child);
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "signal fixture deadline");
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
    assert!(status.success(), "signal fixture: {status:?}\n{errors}");
}

#[test]
fn ignored_sigchld_initialization_retains_exit() {
    fixture("ignored");
}

#[test]
fn nocldwait_initialization_retains_exit() {
    fixture("nocldwait");
}

#[test]
fn autoreaping_fixture_cleanup_never_signals_reused_pid() {
    let pid = Pid::from_raw(7);
    let mut target = Target(Some(pid));
    let automatic = Cell::new(true);
    let generation = Cell::new(0);
    let confirmed = Cell::new(None);
    let events = RefCell::new(Vec::new());
    target
        .cleanup(
            || {
                events.borrow_mut().push("restore");
                automatic.set(false);
                Ok(())
            },
            |candidate| {
                events.borrow_mut().push("member");
                assert_eq!(candidate, pid);
                confirmed.set(Some(generation.get()));
                Ok(())
            },
            |candidate| {
                events.borrow_mut().push("signal");
                assert_eq!(candidate, pid);
                if automatic.get() {
                    generation.set(generation.get() + 1);
                }
                assert_eq!(confirmed.get(), Some(generation.get()), "signal reused PID");
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(*events.borrow(), ["restore", "member", "signal"]);
    events.borrow_mut().clear();
    assert_eq!(
        target.cleanup(
            || {
                events.borrow_mut().push("restore");
                Err(Errno::EPERM)
            },
            |_| { panic!("query after failed restore") },
            |_| { panic!("signal after failed restore") }
        ),
        Err(Errno::EPERM)
    );
    assert_eq!(*events.borrow(), ["restore"]);
    target
        .cleanup(
            || Ok(()),
            |_| Err(Errno::ECHILD),
            |_| panic!("signal after ECHILD"),
        )
        .unwrap();
    assert!(target.0.is_none());
    generation.set(1);
    target
        .cleanup(
            || panic!("restore retired target"),
            |_| panic!("query retired target"),
            |_| panic!("signal retired target"),
        )
        .unwrap();
}

#[test]
fn signal_fixture_rejects_nonpositive_cleanup_targets() {
    for raw in [0, -1, -7] {
        let mut target = Target(Some(Pid::from_raw(raw)));
        assert_eq!(
            target.cleanup(
                || panic!("restore invalid target"),
                |_| panic!("query invalid target"),
                |_| panic!("signal invalid target")
            ),
            Err(Errno::EINVAL)
        );
    }
}

#[test]
fn identity_records_actual_pid_kernel_start_ticks_and_boot_id() {
    let actual = identity().unwrap();
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
    let ticks = stat
        .split_ascii_whitespace()
        .nth(21)
        .unwrap()
        .parse::<u64>()
        .unwrap();
    assert_eq!(actual.pid, std::process::id());
    assert_eq!(actual.start_time, ticks);
    assert_eq!(
        actual.boot_id,
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .unwrap()
            .trim()
    );
}

#[test]
fn identity_ignores_raw_nonutf8_comm_and_parentheses() {
    fixture("identity");
}

#[test]
fn initialization_refuses_a_different_kernel_parent() {
    fixture("wrong-parent");
}
