//! Length validation precedes allocation, and a partial packet is never treated as clean EOF.

use std::io::{self, Read, Write};

use super::{MAX_PAYLOAD_BYTES, TransportError};

pub(super) struct RetryRead<R>(pub(super) R);

impl<R: Read> Read for RetryRead<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.0.read(buffer) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                result => return result,
            }
        }
    }
}

#[cfg(test)]
pub(super) fn read(reader: impl Read) -> Result<Option<(u8, Vec<u8>)>, TransportError> {
    let mut reader = RetryRead(reader);
    let mut header = [0; 4];
    if reader
        .read(&mut header[..1])
        .map_err(|error| TransportError::io(&error))?
        == 0
    {
        return Ok(None);
    }
    reader
        .read_exact(&mut header[1..])
        .map_err(|error| truncated(&error, TransportError::Header))?;
    let payload_len = u32::from_le_bytes(header)
        .checked_sub(1)
        .and_then(|length| usize::try_from(length).ok())
        .filter(|length| *length <= MAX_PAYLOAD_BYTES)
        .ok_or(TransportError::Length)?;
    let mut tag = [0];
    reader
        .read_exact(&mut tag)
        .map_err(|error| truncated(&error, TransportError::Body))?;
    let mut payload = vec![0; payload_len];
    reader
        .read_exact(&mut payload)
        .map_err(|error| truncated(&error, TransportError::Body))?;
    Ok(Some((tag[0], payload)))
}

pub(super) fn write(mut writer: impl Write, tag: u8, payload: &[u8]) -> Result<(), TransportError> {
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(TransportError::Length);
    }
    let length = u32::try_from(payload.len() + 1).map_err(|_| TransportError::Length)?;
    writer
        .write_all(&length.to_le_bytes())
        .and_then(|()| writer.write_all(&[tag]))
        .and_then(|()| writer.write_all(payload))
        .map_err(|error| TransportError::io(&error))
}

#[cfg(test)]
fn truncated(error: &io::Error, at: TransportError) -> TransportError {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        at
    } else {
        TransportError::io(error)
    }
}
