//! The server-sent-events framer every streaming adapter reads through,
//! with the wire bounds the assembler cannot see. Each chunk is counted
//! against the stream cap before anything of it is kept, and each frame is
//! checked against its cap segment by segment, before the segment is
//! stored, so a near-cap frame and the next frame may share a chunk and the
//! only temporary allowance is the chunk itself.

use memchr::memchr2;
use oclank_core::provider::InvalidReason;

/// The most bytes one read hands the framer.
pub const MAX_CHUNK_BYTES: usize = 64 * 1024;

/// The most bytes one frame may hold: every line of it with its ending,
/// each ending counted as one byte, without the blank line that ends it.
pub const MAX_FRAME_BYTES: usize = 256 * 1024;

/// The most bytes one response may hold, comments and keepalives included.
pub const MAX_STREAM_BYTES: usize = 32 * 1024 * 1024;

/// A complete frame that carried data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    /// The `data:` lines of the frame, joined by newlines.
    Data(String),
    /// The `[DONE]` sentinel.
    Done,
}

/// Cuts a byte stream into frames.
#[derive(Debug, Default)]
pub struct Framer {
    stream_bytes: usize,
    /// Bytes of the frame being read, every line counted.
    frame_bytes: usize,
    line: Vec<u8>,
    /// The frame's `data:` values, joined by newlines; `None` before one.
    data: Option<Vec<u8>>,
    /// The last chunk ended on a carriage return, whose line feed, if the
    /// next chunk starts with one, belongs to the same line ending.
    after_cr: bool,
}

impl Framer {
    /// A framer at the start of a stream.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes one read of at most [`MAX_CHUNK_BYTES`] and adds the frames it
    /// completes to `frames`, in order. On an error the frames the read
    /// completed before it are there too, so what is delivered never
    /// depends on how the stream was cut into reads.
    ///
    /// # Errors
    ///
    /// Returns `OversizedStream` when the stream passes its cap,
    /// `OversizedFrame` when a frame would pass its cap, and `Protocol` when a
    /// frame's data is not UTF-8; the stream is then over.
    pub fn push(&mut self, chunk: &[u8], frames: &mut Vec<Frame>) -> Result<(), InvalidReason> {
        // The part of the read within the stream cap is framed like any
        // other, so the frames before the cap do not depend on the reads.
        let allowed = MAX_STREAM_BYTES - self.stream_bytes;
        let (within, beyond) = chunk.split_at(chunk.len().min(allowed));
        self.stream_bytes += within.len();
        self.frame(within, frames)?;
        if beyond.is_empty() {
            Ok(())
        } else {
            Err(InvalidReason::OversizedStream)
        }
    }

    fn frame(&mut self, chunk: &[u8], frames: &mut Vec<Frame>) -> Result<(), InvalidReason> {
        let mut rest = chunk;
        if self.after_cr && !rest.is_empty() {
            self.after_cr = false;
            if let Some(after) = rest.strip_prefix(b"\n") {
                rest = after;
            }
        }
        while !rest.is_empty() {
            let end = memchr2(b'\n', b'\r', rest);
            let segment = &rest[..end.unwrap_or(rest.len())];
            self.store(segment)?;
            let Some(end) = end else {
                break;
            };
            if !self.line.is_empty() {
                // A line ending counts one byte however it is spelled, so the
                // count does not depend on where reads split a CRLF.
                self.count(1)?;
            }
            let crlf = rest[end] == b'\r' && rest.get(end + 1) == Some(&b'\n');
            self.after_cr = rest[end] == b'\r' && end + 1 == rest.len();
            rest = &rest[end + if crlf { 2 } else { 1 }..];
            if let Some(frame) = self.end_line()? {
                frames.push(frame);
            }
        }
        Ok(())
    }

    /// Ends the stream: a final frame with data but no blank line after it
    /// is still a frame.
    ///
    /// # Errors
    ///
    /// Returns `Protocol` when its data is not UTF-8.
    pub fn finish(&mut self) -> Result<Option<Frame>, InvalidReason> {
        if !self.line.is_empty() {
            self.end_line()?;
        }
        self.dispatch()
    }

    /// Keeps a segment of the current line, checked against the frame cap
    /// first.
    fn store(&mut self, segment: &[u8]) -> Result<(), InvalidReason> {
        self.count(segment.len())?;
        self.line.extend_from_slice(segment);
        Ok(())
    }

    /// Counts `bytes` more of the frame, refusing them past its cap.
    const fn count(&mut self, bytes: usize) -> Result<(), InvalidReason> {
        if self.frame_bytes + bytes > MAX_FRAME_BYTES {
            return Err(InvalidReason::OversizedFrame);
        }
        self.frame_bytes += bytes;
        Ok(())
    }

    /// Acts on a complete line: a blank one ends the frame, a `data` field
    /// adds to it, and comments and every other field are ignored.
    fn end_line(&mut self) -> Result<Option<Frame>, InvalidReason> {
        let line = std::mem::take(&mut self.line);
        if line.is_empty() {
            return self.dispatch();
        }
        let (field, value) = match memchr::memchr(b':', &line) {
            Some(colon) => {
                let value = &line[colon + 1..];
                (&line[..colon], value.strip_prefix(b" ").unwrap_or(value))
            }
            None => (&line[..], &b""[..]),
        };
        if field == b"data" {
            match &mut self.data {
                Some(data) => {
                    data.push(b'\n');
                    data.extend_from_slice(value);
                }
                None => self.data = Some(value.to_vec()),
            }
        }
        Ok(None)
    }

    fn dispatch(&mut self) -> Result<Option<Frame>, InvalidReason> {
        self.frame_bytes = 0;
        let Some(data) = self.data.take() else {
            return Ok(None);
        };
        let text = String::from_utf8(data).map_err(|_| InvalidReason::Protocol)?;
        Ok(Some(if text.trim() == "[DONE]" {
            Frame::Done
        } else {
            Frame::Data(text)
        }))
    }
}

#[cfg(test)]
mod tests;
