//! Bounded traversal validates stored bytes before a replay field is used.
//! Text visits remain provisional until exact-length and strict UTF-8
//! validation completes; callers discard pending text on any failure.

use crate::capture::Utf8Decoder;
use crate::record::{
    CaptureState, CaptureStream, ContentHash, Effects, JsonObject, Layout, PayloadKey, PayloadRef,
    Spill,
};
use std::borrow::Cow;
use std::io::{self, ErrorKind, Read};

/// Reads and validates the session's payload files for replay.
pub struct Payloads<'a> {
    effects: &'a dyn Effects,
    layout: &'a Layout,
}

impl<'a> Payloads<'a> {
    /// A reader over the session in `layout`.
    #[must_use]
    pub const fn new(effects: &'a dyn Effects, layout: &'a Layout) -> Self {
        Self { effects, layout }
    }

    /// Original argument data; an unavailable payload is distinct from `{}`.
    pub(in crate::record) fn object<'f>(
        &self,
        field: &'f Spill<JsonObject>,
    ) -> Option<Cow<'f, JsonObject>> {
        match field {
            Spill::Inline(object) => Some(Cow::Borrowed(object)),
            Spill::Spilled(reference) => self
                .read(reference)
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .map(Cow::Owned),
        }
    }

    /// The payload's bytes, if exact length and hash still match the record.
    pub(super) fn read(&self, reference: &PayloadRef) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        let valid = self
            .walk::<io::Error>(
                &reference.payload,
                reference.bytes,
                || Ok(()),
                |chunk| {
                    bytes.extend_from_slice(chunk);
                    Ok(())
                },
            )
            .ok()?;
        (valid && ContentHash::of(&bytes) == reference.hash).then_some(bytes)
    }

    /// Empty complete capture needs no file; positive capture must be exact
    /// UTF-8. Invalid stored bytes are unavailable, never lossy presentation.
    pub(super) fn capture_available(&self, key: &PayloadKey, capture: CaptureStream) -> bool {
        self.scan_capture::<io::Error>(key, capture, || Ok(()), |_| Ok(()))
            .unwrap_or(false)
    }

    /// Feeds provisional text, retaining typed I/O/control errors. `false`
    /// means unretained or invalid bytes; visitor text commits only after
    /// `true`. Earlier visits are not rolled back on an error. A native fatal
    /// error precedes later checkpoints; post-success checkpoints precede
    /// visits. Only native interrupted reads retry, never callback errors.
    pub(crate) fn scan_capture<E: From<io::Error>>(
        &self,
        key: &PayloadKey,
        capture: CaptureStream,
        mut checkpoint: impl FnMut() -> Result<(), E>,
        mut visit: impl FnMut(&str) -> Result<(), E>,
    ) -> Result<bool, E> {
        checkpoint()?;
        if capture.bytes_retained == 0 {
            return Ok(capture.state == CaptureState::Complete);
        }
        let mut decoder = Utf8Decoder::new();
        if !self.walk(key, capture.bytes_retained, &mut checkpoint, |chunk| {
            decoder.push(chunk, &mut visit)
        })? {
            return Ok(false);
        }
        checkpoint()?;
        let replaced = decoder.finish(&mut visit)?;
        checkpoint()?;
        Ok(!replaced)
    }

    /// Visits at most one extra byte in fixed chunks, with checkpoints on
    /// both sides of I/O and after each bounded scan callback.
    fn walk<E: From<io::Error>>(
        &self,
        key: &PayloadKey,
        expected: u64,
        mut checkpoint: impl FnMut() -> Result<(), E>,
        mut visit: impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<bool, E> {
        let Some(limit) = expected.checked_add(1) else {
            return Ok(false);
        };
        checkpoint()?;
        let mut reader = self
            .effects
            .open_read(&self.layout.payload(key))
            .map_err(E::from)?
            .take(limit);
        checkpoint()?;
        let mut chunk = [0; 8 * 1024];
        loop {
            checkpoint()?;
            let count = match reader.read(&mut chunk) {
                Ok(count) => count,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(E::from(error)),
            };
            checkpoint()?;
            if count == 0 {
                break;
            }
            visit(&chunk[..count])?;
            checkpoint()?;
        }
        Ok(reader.limit() == 1)
    }
}
