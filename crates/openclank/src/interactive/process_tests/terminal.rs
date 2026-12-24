//! Nonblocking terminal capture and bounded cleanup for one isolated child.

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use nix::fcntl::{FcntlArg, OFlag, fcntl};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use rustix::process::{Pid, Signal, kill_process};

use super::{CHILD_CASE, CHILD_KEY, CHILD_SOCKET, PATIENCE, Point, has};

const QUERY: &[u8] = b"\x1b[6n";

pub(super) struct Terminal {
    /// `None` once [`Terminal::hang_up`] has closed it.
    master: Option<Box<dyn MasterPty + Send>>,
    child: Box<dyn Child + Send + Sync>,
    output: Vec<u8>,
    reader: Box<dyn Read + Send>,
    writer: Box<dyn Write + Send>,
    query_tail: Vec<u8>,
    baseline: libc::tcflag_t,
}

impl Terminal {
    pub(super) fn start(
        scratch: &Path,
        socket: &Path,
        point: Point,
        key: &str,
        resize: bool,
    ) -> Self {
        let case = if resize {
            "engine-resize"
        } else {
            point.name()
        };
        Self::fixture(scratch, socket, case, key)
    }

    pub(super) fn fixture(scratch: &Path, socket: &Path, case: &str, key: &str) -> Self {
        configure(scratch);
        let pty = native_pty_system()
            .openpty(PtySize {
                rows: 30,
                cols: 100,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let descriptor = pty.master.as_raw_fd().unwrap();
        let flags = OFlag::from_bits_retain(fcntl(descriptor, FcntlArg::F_GETFL).unwrap());
        fcntl(descriptor, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK)).unwrap();
        let baseline: libc::termios = pty.master.get_termios().unwrap().into();
        let reader = pty.master.try_clone_reader().unwrap();
        let writer = pty.master.take_writer().unwrap();
        let mut command = CommandBuilder::new(std::env::current_exe().unwrap());
        command.args([
            "--exact",
            "interactive::process_tests::child",
            "--nocapture",
            "--test-threads=1",
        ]);
        command.env_clear();
        command.env("HOME", scratch);
        command.env("TERM", "xterm-256color");
        command.env("RUST_BACKTRACE", "full");
        command.env("OPENCLANK_CONFIG_DIR", scratch.join("config"));
        command.env("OPENCLANK_DATA_DIR", scratch.join("data"));
        command.env("OPENCLANK_NO_KEYCHAIN", "1");
        command.env(CHILD_CASE, case);
        command.env(CHILD_SOCKET, socket);
        command.env(CHILD_KEY, key);
        command.cwd(scratch.join("work"));
        let child = pty.slave.spawn_command(command).unwrap();
        drop(pty.slave);
        Self {
            master: Some(pty.master),
            child,
            output: Vec::new(),
            reader,
            writer,
            query_tail: Vec::new(),
            baseline: baseline.c_lflag,
        }
    }

    pub(super) const fn baseline(&self) -> libc::tcflag_t {
        self.baseline
    }

    pub(super) fn resize(&self) {
        self.master
            .as_ref()
            .unwrap()
            .resize(PtySize {
                rows: 29,
                cols: 99,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
    }

    /// Sends the child SIGTERM.
    pub(super) fn signal(&self, signal: Signal) {
        let id = i32::try_from(self.child.process_id().unwrap()).unwrap();
        kill_process(Pid::from_raw(id).unwrap(), signal).unwrap();
    }

    /// Closes the terminal, as closing its window does.
    pub(super) fn hang_up(&mut self) {
        self.reader = Box::new(io::empty());
        self.writer = Box::new(io::sink());
        self.master = None;
    }

    pub(super) fn flags(&self) -> libc::tcflag_t {
        let termios: libc::termios = self.master.as_ref().unwrap().get_termios().unwrap().into();
        termios.c_lflag
    }

    pub(super) fn cooked(&self) -> bool {
        self.flags() & (libc::ICANON | libc::ECHO) == libc::ICANON | libc::ECHO
    }

    pub(super) fn output(&self) -> &[u8] {
        &self.output
    }

    pub(super) fn wait_for(&mut self, bytes: &[u8]) {
        self.wait_for_after(bytes, 0);
    }

    pub(super) fn wait_for_after(&mut self, bytes: &[u8], offset: usize) {
        until(|| {
            self.drain().unwrap();
            has(&self.output[offset..], bytes)
        });
    }

    pub(super) fn send(&mut self, mut bytes: &[u8]) {
        until(|| match self.writer.write(bytes) {
            Ok(0) => panic!("terminal accepted no input"),
            Ok(count) => {
                bytes = &bytes[count..];
                bytes.is_empty()
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                false
            }
            Err(error) => panic!("writing terminal input: {error}"),
        });
    }

    /// Reads what the child wrote so far, answering its cursor queries.
    pub(super) fn answer(&mut self) {
        self.drain().unwrap();
    }

    pub(super) fn wait(&mut self) -> u32 {
        let mut status = None;
        until(|| {
            self.drain().unwrap();
            status = self.child.try_wait().unwrap();
            status.is_some()
        });
        until(|| self.drain().unwrap());
        status.unwrap().exit_code()
    }

    fn drain(&mut self) -> io::Result<bool> {
        let mut buffer = [0; 4096];
        loop {
            let read = match self.reader.read(&mut buffer) {
                Ok(0) => return Ok(true),
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                // Linux returns EIO when the last slave closes; macOS returns EOF.
                Err(error) if error.raw_os_error() == Some(libc::EIO) => return Ok(true),
                Err(error) => return Err(error),
            };
            if self.output.len() + read > 256 * 1024 {
                return Err(io::Error::other("child output exceeded its bound"));
            }
            self.output.extend_from_slice(&buffer[..read]);
            self.answer_queries(&buffer[..read]);
        }
    }

    fn answer_queries(&mut self, chunk: &[u8]) {
        self.query_tail.extend_from_slice(chunk);
        let count = self
            .query_tail
            .windows(QUERY.len())
            .filter(|part| *part == QUERY)
            .count();
        for _ in 0..count {
            self.send(b"\x1b[25;1R");
        }
        let keep = (1..QUERY.len())
            .rev()
            .find(|&len| self.query_tail.ends_with(&QUERY[..len]))
            .unwrap_or(0);
        self.query_tail.drain(..self.query_tail.len() - keep);
    }

    fn stop(&mut self) -> io::Result<()> {
        let deadline = Instant::now() + PATIENCE;
        let mut killed = false;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return Ok(()),
                Ok(None) if !killed => {
                    self.child.kill()?;
                    killed = true;
                }
                Ok(None) => {}
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "reaping child"));
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // A reaped pid may already name another process; stop checks first.
        if let Err(error) = self.stop() {
            let _ = writeln!(io::stderr().lock(), "test child cleanup: {error}");
        }
    }
}

pub(super) fn until(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        assert!(
            Instant::now() < deadline,
            "child did not reach its checkpoint"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn configure(scratch: &Path) {
    for dir in ["config", "data", "work"] {
        fs::create_dir(scratch.join(dir)).unwrap();
    }
    let work = fs::canonicalize(scratch.join("work")).unwrap();
    crate::launch::trust::trust(&scratch.join("data"), &work).unwrap();
    fs::write(
        scratch.join("config/config.toml"),
        r#"model = "fixture/small"

[endpoints.fixture]
protocol = "openai_compatible"
base_url = "http://127.0.0.1:9/v1"
key = { env = "OPENCLANK_UNIT_KEY" }

[[models]]
endpoint = "fixture"
model = "small"
name = "Small"
context = 8192
max_output = 1024
prices = { input = "1", output = "2" }
images = false
tools = true
reasoning = "none"
"#,
    )
    .unwrap();
}
