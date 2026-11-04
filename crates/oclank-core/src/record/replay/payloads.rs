//! Bounded traversal validates stored bytes before a replay field is used.
//! Capture checks keep only a UTF-8 decoder's incomplete suffix, never a
//! whole capture, and do not change historical retention metadata.

use std::convert::Infallible;
use std::io::{ErrorKind, Read};

use crate::capture::Utf8Decoder;
use crate::record::{
    CaptureState, CaptureStream, ContentHash, Effects, Layout, PayloadKey, PayloadRef,
};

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

    /// The payload's bytes, if exact length and hash still match the record.
    pub(super) fn read(&self, reference: &PayloadRef) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        self.walk(&reference.payload, reference.bytes, |chunk| {
            bytes.extend_from_slice(chunk);
            Some(())
        })?;
        (ContentHash::of(&bytes) == reference.hash).then_some(bytes)
    }

    /// Empty complete capture needs no file; positive capture must be exact
    /// UTF-8. Invalid stored bytes are unavailable, never lossy presentation.
    pub(super) fn capture_available(&self, key: &PayloadKey, capture: CaptureStream) -> bool {
        if capture.bytes_retained == 0 {
            return capture.state == CaptureState::Complete;
        }
        let mut decoder = Utf8Decoder::new();
        if self
            .walk(key, capture.bytes_retained, |chunk| {
                decoder.push::<Infallible>(chunk, |_| Ok(())).ok()
            })
            .is_none()
        {
            return false;
        }
        decoder
            .finish::<Infallible>(|_| Ok(()))
            .is_ok_and(|replaced| !replaced)
    }

    /// Visits at most one byte beyond the recorded length in fixed chunks.
    /// Callbacks must keep their work pending until traversal succeeds.
    fn walk(
        &self,
        key: &PayloadKey,
        expected: u64,
        mut visit: impl FnMut(&[u8]) -> Option<()>,
    ) -> Option<()> {
        let limit = expected.checked_add(1)?;
        let mut reader = self
            .effects
            .open_read(&self.layout.payload(key))
            .ok()?
            .take(limit);
        let mut chunk = [0; 8 * 1024];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => visit(&chunk[..count])?,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
        (reader.limit() == 1).then_some(())
    }
}
