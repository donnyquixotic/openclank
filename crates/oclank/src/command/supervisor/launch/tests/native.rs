use std::fs;
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::PermissionsExt as _;
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::sys::wait::{Id, WaitPidFlag, waitid};
use nix::unistd::Pid;

use super::*;
use crate::command::supervisor::io::Reports;

struct Running {
    process: Process,
    root: crate::fixture::Scratch,
    reaped: bool,
}

impl Running {
    fn start(failure: bool, spec: Vec<u8>) -> Self {
        let root = crate::fixture::Scratch::created("supervisor-launch");
        let path = root.join("helper");
        let quoted = root.to_str().unwrap().replace('\'', "'\\''");
        let input = if failure {
            "exec 0<&-\nprintf ready > \"$root/ready\"\n".to_owned()
        } else {
            "printf ready > \"$root/ready\"\nwhile [ ! -e \"$root/read\" ]; do :; done\n: > \"$root/spec\"\nwhile IFS= read -r line || [ -n \"$line\" ]; do printf '%s' \"$line\" >> \"$root/spec\"; done\nprintf out\nprintf error42 >&3\nexec 2>&-\nprintf launched > \"$root/launched\"\n".to_owned()
        };
        fs::write(&path, format!("#!/bin/sh\n[ \"$#\" -eq 1 ] && [ \"$1\" = command-exec ] || exit 91\n[ \"${{HOME+x}}\" != x ] || exit 92\nroot='{quoted}'\n{input}while [ ! -e \"$root/exit\" ]; do :; done\nexit 0\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            process: spawn(&path, spec).unwrap(),
            root,
            reaped: false,
        }
    }

    fn wait_for(&mut self, name: &str) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !self.root.join(name).exists() {
            assert!(self.process.child.try_wait().unwrap().is_none());
            assert!(Instant::now() < deadline, "helper witness {name}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn reap(&mut self) -> std::process::ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(status) = self.process.child.try_wait().unwrap() {
                self.reaped = true;
                return status;
            }
            assert!(Instant::now() < deadline, "helper exit deadline");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.reaped {
            return;
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        let pid = Pid::from_raw(i32::try_from(self.process.child.id()).unwrap());
        while Instant::now() < deadline {
            match waitid(
                Id::Pid(pid),
                WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT,
            ) {
                Ok(_) => {
                    let _ = self.process.child.kill();
                    break;
                }
                Err(Errno::EINTR) => {}
                Err(_) => return,
            }
        }
        while Instant::now() < deadline {
            match self.process.child.try_wait() {
                Ok(Some(_)) | Err(_) => break,
                Ok(None) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }
}

fn nonblocking_reader(pid: u32, child_fd: u8) {
    use nix::fcntl::{FcntlArg, OFlag, fcntl};
    let pipe = fs::read_link(format!("/proc/{pid}/fd/{child_fd}")).unwrap();
    let readers: Vec<_> = fs::read_dir("/proc/self/fd")
        .unwrap()
        .filter_map(|entry| {
            let path = entry.unwrap().path();
            if fs::read_link(&path).ok().as_ref() != Some(&pipe) {
                return None;
            }
            let fd = path
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .parse::<i32>()
                .unwrap();
            let flags = fcntl(fd, FcntlArg::F_GETFL).unwrap();
            (flags & libc::O_ACCMODE == libc::O_RDONLY).then_some(flags)
        })
        .collect();
    assert_ne!(readers, [] as [i32; 0]);
    assert!(
        readers
            .iter()
            .all(|flags| flags & OFlag::O_NONBLOCK.bits() != 0)
    );
}

#[test]
fn spawned_helper_owns_mappings_group_and_exact_spec_until_clean_launch_eof() {
    use nix::fcntl::{FcntlArg, OFlag, fcntl};
    let spec = serde_json::to_vec(&serde_json::json!({
        "lookup":"/bin/true", "argv":["model word"], "cwd":"/tmp",
        "environment":{"PAD":"x".repeat(131_072)}, "timeout_ms":10_000,
        "engine_pid":std::process::id()
    }))
    .unwrap();
    let mut running = Running::start(false, spec.clone());
    running.wait_for("ready");
    let pid = running.process.child.id();
    assert_eq!(
        running.process.group.as_raw_nonzero().get(),
        i32::try_from(pid).unwrap()
    );
    assert_eq!(
        nix::unistd::getpgid(Some(Pid::from_raw(i32::try_from(pid).unwrap())))
            .unwrap()
            .as_raw(),
        i32::try_from(pid).unwrap()
    );
    let writer = &running.process.input.as_ref().unwrap().0;
    fcntl(writer.as_raw_fd(), FcntlArg::F_SETPIPE_SZ(4096)).unwrap();
    assert_ne!(
        fcntl(writer.as_raw_fd(), FcntlArg::F_GETFL).unwrap() & OFlag::O_NONBLOCK.bits(),
        0
    );
    nonblocking_reader(pid, 1);
    nonblocking_reader(pid, 2);
    nonblocking_reader(pid, 3);
    running.process.deliver().unwrap();
    assert!(running.process.input.is_some());
    running.process.deliver().unwrap();
    assert!(running.process.input.is_some());
    fs::write(running.root.join("read"), b"go").unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while running.process.input.is_some() {
        running.process.deliver().unwrap();
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    loop {
        if let Some(launched) = running.process.launch.poll().unwrap() {
            assert!(matches!(launched, Launched::Executed));
            break;
        }
        assert!(Instant::now() < deadline, "launch EOF deadline");
        std::thread::sleep(Duration::from_millis(1));
    }
    running.wait_for("launched");
    assert_eq!(fs::read(running.root.join("spec")).unwrap(), spec);
    assert!(running.process.child.try_wait().unwrap().is_none());
    fs::write(running.root.join("exit"), b"go").unwrap();
    assert!(running.reap().success());
    let mut reports = Reports::default();
    for _ in 0..2 {
        running.process.stdout.poll(&mut reports, false).unwrap();
        running.process.stderr.poll(&mut reports, true).unwrap();
    }
    assert!(running.process.stdout.closed() && running.process.stderr.closed());
    assert_eq!(running.process.stdout.report.bytes, 3);
    assert_eq!(running.process.stderr.report.bytes, 7);
    assert!(
        !running.process.stdout.report.input_failed && !running.process.stderr.report.input_failed
    );
}

#[test]
fn failed_spawn_and_delivery_preserve_typed_stages_and_owned_child_cleanup() {
    let root = crate::fixture::Scratch::created("supervisor-spawn-failure");
    assert!(matches!(
        spawn(&root.join("absent"), vec![1]),
        Err(Cause::Io(Stage::Spawn, io::ErrorKind::NotFound))
    ));
    let mut running = Running::start(true, vec![1]);
    running.wait_for("ready");
    assert!(matches!(
        running.process.deliver(),
        Err(Cause::Io(Stage::SpecDelivery, io::ErrorKind::BrokenPipe))
    ));
    assert!(running.process.child.try_wait().unwrap().is_none());
    fs::write(running.root.join("exit"), b"go").unwrap();
    assert!(running.reap().success());
}

#[test]
fn unreadable_launch_response_retains_its_io_stage() {
    let root = crate::fixture::Scratch::created("supervisor-launch-read-failure");
    let mut launch = Launch::new(File::create(root.join("write-only")).unwrap());
    assert!(matches!(launch.poll(), Err(Cause::Io(Stage::Launch, _))));
}
