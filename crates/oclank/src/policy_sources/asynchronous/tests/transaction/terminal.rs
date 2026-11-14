//! Finite terminal invocation of the production resume entry.

use nix::fcntl::{FcntlArg, OFlag, fcntl};
use oclank_core::record::SessionId;
use portable_pty::{Child, CommandBuilder, PtySize, native_pty_system};
use std::io::{ErrorKind, Read};
use std::path::Path;
use std::time::{Duration, Instant};

pub(super) fn reopen(root: &Path, work: &Path, data: &Path, id: SessionId) {
    let current = std::env::current_exe().unwrap();
    let binary = current.parent().unwrap().parent().unwrap().join("oclank");
    let mut command = CommandBuilder::new(binary);
    command.env_clear();
    command.env("HOME", root);
    command.env("TERM", "xterm-256color");
    command.env("OCLANK_CONFIG_DIR", root.join("no-config"));
    command.env("OCLANK_DATA_DIR", data);
    command.env("OCLANK_NO_KEYCHAIN", "1");
    command.cwd(work);
    command.args(["--resume", &id.to_string()]);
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
    let mut reader = pty.master.try_clone_reader().unwrap();
    let mut child = Reap(pty.slave.spawn_command(command).unwrap());
    drop(pty.slave);
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut output = Vec::new();
    loop {
        drain(&mut *reader, &mut output);
        if let Some(status) = child.0.try_wait().unwrap() {
            drain(&mut *reader, &mut output);
            assert_eq!(
                status.exit_code(),
                0,
                "{}",
                String::from_utf8_lossy(&output)
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{}",
            String::from_utf8_lossy(&output)
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn drain(reader: &mut dyn Read, output: &mut Vec<u8>) {
    let mut buffer = [0; 8192];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                assert!(output.len() + count <= 64 * 1024, "resume output bound");
                output.extend_from_slice(&buffer[..count]);
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => (),
            Err(error)
                if error.kind() == ErrorKind::WouldBlock
                    || error.raw_os_error() == Some(libc::EIO) =>
            {
                break;
            }
            Err(error) => panic!("resume PTY read: {error}"),
        }
    }
}

struct Reap(Box<dyn Child + Send + Sync>);
impl Drop for Reap {
    fn drop(&mut self) {
        if self.0.try_wait().unwrap().is_none() {
            self.0.kill().unwrap();
            self.0.wait().unwrap();
        }
    }
}
