//! Owned current-session capture readers, created after outcome durability.
//! Bounded payload work holds no Writer borrow and releases only a completed
//! current-key view, keeping the engine free to record queued input.

use super::{WriteError, Writer};
use crate::capture::{CaptureContext, LineRange};
use crate::record::{CaptureStream, Effects, Layout, Op, OutputStream, PayloadKey, Payloads};
use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

mod error;
#[expect(
    missing_docs,
    reason = "plain result metadata: names carry the meaning"
)]
mod types;
pub use error::OutputReadError;
pub use types::OutputInfo;

/// A durable stream manifest and current screening context from this writer.
pub struct OutputReader {
    effects: Arc<dyn Effects>,
    layout: Layout,
    context: CaptureContext,
    op: Op,
    stream: OutputStream,
    capture: CaptureStream,
}

impl fmt::Debug for OutputReader {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OutputReader")
            .field("op", &self.op)
            .field("stream", &self.stream)
            .field("capture", &self.capture)
            .finish_non_exhaustive()
    }
}

impl Writer {
    /// Syncs the current session's terminal outcome before making an owned
    /// reader. Unknown, unsettled and uncaptured operations return `None`.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError`] on damage or failed record sync, before any
    /// payload read. The returned value holds no writer borrow.
    pub fn output_reader(
        &mut self,
        op: Op,
        stream: OutputStream,
    ) -> Result<Option<OutputReader>, WriteError> {
        self.check_usable()?;
        let Some(capture) = self.captures.stream(op, stream) else {
            return Ok(None);
        };
        self.sync_pending()?;
        Ok(Some(OutputReader {
            effects: Arc::clone(&self.effects),
            layout: self.layout.clone(),
            context: self.capture_context(),
            op,
            stream,
            capture,
        }))
    }
}

/// A complete bounded result; Debug exposes metadata only.
pub struct OutputView {
    result: String,
    info: OutputInfo,
}

impl fmt::Debug for OutputView {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OutputView")
            .field("info", &self.info)
            .field("result_bytes", &self.result.len())
            .finish_non_exhaustive()
    }
}

impl OutputReader {
    /// Validates and screens the whole capture before returning a range.
    /// Cancellation and the finite monotonic deadline are checked around
    /// every bounded read/scan; no source operation is invoked.
    ///
    /// # Errors
    ///
    /// Returns [`OutputReadError`] on unavailable output/range, cancellation,
    /// deadline or filesystem failure, discarding the entire pending result.
    pub fn read(
        self,
        range: LineRange,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<OutputView, OutputReadError> {
        self.read_checked(range, || {
            if cancel.is_cancelled() {
                Err(OutputReadError::Cancelled)
            } else if Instant::now() >= deadline {
                Err(OutputReadError::TimedOut)
            } else {
                Ok(())
            }
        })
    }

    pub(super) fn read_checked(
        self,
        range: LineRange,
        mut checkpoint: impl FnMut() -> Result<(), OutputReadError>,
    ) -> Result<OutputView, OutputReadError> {
        checkpoint()?;
        let key = PayloadKey::try_from(format!("{}-{}", self.op.0, self.stream.name()))
            .map_err(|_| OutputReadError::Unavailable)?;
        let mut collector = self.context.range_collector(range);
        let valid = Payloads::new(self.effects.as_ref(), &self.layout).scan_capture(
            &key,
            self.capture,
            &mut checkpoint,
            |text| {
                collector.push(text);
                Ok(())
            },
        )?;
        if !valid {
            return Err(OutputReadError::Unavailable);
        }
        checkpoint()?;
        let selected = collector
            .finish()
            .map_err(|_| OutputReadError::Unavailable)?;
        checkpoint()?;
        if self.capture.bytes_retained != 0 && range.from_line() > selected.info().total_lines {
            return Err(OutputReadError::RangeUnavailable);
        }
        let info = OutputInfo {
            op: self.op,
            stream: self.stream,
            capture: self.capture,
            view: *selected.info(),
        };
        let result = format_result(&self.context, info, selected.text());
        checkpoint()?;
        Ok(OutputView { result, info })
    }
}

impl OutputView {
    /// Borrows immutable source-retention and current-view limits.
    #[must_use]
    pub const fn info(&self) -> &OutputInfo {
        &self.info
    }

    /// Transfers the completed, wholly screened and bounded result field.
    #[must_use]
    pub fn into_result(self) -> String {
        self.result
    }
}

fn format_result(context: &CaptureContext, info: OutputInfo, text: &str) -> String {
    use crate::capture::MAX_RESULT_BYTES;
    use crate::record::CaptureState;
    use crate::redact::WITHHELD_MESSAGE;
    let state = match info.capture.state {
        CaptureState::Complete => "complete",
        CaptureState::Sampled => "sampled",
        CaptureState::Failed => "failed",
    };
    let mut result = format!(
        "operation {} {}\ncapture: {state}; source bytes observed {}; retained text bytes {}\nrequested lines {}..={} of current screened view; view lines {}\n",
        info.op.0,
        info.stream.name(),
        info.capture.bytes_total,
        info.capture.bytes_retained,
        info.view.range.from_line(),
        info.view.range.to_line(),
        info.view.total_lines
    );
    if info.capture.bytes_retained > 0 && info.view.range.to_line() > info.view.total_lines {
        result.push_str("[requested suffix is not present in the retained view]\n");
    }
    if info.view.truncated {
        result.push_str("[result text cut at its byte bound; last selected line may be partial]\n");
    }
    if info.view.view_withheld || info.view.sample_withheld {
        result.push_str("[current output view or excerpt withheld by credential screening]\n");
    }
    result.push_str(text);
    let screened = context.redactor().screen(&result);
    if screened.len() > MAX_RESULT_BYTES {
        context.redactor().screen(WITHHELD_MESSAGE).into_owned()
    } else {
        match screened {
            Cow::Borrowed(text) if text == result => result,
            screened => screened.into_owned(),
        }
    }
}
