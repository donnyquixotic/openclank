use std::collections::VecDeque;
use std::fs::OpenOptions;

use super::*;
use crate::fixture::Scratch;

enum Action {
    Write(usize),
    Error(io::ErrorKind),
}

struct Script {
    actions: VecDeque<Action>,
    bytes: Vec<u8>,
}

impl Script {
    fn new(actions: impl IntoIterator<Item = Action>) -> Self {
        Self {
            actions: actions.into_iter().collect(),
            bytes: Vec::new(),
        }
    }
}

impl Write for Script {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self.actions.pop_front().unwrap() {
            Action::Write(count) => {
                self.bytes.extend_from_slice(&bytes[..count]);
                Ok(count)
            }
            Action::Error(kind) => Err(kind.into()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn short_writes_and_retryable_errors_preserve_exact_delivery() {
    let mut writer = Script::new([
        Action::Error(io::ErrorKind::WouldBlock),
        Action::Write(2),
        Action::Error(io::ErrorKind::Interrupted),
        Action::Write(1),
        Action::Error(io::ErrorKind::WouldBlock),
        Action::Write(3),
    ]);
    let mut pending = Pending::new(b"abcdef".to_vec());
    for prefix in [b"".as_slice(), b"ab", b"ab", b"abc", b"abc"] {
        assert!(!pending.poll(&mut writer).unwrap());
        assert_eq!(writer.bytes, prefix);
    }
    assert!(pending.poll(&mut writer).unwrap());
    assert_eq!(writer.bytes, b"abcdef");
    assert!(writer.actions.is_empty());
}

#[test]
fn zero_and_permanent_errors_are_propagated() {
    for (action, kind) in [
        (Action::Write(0), io::ErrorKind::WriteZero),
        (
            Action::Error(io::ErrorKind::BrokenPipe),
            io::ErrorKind::BrokenPipe,
        ),
        (
            Action::Error(io::ErrorKind::PermissionDenied),
            io::ErrorKind::PermissionDenied,
        ),
    ] {
        let mut writer = Script::new([Action::Write(1), action]);
        let mut pending = Pending::new(b"abc".to_vec());
        assert!(!pending.poll(&mut writer).unwrap());
        assert_eq!(pending.poll(&mut writer).unwrap_err().kind(), kind);
        assert_eq!(writer.bytes, b"a");
    }
}

#[test]
fn nonblocking_preserves_existing_status_and_descriptor_flags() {
    let root = Scratch::created("client-input");
    let file = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .open(root.as_ref().join("append"))
        .unwrap();
    let fd = file.as_raw_fd();
    let before = fcntl(fd, FcntlArg::F_GETFL).unwrap();
    let descriptor = fcntl(fd, FcntlArg::F_GETFD).unwrap();
    assert_ne!(before & OFlag::O_APPEND.bits(), 0);
    nonblocking(&file).unwrap();
    let after = fcntl(fd, FcntlArg::F_GETFL).unwrap();
    assert_ne!(after & OFlag::O_NONBLOCK.bits(), 0);
    assert_eq!(after & !OFlag::O_NONBLOCK.bits(), before);
    assert_eq!(fcntl(fd, FcntlArg::F_GETFD).unwrap(), descriptor);
}
