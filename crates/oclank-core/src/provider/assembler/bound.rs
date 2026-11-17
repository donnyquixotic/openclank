//! Serializing what a provider sends within a bound, so that nothing past
//! the bound is ever held.

use std::io;

use serde::Serialize;

/// A writer that refuses to hold more than its cap, so a serialization that
/// would pass a bound stops before the bytes past it exist.
struct Capped {
    bytes: Vec<u8>,
    cap: usize,
}

impl io::Write for Capped {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.bytes.len() + buf.len() > self.cap {
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `value` serialized, or `None` when it would pass `cap` bytes or does not
/// serialize.
pub(super) fn serialized_within<T: Serialize>(value: &T, cap: usize) -> Option<String> {
    let mut writer = Capped {
        bytes: Vec::new(),
        cap,
    };
    serde_json::to_writer(&mut writer, value).ok()?;
    String::from_utf8(writer.bytes).ok()
}
