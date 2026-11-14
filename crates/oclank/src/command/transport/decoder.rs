//! A single bounded report retains header and payload progress across nonblocking reads.

use std::io::{self, Read};

use super::{MAX_PAYLOAD_BYTES, ReportFrame, TransportError, decode_report};

/// A partial read remains pending; EOF is distinct from any decoded report.
pub(crate) enum Decoded {
    Pending,
    Frame(ReportFrame<'static>),
    Eof,
}

/// Owns at most one frame, validating the length before allocating its payload.
#[derive(Default)]
pub(crate) struct Decoder {
    header: [u8; 5],
    header_used: usize,
    payload: Vec<u8>,
    payload_used: usize,
    closed: bool,
    failed: Option<TransportError>,
}

impl Decoder {
    /// Whether an incomplete next frame has contributed any bytes.
    pub(crate) const fn partial(&self) -> bool {
        self.header_used != 0
    }

    /// Reads at most one header and one payload fragment from a nonblocking source.
    ///
    /// # Errors
    ///
    /// Returns the first malformed frame, truncated EOF or permanent I/O failure.
    /// Further polls retain that failure without reading or resynchronizing.
    pub(crate) fn poll(&mut self, reader: &mut impl Read) -> Result<Decoded, TransportError> {
        if let Some(error) = self.failed {
            return Err(error);
        }
        if self.closed {
            return Ok(Decoded::Eof);
        }
        match self.read(reader) {
            Err(TransportError::Io(io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted)) => {
                Ok(Decoded::Pending)
            }
            Err(error) => {
                self.failed = Some(error);
                Err(error)
            }
            result => result,
        }
    }

    fn read(&mut self, reader: &mut impl Read) -> Result<Decoded, TransportError> {
        if self.header_used < self.header.len() {
            let count = reader
                .read(&mut self.header[self.header_used..])
                .map_err(|error| TransportError::io(&error))?;
            if count == 0 {
                return match self.header_used {
                    0 => {
                        self.closed = true;
                        Ok(Decoded::Eof)
                    }
                    4 => Err(TransportError::Body),
                    _ => Err(TransportError::Header),
                };
            }
            self.header_used += count;
            let Some(length) = self.length()? else {
                return Ok(Decoded::Pending);
            };
            if self.header_used < self.header.len() {
                return Ok(Decoded::Pending);
            }
            if !(1..=6).contains(&self.header[4]) {
                return Err(TransportError::Tag);
            }
            self.payload.resize(length, 0);
        }
        if self.payload_used < self.payload.len() {
            let count = reader
                .read(&mut self.payload[self.payload_used..])
                .map_err(|error| TransportError::io(&error))?;
            if count == 0 {
                return Err(TransportError::Body);
            }
            self.payload_used += count;
            if self.payload_used < self.payload.len() {
                return Ok(Decoded::Pending);
            }
        }
        let frame = decode_report(self.header[4], std::mem::take(&mut self.payload))?;
        self.header_used = 0;
        self.payload_used = 0;
        Ok(Decoded::Frame(frame))
    }

    fn length(&self) -> Result<Option<usize>, TransportError> {
        if self.header_used < 4 {
            return Ok(None);
        }
        u32::from_le_bytes([
            self.header[0],
            self.header[1],
            self.header[2],
            self.header[3],
        ])
        .checked_sub(1)
        .and_then(|length| usize::try_from(length).ok())
        .filter(|length| *length <= MAX_PAYLOAD_BYTES)
        .map(Some)
        .ok_or(TransportError::Length)
    }
}

#[cfg(test)]
mod tests;
