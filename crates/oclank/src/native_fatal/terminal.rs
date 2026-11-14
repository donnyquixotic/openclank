//! A finite PTY fixture drives both the actual interface and the production reopen entry.

use super::*;
use nix::fcntl::{FcntlArg, OFlag, fcntl};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::{Read, Write};

pub(crate) struct Terminal {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    reader: Box<dyn Read + Send>,
    writer: Box<dyn Write + Send>,
    output: Vec<u8>,
    tail: Vec<u8>,
    baseline: libc::tcflag_t,
}

impl Terminal {
    pub(crate) fn unit(root: &Path, case: &str) -> Self {
        let mut command = CommandBuilder::new(std::env::current_exe().unwrap());
        command.env_clear();
        command.args([
            "--exact",
            "native_fatal::child",
            "--nocapture",
            "--test-threads=1",
        ]);
        command.env(CASE, case);
        command.env(ROOT, root);
        Self::spawn(root, command)
    }

    pub(crate) fn resume(root: &Path, id: &str) -> Self {
        let mut command = CommandBuilder::new(binary());
        command.env_clear();
        command.args(["--resume", id]);
        Self::spawn(root, command)
    }

    pub(crate) fn spawn(root: &Path, mut command: CommandBuilder) -> Self {
        let pty = native_pty_system()
            .openpty(PtySize {
                rows: 30,
                cols: 100,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let fd = pty.master.as_raw_fd().unwrap();
        let flags = OFlag::from_bits_retain(fcntl(fd, FcntlArg::F_GETFL).unwrap());
        fcntl(fd, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK)).unwrap();
        let baseline: libc::termios = pty.master.get_termios().unwrap().into();
        command.env("HOME", root);
        command.env("TERM", "xterm-256color");
        command.env("OCLANK_CONFIG_DIR", root.join("config"));
        command.env("OCLANK_DATA_DIR", root.join("data"));
        command.env("OCLANK_MODEL", "echo/echo");
        command.env("OCLANK_NO_KEYCHAIN", "1");
        command.cwd(root.join("work"));
        let reader = pty.master.try_clone_reader().unwrap();
        let writer = pty.master.take_writer().unwrap();
        let child = pty.slave.spawn_command(command).unwrap();
        drop(pty.slave);
        Self {
            master: pty.master,
            child,
            reader,
            writer,
            output: vec![],
            tail: vec![],
            baseline: baseline.c_lflag,
        }
    }

    pub(crate) fn shown(&self) -> String {
        String::from_utf8_lossy(&self.output).into_owned()
    }
    pub(crate) fn cooked(&self) -> bool {
        let termios: libc::termios = self.master.get_termios().unwrap().into();
        termios.c_lflag == self.baseline
    }
    pub(crate) fn wait_for_raw(&mut self) {
        self.until(|terminal| !terminal.cooked());
    }
    pub(crate) fn wait_for(&mut self, text: &str) {
        self.until(|terminal| terminal.shown().contains(text));
    }
    pub(crate) fn keys(&mut self, text: &str) {
        self.writer.write_all(text.as_bytes()).unwrap();
    }
    pub(crate) fn answer(&mut self, text: &str) {
        self.writer.write_all(text.as_bytes()).unwrap();
        self.writer.write_all(b"\n").unwrap();
    }
    pub(crate) fn wait(&mut self) -> u32 {
        let mut status = None;
        self.until(|terminal| {
            status = terminal.child.try_wait().unwrap();
            status.is_some()
        });
        self.drain();
        status.unwrap().exit_code()
    }
    pub(crate) fn until(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            self.drain();
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "PTY deadline: {}", self.shown());
            thread::sleep(Duration::from_millis(1));
        }
    }
    fn drain(&mut self) {
        let mut buffer = [0; 8192];
        loop {
            match self.reader.read(&mut buffer) {
                Ok(0) => return,
                Ok(count) => {
                    assert!(self.output.len() + count <= 256 * 1024, "PTY output bound");
                    self.output.extend_from_slice(&buffer[..count]);
                    self.tail.extend_from_slice(&buffer[..count]);
                    for _ in 0..self
                        .tail
                        .windows(4)
                        .filter(|word| *word == b"\x1b[6n")
                        .count()
                    {
                        self.writer.write_all(b"\x1b[25;1R").unwrap();
                    }
                    let keep = self.tail.len().min(3);
                    self.tail.drain(..self.tail.len() - keep);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock
                        || error.raw_os_error() == Some(libc::EIO) =>
                {
                    return;
                }
                Err(error) => panic!("PTY read: {error}"),
            }
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if self.child.try_wait().unwrap().is_none() {
            self.child.kill().unwrap();
            let deadline = Instant::now() + PATIENCE;
            while self.child.try_wait().unwrap().is_none() {
                assert!(Instant::now() < deadline, "PTY child cleanup");
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}
