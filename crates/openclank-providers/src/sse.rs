//! The server-sent-events framer every streaming adapter reads through. What
//! it delivers never depends on how the stream was cut into reads.

use memchr::memchr2;
use openclank_core::provider::InvalidReason;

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

    /// Takes one read and adds the frames it completes to `frames`, in
    /// order. On an error the frames the read completed before it are there
    /// too.
    ///
    /// # Errors
    ///
    /// Returns `Protocol` when a frame's data is not UTF-8; the stream is
    /// then over.
    pub fn push(&mut self, chunk: &[u8], frames: &mut Vec<Frame>) -> Result<(), InvalidReason> {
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
            self.line.extend_from_slice(segment);
            let Some(end) = end else {
                break;
            };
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
