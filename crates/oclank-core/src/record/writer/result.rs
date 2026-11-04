//! Bounded capture-result presentation. The caller's prefix stays whole
//! after screening, while added capture facts and samples may be excerpted.

use super::Writer;
use crate::capture::{CaptureCollector, CaptureError, MAX_MARKER_BYTES, MAX_RESULT_BYTES};
use crate::record::{CaptureState, PublishedInfo};

const EXCERPT_LABEL: &str = "Tool result excerpt:\n";

/// Why a result field could not be composed within its text bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CaptureResultError {
    /// The caller's prefix cannot fit whole before or after screening.
    #[error("protected result prefix exceeds the result bound")]
    PrefixTooLarge,
    /// Final whole-field screening grew beyond the bound.
    #[error("screened result exceeds the result bound")]
    ResultTooLarge,
    /// Checked presentation collection failed.
    #[error(transparent)]
    Capture(#[from] CaptureError),
}

impl Writer {
    /// Formats publication facts within [`MAX_RESULT_BYTES`], preserving the
    /// screened caller prefix whole and sampling only added capture text.
    /// Source/retained counts and notices describe retention independently of
    /// execution. This presentation step performs no record or payload I/O.
    ///
    /// # Errors
    ///
    /// Rejects an over-bound raw/screened prefix, checked collection failure or
    /// final screening growth beyond the field bound, without a partial result.
    pub fn format_capture_result(
        &self,
        op: crate::record::Op,
        prefix: String,
        stdout: &PublishedInfo,
        stderr: &PublishedInfo,
    ) -> Result<String, CaptureResultError> {
        if prefix.len() > MAX_RESULT_BYTES {
            return Err(CaptureResultError::PrefixTooLarge);
        }
        let screened = self.redactor.screen(&prefix);
        let prefix = if screened == prefix {
            prefix
        } else {
            screened.into_owned()
        };
        let remaining = MAX_RESULT_BYTES
            .checked_sub(prefix.len())
            .and_then(|bytes| bytes.checked_sub(MAX_MARKER_BYTES + EXCERPT_LABEL.len() + 1))
            .ok_or(CaptureResultError::PrefixTooLarge)?;
        let context = self.capture_context();
        let mut result = context.with_bounds(remaining / 2, remaining / 2, 0, 0)?;
        result.push(format!("Retained output handle: operation {}\n", op.0).as_bytes())?;
        for (name, info) in [("stdout", stdout), ("stderr", stderr)] {
            push_stream(&mut result, name, info)?;
        }
        let sample = result.finish()?.into_info().inline;
        let mut text = prefix;
        text.push('\n');
        if sample.omitted_bytes > 0 {
            text.push_str(EXCERPT_LABEL);
        }
        text.push_str(&sample.text);
        let screened = self.redactor.screen(&text);
        if screened.len() > MAX_RESULT_BYTES {
            return Err(CaptureResultError::ResultTooLarge);
        }
        Ok(if screened == text {
            text
        } else {
            screened.into_owned()
        })
    }
}

fn push_stream(
    result: &mut CaptureCollector<'_>,
    name: &str,
    info: &PublishedInfo,
) -> Result<(), CaptureError> {
    let state = match info.capture.state {
        CaptureState::Complete => "complete",
        CaptureState::Sampled => "sampled",
        CaptureState::Failed => "failed",
    };
    result.push(
        format!(
            "{name}: capture {state}; source bytes observed {}; retained text bytes {}\n",
            info.capture.bytes_total, info.capture.bytes_retained
        )
        .as_bytes(),
    )?;
    if info.inline.omitted_bytes > 0 {
        result.push(
            format!(
                "{name}: inline sample omitted {} screened text bytes\n",
                info.inline.omitted_bytes
            )
            .as_bytes(),
        )?;
    }
    if info.replaced {
        result.push(format!("{name}: invalid UTF-8 replaced\n").as_bytes())?;
    }
    if info.withheld {
        result.push(format!("{name}: text withheld by screening\n").as_bytes())?;
    }
    if let Some(failure) = &info.failure {
        result.push(format!("{name}: retention failed during {}\n", failure.stage()).as_bytes())?;
    }
    result.push(info.inline.text.as_bytes())?;
    result.push(b"\n")
}
