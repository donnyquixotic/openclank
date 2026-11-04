//! Deferred screening of a byte stream under the writer's credential set.

use std::fmt;
use std::sync::Arc;

use super::{
    CaptureError, INLINE_END_BYTES, PreparedInfo, RETAINED_END_BYTES, TextSample,
    Utf8CaptureBuffer, Utf8Decoder,
};
use crate::redact::{Redactor, StreamRedactor, WITHHELD_MESSAGE};

pub(super) const CHUNK_BYTES: usize = 64 * 1024;
pub(super) const PENDING_BYTES: usize = 128 * 1024;

/// An owned snapshot of the writer's screening rules, independent of its
/// mutable record handle. Only a writer can supply this context.
#[derive(Clone, Debug)]
pub struct CaptureContext(Arc<Redactor>);

impl CaptureContext {
    pub(crate) const fn new(redactor: Arc<Redactor>) -> Self {
        Self(redactor)
    }

    /// Borrows the exact accepted-key rules captured from the writer.
    pub(super) fn redactor(&self) -> &Redactor {
        &self.0
    }

    /// Collects with the default inline and retained head/tail bounds.
    ///
    /// # Errors
    ///
    /// Returns [`CaptureError`] if the bounds are not representable.
    pub fn collector(&self) -> Result<CaptureCollector<'_>, CaptureError> {
        self.with_bounds(
            INLINE_END_BYTES,
            INLINE_END_BYTES,
            RETAINED_END_BYTES,
            RETAINED_END_BYTES,
        )
    }

    /// Sets byte bounds on the screened presentation, excluding its marker.
    ///
    /// # Errors
    ///
    /// Returns [`CaptureError::BoundOverflow`] before collection starts if
    /// either pair and its longest omission marker cannot fit a byte vector.
    pub fn with_bounds(
        &self,
        inline_head: usize,
        inline_tail: usize,
        retained_head: usize,
        retained_tail: usize,
    ) -> Result<CaptureCollector<'_>, CaptureError> {
        Ok(CaptureCollector {
            context: self,
            decoder: Utf8Decoder::new(),
            stream: Some(self.0.stream()),
            stage: String::new(),
            inline: Utf8CaptureBuffer::new(inline_head, inline_tail)?,
            retained: Utf8CaptureBuffer::new(retained_head, retained_tail)?,
            source_count: SourceCount::Exact(0),
            failed: false,
            replaced: false,
            withheld: false,
        })
    }
}

/// Screened collection tied to one writer's context. Samples remain private
/// until input ends; withholding can therefore replace the whole stream.
pub struct CaptureCollector<'a> {
    context: &'a CaptureContext,
    decoder: Utf8Decoder,
    stream: Option<StreamRedactor<'a>>,
    stage: String,
    inline: Utf8CaptureBuffer,
    retained: Utf8CaptureBuffer,
    source_count: SourceCount,
    failed: bool,
    replaced: bool,
    withheld: bool,
}

impl fmt::Debug for CaptureCollector<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CaptureCollector")
            .field("bytes_total", &self.source_count.value())
            .field("failed", &self.failed)
            .field("replaced", &self.replaced)
            .field("withheld", &self.withheld)
            .finish_non_exhaustive()
    }
}

/// Immutable screened samples whose credential context can be verified
/// before publication. Construction is restricted to the collection path.
#[derive(Debug)]
pub struct PreparedCapture {
    context: CaptureContext,
    info: PreparedInfo,
}

impl PreparedCapture {
    pub(crate) fn into_info(self) -> PreparedInfo {
        self.info
    }

    /// Borrows the prepared text without permitting mutation before publication.
    #[must_use]
    pub const fn info(&self) -> &PreparedInfo {
        &self.info
    }

    /// Checks identity with the writer's context, not merely a rule count.
    #[must_use]
    pub fn matches_context(&self, context: &CaptureContext) -> bool {
        Arc::ptr_eq(&self.context.0, &context.0)
    }
}

#[derive(Clone, Copy)]
enum ScreenError {
    Pending,
    Capture(CaptureError),
}

impl From<CaptureError> for ScreenError {
    fn from(error: CaptureError) -> Self {
        Self::Capture(error)
    }
}

enum SourceCount {
    Exact(u64),
    Overflowed(u64),
}

impl SourceCount {
    const fn value(&self) -> u64 {
        match *self {
            Self::Exact(value) | Self::Overflowed(value) => value,
        }
    }

    fn add(&mut self, bytes: usize) -> Result<(), CaptureError> {
        let Self::Exact(total) = self else {
            return Err(CaptureError::CountOverflow);
        };
        if let Some(next) = u64::try_from(bytes)
            .ok()
            .and_then(|count| total.checked_add(count))
        {
            *total = next;
            Ok(())
        } else {
            *self = Self::Overflowed(*total);
            Err(CaptureError::CountOverflow)
        }
    }
}

impl CaptureCollector<'_> {
    /// Accepts source bytes, continuing to count after deliberate withholding.
    ///
    /// # Errors
    ///
    /// Counter overflow marks collection failed and withholds all content.
    /// Raw-count overflow freezes its last representable value. The caller
    /// still drains or closes the source according to its existing lifecycle.
    pub fn push(&mut self, bytes: &[u8]) -> Result<(), CaptureError> {
        if let Err(error) = self.source_count.add(bytes.len()) {
            self.failed = true;
            self.withhold();
            return Err(error);
        }
        if self.withheld {
            return Ok(());
        }
        let mut decoder = std::mem::take(&mut self.decoder);
        let result = bytes
            .chunks(CHUNK_BYTES)
            .try_for_each(|chunk| decoder.push(chunk, |text| self.stage_text(text)));
        self.replaced |= decoder.replaced();
        self.decoder = decoder;
        self.settle_screening(result);
        match result {
            Ok(()) | Err(ScreenError::Pending) => Ok(()),
            Err(ScreenError::Capture(error)) => Err(error),
        }
    }

    /// Finishes clean EOF without claiming that either sample is durable.
    ///
    /// # Errors
    ///
    /// Returns [`CaptureError`] if a prepared sample violates its text or byte invariants.
    pub fn finish(self) -> Result<PreparedCapture, CaptureError> {
        self.complete(false)
    }

    /// Finishes an input failure, retaining only the observed safe prefix.
    ///
    /// # Errors
    ///
    /// Returns [`CaptureError`] if a prepared sample violates its text or byte invariants.
    pub fn fail(self) -> Result<PreparedCapture, CaptureError> {
        self.complete(true)
    }

    fn stage_text(&mut self, text: &str) -> Result<(), ScreenError> {
        self.stage.push_str(text);
        while self.stage.len() >= CHUNK_BYTES {
            let cut = self.stage.floor_char_boundary(CHUNK_BYTES);
            self.flush(cut)?;
        }
        Ok(())
    }

    fn flush(&mut self, cut: usize) -> Result<(), ScreenError> {
        if cut == 0 {
            return Ok(());
        }
        if let Some(stream) = &mut self.stream {
            let text = stream.push(&self.stage[..cut]);
            self.stage.drain(..cut);
            if stream.held_bytes() > PENDING_BYTES {
                return Err(ScreenError::Pending);
            }
            self.inline.push(&text)?;
            self.retained.push(&text)?;
        }
        Ok(())
    }

    fn settle_screening(&mut self, result: Result<(), ScreenError>) {
        match result {
            Ok(()) => (),
            Err(ScreenError::Pending) => {
                self.withhold();
            }
            Err(ScreenError::Capture(_)) => {
                self.failed = true;
                self.withhold();
            }
        }
    }

    fn withhold(&mut self) {
        self.withheld = true;
        self.stream = None;
        self.stage.clear();
        for sample in [&mut self.inline, &mut self.retained] {
            sample.clear();
        }
    }

    fn complete(mut self, failed: bool) -> Result<PreparedCapture, CaptureError> {
        self.failed |= failed;
        if !self.withheld {
            let decoder = std::mem::take(&mut self.decoder);
            let result = decoder.finish(|text| {
                self.replaced = true;
                self.stage_text(text)
            });
            let result = result.and_then(|_| self.flush(self.stage.len()));
            let result = result.and_then(|()| {
                if let Some(mut stream) = self.stream.take() {
                    let text = stream.finish();
                    self.inline.push(&text)?;
                    self.retained.push(&text)?;
                }
                Ok(())
            });
            self.settle_screening(result);
        }
        if self.withheld {
            for sample in [&mut self.inline, &mut self.retained] {
                sample.push(WITHHELD_MESSAGE)?;
            }
        }
        Ok(PreparedCapture {
            context: self.context.clone(),
            info: PreparedInfo {
                bytes_total: self.source_count.value(),
                failed: self.failed,
                replaced: self.replaced,
                inline: prepare(self.inline, &self.context.0, self.withheld)?,
                retained: prepare(self.retained, &self.context.0, self.withheld)?,
            },
        })
    }
}

fn prepare(
    sample: Utf8CaptureBuffer,
    redactor: &Redactor,
    mut withheld: bool,
) -> Result<TextSample, CaptureError> {
    let bound = sample.composed_bound();
    let sample = sample.finish()?;
    let omitted_bytes = sample.omitted_bytes();
    let text = sample.into_text();
    let screened = redactor.screen(&text);
    if screened.len() > bound {
        withheld = true;
        return Ok(TextSample {
            text: WITHHELD_MESSAGE.to_owned(),
            omitted_bytes,
            withheld,
        });
    }
    withheld |= screened == WITHHELD_MESSAGE && screened != text;
    let text = if screened == text {
        text
    } else {
        screened.into_owned()
    };
    Ok(TextSample {
        text,
        omitted_bytes,
        withheld,
    })
}

#[cfg(test)]
mod tests;
