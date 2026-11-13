//! Parent descriptors are nonblocking before spawn, with every partial write retained.

use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsRawFd as _;

use nix::fcntl::{FcntlArg, OFlag, fcntl};

pub(super) fn nonblocking(file: &File) -> io::Result<()> {
    let fd = file.as_raw_fd();
    let flags = OFlag::from_bits_retain(fcntl(fd, FcntlArg::F_GETFL)?);
    fcntl(fd, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;
    Ok(())
}

pub(super) struct Pending {
    bytes: Vec<u8>,
    offset: usize,
}

impl Pending {
    pub(super) const fn new(bytes: Vec<u8>) -> Self {
        Self { bytes, offset: 0 }
    }

    /// Advances one write without restarting a partially delivered message.
    ///
    /// # Errors
    ///
    /// Returns a zero-length write or permanent pipe failure.
    pub(super) fn poll(&mut self, writer: &mut impl Write) -> io::Result<bool> {
        match writer.write(&self.bytes[self.offset..]) {
            Ok(0) => Err(io::ErrorKind::WriteZero.into()),
            Ok(count) => {
                self.offset += count;
                Ok(self.offset == self.bytes.len())
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests;
