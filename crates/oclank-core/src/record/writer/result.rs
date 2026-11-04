//! Bounded capture-result presentation. Prefixes and required capture facts
//! stay outside sampling; only inline capture content may be excerpted.

use super::Writer;
use crate::capture::{
    CaptureContext, CaptureError, MAX_MARKER_BYTES, MAX_RESULT_BYTES, TextSample,
};
use crate::record::{CaptureState, PublishedInfo};
use crate::redact::WITHHELD_MESSAGE;

const EXCERPT_LABEL: &str = "Tool result excerpt:\n";
const WITHHOLDING_NOTICE: &str = "Result text withheld by screening.\n";

/// Why a result field could not be composed within its text bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CaptureResultError {
    /// The caller's prefix cannot fit whole before or after screening.
    #[error("protected result prefix exceeds the result bound")]
    PrefixTooLarge,
    /// The prefix and required capture facts leave no room for bounded framing.
    #[error("required result text exceeds the result bound")]
    RequiredTextTooLarge,
    /// Final whole-field screening grew beyond the bound.
    #[error("screened result exceeds the result bound")]
    ResultTooLarge,
    /// Checked presentation collection failed.
    #[error(transparent)]
    Capture(#[from] CaptureError),
}

struct ScreenedPart {
    text: String,
    withheld: bool,
}

impl Writer {
    /// Formats publication facts within [`MAX_RESULT_BYTES`], preserving the
    /// screened caller prefix and mandatory notices outside content sampling.
    /// Source/retained counts describe retention independently of execution.
    /// This presentation step performs no record or payload I/O.
    ///
    /// # Errors
    ///
    /// Rejects an over-bound prefix or required text, checked collection
    /// failure, or final screening growth beyond the field bound. Screening
    /// may withhold any complete presentation under the credential rules.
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
        let prefix = self.screen_result_part(prefix);
        if prefix.text.len() > MAX_RESULT_BYTES {
            return Err(CaptureResultError::PrefixTooLarge);
        }
        let facts: Vec<_> =
            std::iter::once(format!("Retained output handle: operation {}\n", op.0))
                .chain(stream_facts("stdout", stdout))
                .chain(stream_facts("stderr", stderr))
                .map(|text| self.screen_result_part(text))
                .collect();
        let headers = ["stdout", "stderr"]
            .map(|name| self.screen_result_part(format!("{name} inline text:\n")));
        let notice = self.screen_result_part(WITHHOLDING_NOTICE.to_owned());
        let excerpt = self.screen_result_part(EXCERPT_LABEL.to_owned());
        let required = facts.iter().map(|part| part.text.len() + 1).sum::<usize>();
        let framing = headers
            .iter()
            .map(|part| part.text.len() + 1)
            .sum::<usize>()
            + notice.text.len()
            + excerpt.text.len()
            + 2 * MAX_MARKER_BYTES
            + 1;
        let remaining = MAX_RESULT_BYTES
            .checked_sub(prefix.text.len())
            .and_then(|bytes| bytes.checked_sub(required))
            .and_then(|bytes| bytes.checked_sub(framing))
            .ok_or(CaptureResultError::RequiredTextTooLarge)?;
        let context = self.capture_context();
        let samples = [
            sample_content(&context, &stdout.inline.text, remaining / 4)?,
            sample_content(&context, &stderr.inline.text, remaining / 4)?,
        ];
        let has_omissions = samples.iter().any(|sample| sample.omitted_bytes > 0);
        let withheld = prefix.withheld
            || facts.iter().chain(&headers).any(|part| part.withheld)
            || samples.iter().any(|sample| sample.withheld)
            || (has_omissions && excerpt.withheld);
        let mut text = prefix.text;
        text.push('\n');
        for part in facts {
            text.push_str(&part.text);
            text.push('\n');
        }
        if withheld {
            text.push_str(&notice.text);
        }
        if has_omissions {
            text.push_str(&excerpt.text);
        }
        for (header, sample) in headers.into_iter().zip(samples) {
            text.push_str(&header.text);
            text.push_str(&sample.text);
            text.push('\n');
        }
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

    fn screen_result_part(&self, text: String) -> ScreenedPart {
        let screened = self.redactor.screen(&text);
        let withheld = screened == WITHHELD_MESSAGE && screened != text;
        ScreenedPart {
            text: if screened == text {
                text
            } else {
                screened.into_owned()
            },
            withheld,
        }
    }
}

fn sample_content(
    context: &CaptureContext,
    text: &str,
    end: usize,
) -> Result<TextSample, CaptureError> {
    let mut sample = context.with_bounds(end, end, 0, 0)?;
    sample.push(text.as_bytes())?;
    Ok(sample.finish()?.into_info().inline)
}

fn stream_facts(name: &str, info: &PublishedInfo) -> Vec<String> {
    let state = match info.capture.state {
        CaptureState::Complete => "complete",
        CaptureState::Sampled => "sampled",
        CaptureState::Failed => "failed",
    };
    let mut facts = vec![format!(
        "{name}: capture {state}; source bytes observed {}; retained text bytes {}\n",
        info.capture.bytes_total, info.capture.bytes_retained
    )];
    if info.inline.omitted_bytes > 0 {
        facts.push(format!(
            "{name}: inline sample omitted {} screened text bytes\n",
            info.inline.omitted_bytes
        ));
    }
    if info.replaced {
        facts.push(format!("{name}: invalid UTF-8 replaced\n"));
    }
    if info.withheld {
        facts.push(format!("{name}: text withheld by screening\n"));
    }
    if let Some(failure) = &info.failure {
        facts.push(format!(
            "{name}: retention failed during {}\n",
            failure.stage()
        ));
    }
    facts
}
