use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::os::fd::AsRawFd as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use command_fds::{CommandFdExt as _, FdMapping};
use nix::unistd::Pid;
use oclank_core::record::SessionId;

#[path = "process.rs"]
mod process;
pub(super) use process::Cleanup;
use process::{Guard, member};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let parent =
            std::env::var_os("OCLANK_TEST_TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
        let root = parent.join(format!("oclank-supervisor-{}", SessionId::generate()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn run_driver(case: &str) {
    let root = Scratch::new();
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "supervisor_driver_fixture", "--nocapture"])
        .env_clear()
        .env("HOME", &root.0)
        .env("OCLANK_DRIVER_CASE", case)
        .env("OCLANK_DRIVER_ROOT", &root.0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut guard = Guard(child);
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = guard.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "driver deadline");
        std::thread::sleep(Duration::from_millis(1));
    };
    let mut errors = String::new();
    guard
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut errors)
        .unwrap();
    assert!(status.success(), "native driver: {status:?}\n{errors}");
}

pub(super) struct Running {
    pub(super) child: Child,
    control: Option<File>,
    bytes: Vec<u8>,
    frames: Vec<(u8, Vec<u8>)>,
    eof: bool,
}

impl Running {
    pub(super) fn start(root: &Path) -> Self {
        let (read_control, write_control) =
            nix::unistd::pipe2(nix::fcntl::OFlag::O_CLOEXEC).unwrap();
        let sentinel = File::create(root.join("sentinel")).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_oclank"));
        command
            .arg("sandbox-exec")
            .arg("--private-dispatch-ignores-clap")
            .env_clear()
            .env("HOME", root)
            .env("OCLANK_CONFIG_DIR", root.join("config"))
            .env("OCLANK_MODEL", "invalid-inherited-model")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .fd_mappings(vec![
                FdMapping {
                    parent_fd: read_control,
                    child_fd: 3,
                },
                FdMapping {
                    parent_fd: sentinel.into(),
                    child_fd: 42,
                },
            ])
            .unwrap();
        let child = command.spawn().unwrap();
        drop(command);
        let fd = child.stdout.as_ref().unwrap().as_raw_fd();
        let flags = nix::fcntl::OFlag::from_bits_retain(
            nix::fcntl::fcntl(fd, nix::fcntl::FcntlArg::F_GETFL).unwrap(),
        );
        nix::fcntl::fcntl(
            fd,
            nix::fcntl::FcntlArg::F_SETFL(flags | nix::fcntl::OFlag::O_NONBLOCK),
        )
        .unwrap();
        Self {
            child,
            control: Some(File::from(write_control)),
            bytes: Vec::new(),
            frames: Vec::new(),
            eof: false,
        }
    }

    pub(super) fn send(&mut self, lookup: &str, argv: &[&str], timeout: u64, root: &Path) {
        let spec = serde_json::json!({
            "lookup":lookup,"argv":argv,"cwd":root,
            "environment":{"HOME":root,"PATH":"/usr/bin:/bin"},
            "timeout_ms":timeout,"engine_pid":std::process::id()
        });
        self.send_value(&spec);
    }

    pub(super) fn send_value(&mut self, spec: &serde_json::Value) {
        self.child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(spec).unwrap())
            .unwrap();
    }

    pub(super) fn send_test(&mut self, root: &Path, role: &str, timeout: u64) {
        self.send_value(&serde_json::json!({
            "lookup":std::env::current_exe().unwrap(),
            "argv":["model word", "--exact", "supervisor_command_fixture", "--nocapture"],
            "cwd":root,"environment":{"HOME":root,"PATH":"/usr/bin:/bin", "OCLANK_COMMAND_ROLE":role,"OCLANK_COMMAND_ROOT":root,"VALUE":"literal\nvalue"},
            "timeout_ms":timeout,"engine_pid":std::process::id()
        }));
    }

    pub(super) fn control(&mut self, bytes: &[u8]) {
        self.control.as_mut().unwrap().write_all(bytes).unwrap();
    }

    pub(super) fn leave_for_parent_death(self) {
        // The fixture exits with its child live, exercising kernel parent-death behavior.
        std::mem::forget(self);
    }

    pub(super) fn close_control(&mut self) {
        self.control = None;
    }

    pub(super) fn frames(&self) -> &[(u8, Vec<u8>)] {
        &self.frames
    }

    #[track_caller]
    pub(super) fn wait_until(&mut self, mut ready: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !ready(self) {
            self.poll();
            assert!(Instant::now() < deadline, "supervisor fixture deadline");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn poll(&mut self) {
        let mut bytes = [0; 8192];
        match self.child.stdout.as_mut().unwrap().read(&mut bytes) {
            Ok(0) => self.eof = true,
            Ok(count) => self.bytes.extend_from_slice(&bytes[..count]),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => panic!("frame read: {error}"),
        }
        while self.bytes.len() >= 4 {
            let len = u32::from_le_bytes(self.bytes[..4].try_into().unwrap()) as usize;
            assert!((1..=65537).contains(&len));
            if self.bytes.len() < 4 + len {
                break;
            }
            let tag = self.bytes[4];
            self.frames.push((tag, self.bytes[5..4 + len].to_vec()));
            self.bytes.drain(..4 + len);
        }
    }

    pub(super) fn finish(self) -> Vec<(u8, Vec<u8>)> {
        let (status, frames, diagnostic) = self.collect();
        assert!(status.success(), "supervisor: {status:?}\n{diagnostic}");
        assert_eq!(diagnostic, "");
        assert!(frames.iter().any(|(tag, _)| *tag == 5 || *tag == 6));
        frames
    }

    pub(super) fn lost(self) -> Vec<(u8, Vec<u8>)> {
        let (status, frames, diagnostic) = self.collect();
        assert!(!status.success());
        assert_ne!(diagnostic, "");
        assert!(!frames.iter().any(|(tag, _)| *tag == 5 || *tag == 6));
        frames
    }

    fn collect(mut self) -> (std::process::ExitStatus, Vec<(u8, Vec<u8>)>, String) {
        self.wait_until(|running| running.eof);
        let deadline = Instant::now() + Duration::from_secs(2);
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "supervisor reap deadline");
            std::thread::sleep(Duration::from_millis(1));
        };
        let mut diagnostic = String::new();
        self.child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut diagnostic)
            .unwrap();
        assert_eq!(self.bytes, [] as [u8; 0]);
        (status, std::mem::take(&mut self.frames), diagnostic)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(2);
        if let Ok(raw) = i32::try_from(self.child.id())
            && member(Pid::from_raw(raw), deadline)
        {
            let _ = self.child.kill();
        }
        while Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(Some(_)) | Err(_) => break,
                Ok(None) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }
}
